#!/usr/bin/env python3
"""把 Resources/ 里可能侵权的明文资源加密成可发布的密文资源。

产物（PVX1 格式，与 prpr/src/pack.rs、Phira-Vrenxz/src/pack.rs 二进制兼容）：
  - assets/res_assets.pak：Resources/ 下除顶层 *.zip 以外的全部文件打包成 zip 后再加密，
    由 prpr/src/pack.rs 用 include_bytes! 以密文形式编进 exe，运行时在内存里解密读取。
  - assets/<name>.zip：Resources/ 顶层的每个 *.zip（如 Level.zip）逐个加密后放到 assets/ 同名文件，
    运行时由 open_builtin_level_zip 在内存里解密成 ZipFileSystem（不落明文缓存）。

用法：python scripts/encrypt_resources.py
只读 Resources/，不会修改明文源，也不会删除明文源。
"""

from __future__ import annotations

import hashlib
import os
import struct
import sys
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RES_DIR = ROOT / "Resources"
ASSETS_DIR = ROOT / "assets"

MAGIC = b"PVX1"
VERSION = 1

# 与 pack.rs 中 A / B 异或恢复出来的 master_key 一致
A = bytes([
    23, 229, 50, 112, 226, 80, 192, 200, 2, 103, 100, 238, 123, 31, 226, 241, 52, 220, 36, 170, 86, 176, 85,
    191, 111, 250, 184, 175, 45, 54, 199, 147,
])
B = bytes([
    71, 141, 91, 2, 131, 6, 178, 173, 108, 31, 30, 195, 57, 106, 139, 157, 64, 181, 74, 135, 6, 209, 54, 212,
    66, 172, 137, 130, 102, 115, 158, 178,
])
MASTER_KEY = bytes(a ^ b for a, b in zip(A, B))


def _stream(key: bytes, block: int) -> bytes:
    return hashlib.sha256(key + struct.pack("<Q", block)).digest()


def encrypt_pack(plain: bytes, salt: bytes) -> bytes:
    assert len(salt) == 16
    key = hashlib.sha256(MASTER_KEY + salt).digest()
    out = bytearray()
    out += MAGIC
    out.append(VERSION)
    out += salt
    out += struct.pack("<Q", len(plain))
    for i in range(0, len(plain), 32):
        chunk = plain[i : i + 32]
        sb = _stream(key, i // 32)
        out += bytes(b ^ s for b, s in zip(chunk, sb))
    return bytes(out)


def _salt_for(name: str) -> bytes:
    return hashlib.sha256(f"PhiraVrenxz-pvx1::{name}".encode()).digest()[:16]


def _write_if_changed(path: Path, data: bytes) -> bool:
    path.parent.mkdir(parents=True, exist_ok=True)
    if path.is_file() and path.stat().st_size == len(data) and path.read_bytes() == data:
        return False
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_bytes(data)
    os.replace(tmp, path)
    return True


def build_embedded_pack(files: list[tuple[str, Path]]) -> Path:
    import io

    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", compression=zipfile.ZIP_STORED) as zf:
        for rel, path in sorted(files):
            info = zipfile.ZipInfo(rel, date_time=(2026, 1, 1, 0, 0, 0))
            info.external_attr = 0o644 << 16
            zf.writestr(info, path.read_bytes())
    pack = encrypt_pack(buf.getvalue(), _salt_for("res_assets.pak"))
    out = ASSETS_DIR / "res_assets.pak"
    changed = _write_if_changed(out, pack)
    print(f"[res_assets.pak] {len(files)} files, {len(pack)} bytes, {'updated' if changed else 'unchanged'}")
    return out


def encrypt_top_level_zips(zips: list[Path]) -> None:
    for src in sorted(zips):
        out = ASSETS_DIR / src.name
        # 已经是密文且内容对应的明文没变？为了确定性，直接按明文重新加密一次再比对结果。
        plain = src.read_bytes()
        pack = encrypt_pack(plain, _salt_for(src.name))
        changed = _write_if_changed(out, pack)
        print(f"[{src.name}] {len(plain)} -> {len(pack)} bytes at {out.relative_to(ROOT)}, {'updated' if changed else 'unchanged'}")


def main() -> int:
    if not RES_DIR.is_dir():
        print(f"error: Resources directory not found: {RES_DIR}", file=sys.stderr)
        return 1
    files: list[tuple[str, Path]] = []
    zips: list[Path] = []
    for path in RES_DIR.rglob("*"):
        if not path.is_file():
            continue
        rel = path.relative_to(RES_DIR).as_posix()
        if rel.startswith(".") or "/." in rel:
            continue
        if path.parent == RES_DIR and path.suffix.lower() == ".zip":
            zips.append(path)
        else:
            files.append((rel, path))
    if not files and not zips:
        print("error: Resources directory is empty", file=sys.stderr)
        return 1
    if files:
        build_embedded_pack(files)
    encrypt_top_level_zips(zips)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
