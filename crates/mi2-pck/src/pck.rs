use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};

use crate::PckError;

const PCK_MAGIC: &[u8; 4] = b"GDPC";
const SUPPORTED_PCK_FORMAT: u32 = 4;
const PACK_DIR_ENCRYPTED: u32 = 1 << 0;
const PACK_REL_FILEBASE: u32 = 1 << 1;
const ENTRY_FLAG_ENCRYPTED: u32 = 1 << 0;
const MAX_PATH_BYTES: usize = 64 * 1024;
const MAX_ENTRY_COUNT: u32 = 2_000_000;

pub const MELVOR_BASE_ENTRY_PATH: &str = "Data/Packages/MelvorBase.json";
pub const EN_GB_PO_ENTRY_PATH: &str = "Locale/en_GB.po";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PckEntry {
    pub path: String,
    pub offset: u64,
    pub size: u64,
    pub md5: [u8; 16],
    pub flags: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameFingerprint {
    pub binary_size: u64,
    pub binary_mtime_secs: u64,
    pub melvor_base_md5: String,
    pub pck_entry_count: u32,
}

impl GameFingerprint {
    pub fn cache_key(&self) -> String {
        format!(
            "{}-{}-{}-{}",
            self.binary_size, self.binary_mtime_secs, self.pck_entry_count, self.melvor_base_md5
        )
    }
}

/// Strictly read-only reader for Godot 4 (`GDPC` format 4) embedded or standalone PCK archives.
pub struct PckArchive {
    binary_path: PathBuf,
    file: Mutex<File>,
    file_len: u64,
    mtime_secs: u64,
    entries: Vec<PckEntry>,
    index: HashMap<String, usize>,
}

impl PckArchive {
    /// Opens a Godot PCK v4 archive embedded in a binary (`MelvorIdle2.x86_64` / `MelvorIdle2.exe`)
    /// or as a standalone `.pck` file, strictly read-only.
    pub fn open(binary_path: &Path) -> Result<Self, PckError> {
        let mut file = File::open(binary_path)?;
        let metadata = file.metadata()?;
        let file_len = metadata.len();
        let mtime_secs = metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);

        if file_len < 40 {
            return Err(PckError::InvalidMagic);
        }

        // Locate embedded PCK via trailing 12-byte `<Q4s` footer, or fall back to standalone PCK at offset 0.
        let pck_start = locate_pck_start(&mut file, file_len)?;

        file.seek(SeekFrom::Start(pck_start))?;
        let mut hdr = [0u8; 40];
        file.read_exact(&mut hdr)?;
        if &hdr[0..4] != PCK_MAGIC {
            return Err(PckError::InvalidMagic);
        }

        let format_version = read_u32_le(&hdr, 4);
        if format_version != SUPPORTED_PCK_FORMAT {
            return Err(PckError::UnsupportedFormat(format_version));
        }

        let flags = read_u32_le(&hdr, 20);
        if (flags & PACK_DIR_ENCRYPTED) != 0 {
            return Err(PckError::EncryptedArchive);
        }

        let file_base = read_u64_le(&hdr, 24);
        let dir_base = read_u64_le(&hdr, 32);

        let rel_filebase = (flags & PACK_REL_FILEBASE) != 0;
        let dir_offset = pck_start
            .checked_add(dir_base)
            .ok_or_else(|| PckError::CorruptArchive("directory offset overflow".into()))?;
        if dir_offset >= file_len {
            return Err(PckError::CorruptArchive(format!(
                "directory offset {dir_offset} exceeds file length {file_len}"
            )));
        }

        file.seek(SeekFrom::Start(dir_offset))?;
        let mut reader = BufReader::new(&mut file);

        let mut count_buf = [0u8; 4];
        reader.read_exact(&mut count_buf)?;
        let entry_count = u32::from_le_bytes(count_buf);
        if entry_count > MAX_ENTRY_COUNT {
            return Err(PckError::CorruptArchive(format!(
                "unreasonable entry count: {entry_count}"
            )));
        }

        let mut entries = Vec::with_capacity(entry_count as usize);
        let mut index = HashMap::with_capacity(entry_count as usize);

        for i in 0..entry_count {
            let mut plen_buf = [0u8; 4];
            reader.read_exact(&mut plen_buf)?;
            let plen = u32::from_le_bytes(plen_buf) as usize;
            if plen == 0 || plen > MAX_PATH_BYTES {
                return Err(PckError::CorruptArchive(format!(
                    "invalid path length {plen} at entry {i}"
                )));
            }

            let mut path_bytes = vec![0u8; plen];
            reader.read_exact(&mut path_bytes)?;
            while path_bytes.last() == Some(&0) {
                path_bytes.pop();
            }
            let raw_path = String::from_utf8(path_bytes).map_err(|e| {
                PckError::CorruptArchive(format!("non-UTF-8 path at entry {i}: {e}"))
            })?;
            let normalized_path = raw_path
                .strip_prefix("res://")
                .unwrap_or(&raw_path)
                .to_string();

            let mut meta = [0u8; 36];
            reader.read_exact(&mut meta)?;
            let rel_offset = read_u64_le(&meta, 0);
            let size = read_u64_le(&meta, 8);
            let mut md5 = [0u8; 16];
            md5.copy_from_slice(&meta[16..32]);
            let entry_flags = read_u32_le(&meta, 32);

            let base = if rel_filebase {
                pck_start
                    .checked_add(file_base)
                    .ok_or_else(|| PckError::CorruptArchive("file_base overflow".into()))?
            } else {
                file_base
            };
            let abs_offset = base
                .checked_add(rel_offset)
                .ok_or_else(|| PckError::CorruptArchive("entry offset overflow".into()))?;
            let abs_end = abs_offset
                .checked_add(size)
                .ok_or_else(|| PckError::CorruptArchive("entry end overflow".into()))?;
            if abs_end > file_len {
                return Err(PckError::CorruptArchive(format!(
                    "entry '{normalized_path}' ({abs_offset}..{abs_end}) exceeds file length {file_len}"
                )));
            }

            let idx = entries.len();
            index.insert(normalized_path.clone(), idx);
            entries.push(PckEntry {
                path: normalized_path,
                offset: abs_offset,
                size,
                md5,
                flags: entry_flags,
            });
        }

        drop(reader);

        Ok(Self {
            binary_path: binary_path.to_path_buf(),
            file: Mutex::new(file),
            file_len,
            mtime_secs,
            entries,
            index,
        })
    }

    pub fn binary_path(&self) -> &Path {
        &self.binary_path
    }

    pub fn list_entries(&self) -> &[PckEntry] {
        &self.entries
    }

    pub fn has_entry(&self, path: &str) -> bool {
        let key = path.strip_prefix("res://").unwrap_or(path);
        self.index.contains_key(key)
    }

    pub fn read_entry(&self, path: &str) -> Result<Vec<u8>, PckError> {
        let key = path.strip_prefix("res://").unwrap_or(path);
        let &idx = self
            .index
            .get(key)
            .ok_or_else(|| PckError::EntryNotFound(path.to_string()))?;
        let entry = &self.entries[idx];
        if (entry.flags & ENTRY_FLAG_ENCRYPTED) != 0 {
            return Err(PckError::EncryptedArchive);
        }

        let size_usize = usize::try_from(entry.size).map_err(|_| {
            PckError::CorruptArchive(format!("entry '{}' too large for memory", entry.path))
        })?;
        let mut buf = vec![0u8; size_usize];
        let mut file = self
            .file
            .lock()
            .map_err(|_| PckError::CorruptArchive("archive file lock poisoned".into()))?;
        file.seek(SeekFrom::Start(entry.offset))?;
        file.read_exact(&mut buf)?;
        Ok(buf)
    }

    /// Computes a deterministic fingerprint combining binary size, mtime, PCK entry count,
    /// and the lowercase hex MD5 of `Data/Packages/MelvorBase.json`.
    pub fn fingerprint(&self) -> Result<GameFingerprint, PckError> {
        let &idx = self
            .index
            .get(MELVOR_BASE_ENTRY_PATH)
            .ok_or_else(|| PckError::EntryNotFound(MELVOR_BASE_ENTRY_PATH.to_string()))?;
        let entry = &self.entries[idx];

        let md5_bytes = if entry.md5.iter().any(|&b| b != 0) {
            entry.md5
        } else {
            let bytes = self.read_entry(MELVOR_BASE_ENTRY_PATH)?;
            let digest = Md5::digest(&bytes);
            let mut out = [0u8; 16];
            out.copy_from_slice(&digest);
            out
        };

        Ok(GameFingerprint {
            binary_size: self.file_len,
            binary_mtime_secs: self.mtime_secs,
            melvor_base_md5: bytes_to_lower_hex(&md5_bytes),
            pck_entry_count: self.entries.len() as u32,
        })
    }
}

