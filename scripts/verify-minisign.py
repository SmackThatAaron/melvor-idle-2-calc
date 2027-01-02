#!/usr/bin/env python3
"""Zero-dependency Minisign (Ed25519 / BLAKE2b-512) verifier for Tauri v2 OTA artifacts.

Verifies:
1. Public key format in `src-tauri/tauri.conf.json` (`plugins.updater.pubkey`).
2. Minisign signature structure (both raw 4-line text and Tauri base64-wrapped `.sig`),
   algorithm (`ED` BLAKE2b-512 prehashed or `Ed` legacy), and exact 8-byte key-ID match.
3. Cryptographic RFC 8032 Ed25519 global signature over `(sig_bytes || trusted_comment)`.
4. When `--artifact` is provided, cryptographic RFC 8032 Ed25519 signature over the
   artifact bytes (or BLAKE2b-512 digest for `ED`).
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import pathlib
import sys

# RFC 8032 Ed25519 curve parameters
_P = 2**255 - 19
_L = 2**252 + 27742317777372353535851937790883648493
_D = (-121665 * pow(121666, _P - 2, _P)) % _P
_I = pow(2, (_P - 1) // 4, _P)
_BY = (4 * pow(5, _P - 2, _P)) % _P
_BX = 15112221349535400772501151409588531511454012693041857206046113283949847762202
_B = (_BX % _P, _BY % _P, 1, (_BX * _BY) % _P)
_ID = (0, 1, 1, 0)


def _point_add(
    p1: tuple[int, int, int, int], p2: tuple[int, int, int, int]
) -> tuple[int, int, int, int]:
    x1, y1, z1, t1 = p1
    x2, y2, z2, t2 = p2
    a = ((y1 - x1) * (y2 - x2)) % _P
    b = ((y1 + x1) * (y2 + x2)) % _P
    c = (2 * _D * t1 * t2) % _P
    d = (2 * z1 * z2) % _P
    e = (b - a) % _P
    f = (d - c) % _P
    g = (d + c) % _P
    h = (b + a) % _P
    return ((e * f) % _P, (g * h) % _P, (f * g) % _P, (e * h) % _P)


def _point_mul(s: int, pt: tuple[int, int, int, int]) -> tuple[int, int, int, int]:
    res = _ID
    cur = pt
    while s > 0:
        if s & 1:
            res = _point_add(res, cur)
        cur = _point_add(cur, cur)
        s >>= 1
    return res


def _point_equal(
    p1: tuple[int, int, int, int], p2: tuple[int, int, int, int]
) -> bool:
    x1, y1, z1, _ = p1
    x2, y2, z2, _ = p2
    return (x1 * z2 - x2 * z1) % _P == 0 and (y1 * z2 - y2 * z1) % _P == 0


def _decode_point(enc: bytes) -> tuple[int, int, int, int] | None:
    if len(enc) != 32:
        return None
    val = int.from_bytes(enc, "little")
    y = val & ((1 << 255) - 1)
    sign = (val >> 255) & 1
    if y >= _P:
        return None
    y2 = (y * y) % _P
    u = (y2 - 1) % _P
    v = (_D * y2 + 1) % _P
    v3 = (v * v * v) % _P
    v7 = (v3 * v3 * v) % _P
    x = (u * v3 * pow((u * v7) % _P, (_P - 5) // 8, _P)) % _P
    vx2 = (v * x * x) % _P
    if vx2 == u:
        pass
    elif vx2 == (-u) % _P:
        x = (x * _I) % _P
    else:
        return None
    if x == 0 and sign == 1:
        return None
    if (x & 1) != sign:
        x = (_P - x) % _P
    return (x, y, 1, (x * y) % _P)


def ed25519_verify(pubkey: bytes, message: bytes, signature: bytes) -> bool:
    if len(pubkey) != 32 or len(signature) != 64:
        return False
    a_pt = _decode_point(pubkey)
    r_pt = _decode_point(signature[:32])
    if a_pt is None or r_pt is None:
        return False
    s = int.from_bytes(signature[32:], "little")
    if s >= _L:
        return False
    h = int.from_bytes(
        hashlib.sha512(signature[:32] + pubkey + message).digest(), "little"
    ) % _L
    lhs = _point_mul(s, _B)
    rhs = _point_add(r_pt, _point_mul(h, a_pt))
    return _point_equal(lhs, rhs)


def _decode_maybe_wrapped_text(raw_text: str, label: str) -> str:
    stripped = raw_text.strip()
    if stripped.startswith("untrusted comment:"):
        return stripped
    try:
        decoded = base64.b64decode(stripped, validate=True).decode("utf-8").strip()
    except Exception as exc:
        raise ValueError(f"invalid base64 in {label}: {exc}") from exc
    if not decoded.startswith("untrusted comment:"):
        raise ValueError(f"{label} does not start with 'untrusted comment:'")
    return decoded


def parse_minisign_pubkey(raw_pubkey: str) -> tuple[bytes, bytes]:
    text = _decode_maybe_wrapped_text(raw_pubkey, "minisign pubkey")
    lines = [ln.strip() for ln in text.splitlines() if ln.strip()]
    if len(lines) < 2:
        raise ValueError("minisign pubkey missing key line")
    raw = base64.b64decode(lines[1], validate=True)
    if len(raw) != 42:
        raise ValueError(f"unexpected minisign pubkey byte length: {len(raw)}")
    if raw[:2] != b"Ed":
        raise ValueError(f"unsupported minisign pubkey algorithm: {raw[:2]!r}")
    return raw[2:10], raw[10:42]


def parse_minisign_signature(raw_sig: str) -> tuple[bytes, bytes, bytes, bytes, bytes]:
    text = _decode_maybe_wrapped_text(raw_sig, "minisign signature")
    lines = text.splitlines()
    if len(lines) < 4:
        raise ValueError(f"minisign signature expected 4 lines, got {len(lines)}")
    if not lines[0].startswith("untrusted comment:"):
        raise ValueError("minisign signature missing untrusted comment header")
    sig_line = base64.b64decode(lines[1].strip(), validate=True)
    if len(sig_line) != 74:
        raise ValueError(f"unexpected minisign signature line length: {len(sig_line)}")
    alg = sig_line[:2]
    if alg not in (b"Ed", b"ED"):
        raise ValueError(f"unsupported minisign signature algorithm: {alg!r}")
    key_id = sig_line[2:10]
    sig_bytes = sig_line[10:74]
    if not lines[2].startswith("trusted comment: "):
        raise ValueError("minisign signature missing 'trusted comment: ' line")
    trusted_comment = lines[2][len("trusted comment: ") :].encode("utf-8")
    global_sig = base64.b64decode(lines[3].strip(), validate=True)
    if len(global_sig) != 64:
        raise ValueError(f"unexpected minisign global signature length: {len(global_sig)}")
    return alg, key_id, sig_bytes, trusted_comment, global_sig


def verify_minisign(
    raw_pubkey: str, raw_sig: str, artifact_path: pathlib.Path | None = None
) -> None:
    pub_key_id, pubkey_bytes = parse_minisign_pubkey(raw_pubkey)
    alg, sig_key_id, sig_bytes, trusted_comment, global_sig = parse_minisign_signature(
        raw_sig
    )
    if sig_key_id != pub_key_id:
        raise ValueError(
            f"minisign key ID mismatch: signature={sig_key_id.hex()} pubkey={pub_key_id.hex()}"
        )
    if not ed25519_verify(pubkey_bytes, sig_bytes + trusted_comment, global_sig):
        raise ValueError("minisign global signature verification failed")
    if artifact_path is not None:
        if alg == b"ED":
            hasher = hashlib.blake2b(digest_size=64)
            with artifact_path.open("rb") as fh:
                for chunk in iter(lambda: fh.read(1024 * 1024), b""):
                    hasher.update(chunk)
            payload = hasher.digest()
        else:
            payload = artifact_path.read_bytes()
        if not ed25519_verify(pubkey_bytes, payload, sig_bytes):
            raise ValueError(
                f"minisign artifact signature verification failed for {artifact_path}"
            )


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Verify Tauri v2 minisign signatures")
    parser.add_argument(
        "--pubkey-from-tauri-conf",
        required=True,
        help="Path to src-tauri/tauri.conf.json containing plugins.updater.pubkey",
    )
    sig_group = parser.add_mutually_exclusive_group(required=True)
    sig_group.add_argument("--sig", help="Path to .sig file")
    sig_group.add_argument("--sig-text", help="Signature content string")
    parser.add_argument(
        "--artifact",
        help="Optional artifact file path to cryptographically verify against the signature",
    )
    args = parser.parse_args(argv)

    conf = json.loads(pathlib.Path(args.pubkey_from_tauri_conf).read_text(encoding="utf-8"))
    pubkey = ((conf.get("plugins") or {}).get("updater") or {}).get("pubkey")
    if not isinstance(pubkey, str) or not pubkey.strip():
        raise ValueError("plugins.updater.pubkey missing in tauri.conf.json")

    raw_sig = (
        pathlib.Path(args.sig).read_text(encoding="utf-8")
        if args.sig is not None
        else args.sig_text
    )
    artifact = pathlib.Path(args.artifact) if args.artifact is not None else None
    verify_minisign(pubkey, raw_sig, artifact)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except Exception as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        sys.exit(1)
