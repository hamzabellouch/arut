#!/usr/bin/env python3
"""Package ARUT distribution directories into .zip archives preserving Unix +x permissions."""

from __future__ import annotations

import os
import stat
import sys
import time
import zipfile
from pathlib import Path

UNIX_EXEC_NAMES = {"adb", "arut", "arut-run", "arut.sh"}
DEFAULT_MODE_DIR = 0o755
DEFAULT_MODE_EXEC = 0o755
DEFAULT_MODE_FILE = 0o644


def is_unix_bundle(dir_path: Path) -> bool:
    name = dir_path.name.lower()
    return "linux" in name or "macos" in name or "darwin" in name


def zip_directory(src_dir: Path) -> Path:
    src_dir = src_dir.resolve()
    if not src_dir.is_dir():
        raise FileNotFoundError(f"Distribution directory not found: {src_dir}")

    zip_path = src_dir.parent / f"{src_dir.name}.zip"
    if zip_path.exists():
        zip_path.unlink()

    unix_bundle = is_unix_bundle(src_dir)
    base_name = src_dir.name

    entries = sorted(src_dir.rglob("*"), key=lambda p: p.as_posix())
    with zipfile.ZipFile(zip_path, mode="w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as zf:
        root_info = zipfile.ZipInfo(f"{base_name}/", time.localtime(src_dir.stat().st_mtime)[:6])
        if unix_bundle:
            root_info.create_system = 3
            root_info.external_attr = (stat.S_IFDIR | DEFAULT_MODE_DIR) << 16 | 0x10
        zf.writestr(root_info, b"")

        for entry in entries:
            rel_posix = entry.relative_to(src_dir).as_posix()
            arcname = f"{base_name}/{rel_posix}"
            mtime = time.localtime(entry.stat().st_mtime)[:6]
            if mtime[0] < 1980:
                mtime = (1980, 1, 1, 0, 0, 0)

            if entry.is_dir():
                info = zipfile.ZipInfo(f"{arcname}/", mtime)
                if unix_bundle:
                    info.create_system = 3
                    info.external_attr = (stat.S_IFDIR | DEFAULT_MODE_DIR) << 16 | 0x10
                zf.writestr(info, b"")
            else:
                info = zipfile.ZipInfo(arcname, mtime)
                info.compress_type = zipfile.ZIP_DEFLATED
                if unix_bundle:
                    mode = DEFAULT_MODE_EXEC if entry.name in UNIX_EXEC_NAMES else DEFAULT_MODE_FILE
                    info.create_system = 3
                    info.external_attr = (stat.S_IFREG | mode) << 16
                else:
                    info.create_system = 0
                    info.external_attr = 0
                with entry.open("rb") as fh:
                    zf.writestr(info, fh.read())

    return zip_path


def main(argv: list[str]) -> int:
    if len(argv) < 2:
        print("Usage: package_zip.py <dir> [<dir> ...]", file=sys.stderr)
        return 2

    for raw_path in argv[1:]:
        target = Path(raw_path)
        if not target.exists():
            continue
        zip_path = zip_directory(target)
        print(f"  [OK] Created {zip_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
