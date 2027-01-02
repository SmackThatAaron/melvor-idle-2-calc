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
const ENTRY_FLAG_ENCRYPTED: u32 = 1 << 0;
const ENTRY_FLAG_REMOVED: u32 = 1 << 1;
const MAX_PATH_BYTES: usize = 64 * 1024;
const MAX_ENTRY_COUNT: u32 = 2_000_000;
const INITIAL_CAPACITY_CAP: usize = 65_536;
const MIN_DIR_ENTRY_BYTES: u64 = 41; // 4-byte path_len + >=1-byte path + 36-byte metadata
pub const MAX_ENTRY_READ_BYTES: u64 = 256 * 1024 * 1024;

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

        // Locate embedded PCK via EOF `<Q4s` footer, Windows PE `"pck"` section / pre-Authenticode
        // footer, or standalone `.pck` header at offset 0.
        let pck_start = locate_pck_start(&mut file, file_len)?;

        file.seek(SeekFrom::Start(pck_start))?;
        let mut hdr = [0u8; 40];
        file.read_exact(&mut hdr)?;
        if &hdr[0..4] != PCK_MAGIC {
            return Err(PckError::InvalidMagic);
        }

        let format_version = read_u32_le(&hdr, 4)?;
        if format_version != SUPPORTED_PCK_FORMAT {
            return Err(PckError::UnsupportedFormat(format_version));
        }

        let flags = read_u32_le(&hdr, 20)?;
        if (flags & PACK_DIR_ENCRYPTED) != 0 {
            return Err(PckError::EncryptedArchive);
        }

        let file_base = read_u64_le(&hdr, 24)?;
        let dir_base = read_u64_le(&hdr, 32)?;

        // Godot 4 PCK format v4 unconditionally computes `file_base` relative to `pck_start`.
        let base = pck_start
            .checked_add(file_base)
            .ok_or_else(|| PckError::CorruptArchive("file_base overflow".into()))?;
        let dir_offset = pck_start
            .checked_add(dir_base)
            .ok_or_else(|| PckError::CorruptArchive("directory offset overflow".into()))?;
        let dir_entries_start = dir_offset
            .checked_add(4)
            .ok_or_else(|| PckError::CorruptArchive("directory header offset overflow".into()))?;
        if dir_entries_start > file_len {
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
        let remaining_bytes = file_len - dir_entries_start;
        let min_dir_bytes = u64::from(entry_count)
            .checked_mul(MIN_DIR_ENTRY_BYTES)
            .ok_or_else(|| {
                PckError::CorruptArchive(format!("entry count {entry_count} overflows byte check"))
            })?;
        if min_dir_bytes > remaining_bytes {
            return Err(PckError::CorruptArchive(format!(
                "entry count {entry_count} requires at least {min_dir_bytes} bytes, only {remaining_bytes} remaining"
            )));
        }

        let initial_cap = (entry_count as usize).min(INITIAL_CAPACITY_CAP);
        let mut entries: Vec<PckEntry> = Vec::with_capacity(initial_cap);
        let mut index: HashMap<String, usize> = HashMap::with_capacity(initial_cap);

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
            if path_bytes.is_empty() || path_bytes.contains(&0) {
                return Err(PckError::CorruptArchive(format!(
                    "empty or NUL-containing path at entry {i}"
                )));
            }
            let raw_path = String::from_utf8(path_bytes).map_err(|e| {
                PckError::CorruptArchive(format!("non-UTF-8 path at entry {i}: {e}"))
            })?;
            let normalized_path = raw_path
                .strip_prefix("res://")
                .unwrap_or(&raw_path)
                .to_string();
            if normalized_path.is_empty() {
                return Err(PckError::CorruptArchive(format!(
                    "empty normalized path at entry {i}"
                )));
            }

            let mut meta = [0u8; 36];
            reader.read_exact(&mut meta)?;
            let rel_offset = read_u64_le(&meta, 0)?;
            let size = read_u64_le(&meta, 8)?;
            let mut md5 = [0u8; 16];
            md5.copy_from_slice(&meta[16..32]);
            let entry_flags = read_u32_le(&meta, 32)?;

            if (entry_flags & ENTRY_FLAG_REMOVED) != 0 {
                if let Some(old_idx) = index.remove(&normalized_path) {
                    entries.swap_remove(old_idx);
                    if let Some(moved) = entries.get(old_idx) {
                        index.insert(moved.path.clone(), old_idx);
                    }
                }
                continue;
            }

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

            let new_entry = PckEntry {
                path: normalized_path.clone(),
                offset: abs_offset,
                size,
                md5,
                flags: entry_flags,
            };
            if let Some(&old_idx) = index.get(&normalized_path) {
                entries[old_idx] = new_entry;
            } else {
                let idx = entries.len();
                index.insert(normalized_path, idx);
                entries.push(new_entry);
            }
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
        if entry.size > MAX_ENTRY_READ_BYTES {
            return Err(PckError::CorruptArchive(format!(
                "entry '{}' size {} exceeds safety limit of {MAX_ENTRY_READ_BYTES} bytes",
                entry.path, entry.size
            )));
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
    // 1. Check embedded PCK footer at EOF: trailing 12 bytes `<Q4s` (`pck_size`, `b"GDPC"`).
    //    Treat a corrupt/false-positive trailing `GDPC` as a non-match so standalone `.pck`
    //    files or PE sections can still be located cleanly.
    match try_read_footer_before(file, file_len, file_len) {
        Ok(Some(pck_start)) => return Ok(pck_start),
        Ok(None) | Err(PckError::CorruptArchive(_)) => {}
        Err(err) => return Err(err),
    }

    // 2. Check Windows PE header (`MZ` -> `PE\0\0`) for:
    //    a) a COFF `"pck"` / `".pck"` section (Godot 4 Windows embedded export, survives FileAlignment
    //       padding and trailing Authenticode signatures), and
    //    b) a trailing `<Q4s` GDPC footer immediately preceding the PE Certificate Table (signed
    //       appended-PCK `.exe`).
    if let Some(pck_start) = try_locate_pe_pck(file, file_len)? {
        return Ok(pck_start);
    }

    // 3. Fallback: standalone `.pck` file starting with `GDPC` at offset 0.
    if has_gdpc_magic_at(file, 0, file_len)? {
        return Ok(0);
    }

    Err(PckError::InvalidMagic)
}

fn try_read_footer_before(
    file: &mut File,
    end_offset: u64,
    file_len: u64,
) -> Result<Option<u64>, PckError> {
    if end_offset < 12 || end_offset > file_len {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(end_offset - 12))?;
    let mut footer = [0u8; 12];
    file.read_exact(&mut footer)?;
    if &footer[8..12] != PCK_MAGIC {
        return Ok(None);
    }
    let pck_size = read_u64_le(&footer, 0)?;
    let pck_start = end_offset
        .checked_sub(12)
        .and_then(|v| v.checked_sub(pck_size))
        .ok_or_else(|| {
            PckError::CorruptArchive(format!(
                "embedded PCK size {pck_size} exceeds offset {end_offset}"
            ))
        })?;
    if !has_gdpc_magic_at(file, pck_start, file_len)? {
        return Err(PckError::CorruptArchive(format!(
            "footer points to {pck_start} without GDPC header"
        )));
    }
    Ok(Some(pck_start))
}

fn try_locate_pe_pck(file: &mut File, file_len: u64) -> Result<Option<u64>, PckError> {
    if file_len < 64 {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(0))?;
    let mut dos_hdr = [0u8; 64];
    file.read_exact(&mut dos_hdr)?;
    if &dos_hdr[0..2] != b"MZ" {
        return Ok(None);
    }

    let e_lfanew = read_u32_le(&dos_hdr, 0x3C)? as u64;
    let coff_offset = match e_lfanew.checked_add(4) {
        Some(v) if v.checked_add(20).is_some_and(|end| end <= file_len) => v,
        _ => return Ok(None),
    };

    file.seek(SeekFrom::Start(e_lfanew))?;
    let mut pe_and_coff = [0u8; 24];
    file.read_exact(&mut pe_and_coff)?;
    if &pe_and_coff[0..4] != b"PE\0\0" {
        return Ok(None);
    }

    let num_sections = read_u16_le(&pe_and_coff, 6)? as usize;
    let opt_hdr_size = read_u16_le(&pe_and_coff, 20)? as u64;
    let opt_offset = coff_offset + 20;
    let sec_table_offset = match opt_offset.checked_add(opt_hdr_size) {
        Some(v) if v <= file_len => v,
        _ => return Ok(None),
    };

    // 2a. Scan PE section headers for a `"pck"` or `".pck"` section containing `GDPC`.
    for idx in 0..num_sections {
        let Some(sec_off) = sec_table_offset.checked_add((idx as u64) * 40) else {
            break;
        };
        if sec_off.checked_add(40).is_none_or(|end| end > file_len) {
            break;
        }
        file.seek(SeekFrom::Start(sec_off))?;
        let mut sec = [0u8; 40];
        file.read_exact(&mut sec)?;

        let name_end = sec[0..8].iter().position(|&b| b == 0).unwrap_or(8);
        let name = &sec[0..name_end];
        if name.eq_ignore_ascii_case(b"pck") || name.eq_ignore_ascii_case(b".pck") {
            let raw_size = read_u32_le(&sec, 16)? as u64;
            let raw_ptr = read_u32_le(&sec, 20)? as u64;
            if raw_size >= 40
                && raw_ptr.checked_add(40).is_some_and(|end| end <= file_len)
                && has_gdpc_magic_at(file, raw_ptr, file_len)?
            {
                return Ok(Some(raw_ptr));
            }
        }
    }

    // 2b. Check for an appended GDPC trailer right before a Windows Authenticode Certificate Table.
    if opt_hdr_size >= 136
        && opt_offset
            .checked_add(opt_hdr_size)
            .is_some_and(|e| e <= file_len)
    {
        file.seek(SeekFrom::Start(opt_offset))?;
        let mut magic_buf = [0u8; 2];
        file.read_exact(&mut magic_buf)?;
        let opt_magic = u16::from_le_bytes(magic_buf);
        let cert_dir_rel = match opt_magic {
            0x010B if opt_hdr_size >= 136 => Some((92u64, 128u64)), // PE32
            0x020B if opt_hdr_size >= 152 => Some((108u64, 144u64)), // PE32+
            _ => None,
        };
        if let Some((num_rva_rel, cert_rel)) = cert_dir_rel {
            file.seek(SeekFrom::Start(opt_offset + num_rva_rel))?;
            let mut rva_buf = [0u8; 4];
            file.read_exact(&mut rva_buf)?;
            let num_dirs = u32::from_le_bytes(rva_buf);
            if num_dirs > 4 {
                file.seek(SeekFrom::Start(opt_offset + cert_rel))?;
                let mut cert_entry = [0u8; 8];
                file.read_exact(&mut cert_entry)?;
                let cert_offset = read_u32_le(&cert_entry, 0)? as u64;
                let cert_size = read_u32_le(&cert_entry, 4)? as u64;
                if cert_offset >= 12
                    && cert_size > 0
                    && cert_offset
                        .checked_add(cert_size)
                        .is_some_and(|end| end <= file_len)
                {
                    // Authenticode aligns the Certificate Table to an 8-byte boundary by inserting
                    // 0..7 zero padding bytes after the original executable/PCK trailer.
                    for pad in 0..8u64 {
                        let Some(candidate_end) = cert_offset.checked_sub(pad) else {
                            break;
                        };
                        if candidate_end < 12 {
                            break;
                        }
                        if pad > 0 {
                            file.seek(SeekFrom::Start(candidate_end))?;
                            let mut pad_bytes = [0u8; 7];
                            file.read_exact(&mut pad_bytes[..pad as usize])?;
                            if pad_bytes[..pad as usize].iter().any(|&b| b != 0) {
                                break;
                            }
                        }
                        match try_read_footer_before(file, candidate_end, file_len) {
                            Ok(Some(pck_start)) => return Ok(Some(pck_start)),
                            Ok(None) | Err(PckError::CorruptArchive(_)) => {}
                            Err(err) => return Err(err),
                        }
                    }
                    if let Some(pck_start) = scan_trailing_gdpc_footer(file, cert_offset, file_len)?
                    {
                        return Ok(Some(pck_start));
                    }
                }
            }
        }
    }

    // 2c. Broad Windows PE fallback: scan the last 64 KiB before `file_len` (or Authenticode cert
    //     table) for a valid `<Q4s` `GDPC` footer in case SteamStub or Authenticode appended
    //     non-standard alignment padding.
    if let Some(pck_start) = scan_trailing_gdpc_footer(file, file_len, file_len)? {
        return Ok(Some(pck_start));
    }

    Ok(None)
}

fn scan_trailing_gdpc_footer(
    file: &mut File,
    end_offset: u64,
    file_len: u64,
) -> Result<Option<u64>, PckError> {
    let clamped_end = end_offset.min(file_len);
    if clamped_end < 12 {
        return Ok(None);
    }
    let window_len = clamped_end.min(65_536) as usize;
    let window_start = clamped_end - window_len as u64;
    file.seek(SeekFrom::Start(window_start))?;
    let mut buf = vec![0u8; window_len];
    file.read_exact(&mut buf)?;

    // Search backwards for `GDPC` footer magic across the entire 64 KiB tail window
    // (including `pos == 0`, where the preceding 8-byte `<Q` size sits before `window_start`).
    for pos in (0..=buf.len() - 4).rev() {
        if &buf[pos..pos + 4] == PCK_MAGIC {
            let candidate_end = window_start + (pos as u64) + 4;
            match try_read_footer_before(file, candidate_end, file_len) {
                Ok(Some(pck_start)) => return Ok(Some(pck_start)),
                Ok(None) | Err(PckError::CorruptArchive(_)) => {}
                Err(err) => return Err(err),
            }
        }
    }
    Ok(None)
}

fn has_gdpc_magic_at(file: &mut File, offset: u64, file_len: u64) -> Result<bool, PckError> {
    if offset.checked_add(4).is_none_or(|end| end > file_len) {
        return Ok(false);
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic)?;
    Ok(&magic == PCK_MAGIC)
}

fn read_u16_le(buf: &[u8], offset: usize) -> Result<u16, PckError> {
    let end = offset
        .checked_add(2)
        .ok_or_else(|| PckError::CorruptArchive("header offset overflow".into()))?;
    let bytes: [u8; 2] = buf
        .get(offset..end)
        .ok_or_else(|| PckError::CorruptArchive("unexpected truncated header".into()))?
        .try_into()
        .map_err(|_| PckError::CorruptArchive("unexpected truncated header".into()))?;
    Ok(u16::from_le_bytes(bytes))
}

fn read_u32_le(buf: &[u8], offset: usize) -> Result<u32, PckError> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| PckError::CorruptArchive("header offset overflow".into()))?;
    let bytes: [u8; 4] = buf
        .get(offset..end)
        .ok_or_else(|| PckError::CorruptArchive("unexpected truncated header".into()))?
        .try_into()
        .map_err(|_| PckError::CorruptArchive("unexpected truncated header".into()))?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_u64_le(buf: &[u8], offset: usize) -> Result<u64, PckError> {
    let end = offset
        .checked_add(8)
        .ok_or_else(|| PckError::CorruptArchive("header offset overflow".into()))?;
    let bytes: [u8; 8] = buf
        .get(offset..end)
        .ok_or_else(|| PckError::CorruptArchive("unexpected truncated header".into()))?
        .try_into()
        .map_err(|_| PckError::CorruptArchive("unexpected truncated header".into()))?;
    Ok(u64::from_le_bytes(bytes))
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