fn locate_pck_start(file: &mut File, file_len: u64) -> Result<u64, PckError> {
    // Check embedded PCK footer first: trailing 12 bytes `<Q4s` (`pck_size`, `b"GDPC"`).
    if file_len >= 12 {
        file.seek(SeekFrom::End(-12))?;
        let mut footer = [0u8; 12];
        file.read_exact(&mut footer)?;
        if &footer[8..12] == PCK_MAGIC {
            let pck_size = read_u64_le(&footer, 0);
            let pck_start = file_len
                .checked_sub(12)
                .and_then(|v| v.checked_sub(pck_size))
                .ok_or_else(|| {
                    PckError::CorruptArchive(format!(
                        "embedded PCK size {pck_size} exceeds binary length {file_len}"
                    ))
                })?;
            return Ok(pck_start);
        }
    }

    // Fallback: standalone `.pck` file starting with `GDPC` at offset 0.
    file.seek(SeekFrom::Start(0))?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic)?;
    if &magic == PCK_MAGIC {
        return Ok(0);
    }

    Err(PckError::InvalidMagic)
}

fn read_u32_le(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(buf[offset..offset + 4].try_into().unwrap())
}

fn read_u64_le(buf: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(buf[offset..offset + 8].try_into().unwrap())
}

pub(crate) fn bytes_to_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}
