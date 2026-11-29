#!/usr/bin/env python3
"""从 assets/app-icon.png 可复现生成 Windows ICO，并校验帧尺寸与格式。"""

from __future__ import annotations

import argparse
import struct
import sys
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parents[1]
MASTER = ROOT / "assets" / "app-icon.png"
ICON = ROOT / "assets" / "app-icon.ico"
SIZES = (16, 24, 32, 48, 64, 128, 256)
PNG_MAGIC = b"\x89PNG\r\n\x1a\n"


def ico_entries(data: bytes) -> list[tuple[int, int, int]]:
    if len(data) < 6:
        raise ValueError("ICO header is truncated")
    reserved, kind, count = struct.unpack_from("<HHH", data, 0)
    if reserved != 0 or kind != 1:
        raise ValueError("not an ICO file")
    entries = []
    for index in range(count):
        offset = 6 + index * 16
        if offset + 16 > len(data):
            raise ValueError("ICO directory is truncated")
        width, height, _colors, _reserved, _planes, _bits, size, image_offset = (
            struct.unpack_from("<BBBBHHII", data, offset)
        )
        width = 256 if width == 0 else width
        height = 256 if height == 0 else height
        entries.append((width, height, image_offset))
    return entries


def check_icon(path: Path) -> list[str]:
    errors: list[str] = []
    data = path.read_bytes()
    try:
        entries = ico_entries(data)
    except ValueError as error:
        return [str(error)]
    present = [(width, height) for width, height, _ in entries]
    if present != [(size, size) for size in SIZES]:
        errors.append(f"ICO sizes must be {SIZES}, got {present}")
    for width, _height, offset in entries:
        if width > 256:
            errors.append(f"frame {width}px exceeds 256px")
        if data[offset : offset + len(PNG_MAGIC)] != PNG_MAGIC:
            errors.append(f"frame {width}px is not PNG-compressed")
    with Image.open(path) as icon:
        for size in SIZES:
            icon.size = (size, size)
            try:
                frame = icon.copy()
            except (EOFError, ValueError) as error:
                errors.append(f"frame {size}px unreadable: {error}")
                continue
            if frame.mode != "RGBA":
                errors.append(f"frame {size}px must be RGBA, got {frame.mode}")
    return errors


def generate() -> None:
    with Image.open(MASTER) as master:
        master = master.convert("RGBA")
        if master.size != (256, 256):
            raise SystemExit(f"master must be 256x256 RGBA, got {master.size}")
    frames = [
        master.resize((size, size), Image.Resampling.LANCZOS) for size in SIZES
    ]
    # 必须显式按尺寸升序写入，Pillow 才能稳定生成与校验一致的目录。
    frames[-1].save(
        ICON,
        format="ICO",
        sizes=[(size, size) for size in SIZES],
        bitmap_format="png",
    )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true", help="只校验现有 ICO")
    args = parser.parse_args()
    if not args.check:
        generate()
    errors = check_icon(ICON)
    if errors:
        for error in errors:
            print(f"app-icon.ico: {error}", file=sys.stderr)
        return 1
    print(f"app-icon.ico: {', '.join(str(size) for size in SIZES)} PNG frames")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
