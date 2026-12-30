#!/usr/bin/env python3
"""Generate macOS (.icns) and Windows (.ico) app icons from assets/icon-source.png."""
from __future__ import annotations

import io
import math
import struct
from pathlib import Path
from PIL import Image, ImageChops, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"
SOURCE = ASSETS / "icon-source.png"
OUT_ICNS = ASSETS / "SwiftLink.icns"
OUT_ICO = ASSETS / "SwiftLink.ico"
OUT_MARK = ASSETS / "SwiftLink-mark.png"


def squircle_mask(size: int, inset: int, exponent: float = 5.0, supersample: int = 4) -> Image.Image:
    """Continuous-curvature superellipse mask matching macOS Big Sur/Sequoia HIG."""
    s = size * supersample
    ins = inset * supersample
    half = (s - 2 * ins) / 2.0
    cx = cy = s / 2.0
    steps = 512
    pts = []
    for i in range(steps):
        t = 2.0 * math.pi * i / steps
        ct, st = math.cos(t), math.sin(t)
        x = cx + half * (1.0 if ct >= 0 else -1.0) * (abs(ct) ** (2.0 / exponent))
        y = cy + half * (1.0 if st >= 0 else -1.0) * (abs(st) ** (2.0 / exponent))
        pts.append((x, y))
    mask = Image.new("L", (s, s), 0)
    ImageDraw.Draw(mask).polygon(pts, fill=255)
    return mask.resize((size, size), Image.Resampling.LANCZOS)


def is_light_background(src: Image.Image) -> bool:
    r, g, b, _ = src.getpixel((0, 0))
    return (0.299 * r + 0.587 * g + 0.114 * b) > 160


def render_framed(src: Image.Image, size: int, inset_ratio: float, with_shadow: bool) -> Image.Image:
    """Render icon into a continuous-curvature squircle with crisp rim & optional macOS shadow."""
    inset = round(size * inset_ratio)
    box = size - 2 * inset
    light = is_light_background(src)

    artwork = src.resize((box, box), Image.Resampling.LANCZOS)
    full = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    full.paste(artwork, (inset, inset))

    mask = squircle_mask(size, inset)

    # Subtle 1px hairline border so white icons stay crisp on light Finder/Explorer & dark icons stay crisp on Dark Dock
    rim_width = max(1, round(size * 1.8 / 1024.0))
    inner_mask = squircle_mask(size, inset + rim_width)
    rim_mask = ImageChops.subtract(mask, inner_mask)
    rim_alpha = rim_mask.point(lambda p: int(p * (0.10 if light else 0.16)))
    rim_color = (0, 0, 0, 255) if light else (255, 255, 255, 255)
    rim = Image.new("RGBA", (size, size), rim_color)
    rim.putalpha(rim_alpha)

    body = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    body.paste(full, (0, 0), mask)
    body = Image.alpha_composite(body, rim)

    if not with_shadow:
        return body

    shadow_alpha = mask.point(lambda p: int(p * (0.16 if light else 0.26)))
    shadow = Image.new("RGBA", (size, size), (0, 0, 0, 255))
    shadow.putalpha(shadow_alpha)
    shifted = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    shifted.paste(shadow, (0, round(size * 10 / 1024.0)))
    blurred = shifted.filter(ImageFilter.GaussianBlur(radius=size * 12 / 1024.0))
    return Image.alpha_composite(blurred, body)


def png_bytes(img: Image.Image) -> bytes:
    buf = io.BytesIO()
    img.save(buf, format="PNG", optimize=True)
    return buf.getvalue()


def build_icns(src: Image.Image) -> None:
    # Apple HIG standard: 824x824 squircle inside 1024x1024 canvas (100px padding each side).
    master = render_framed(src, 1024, inset_ratio=100.0 / 1024.0, with_shadow=True)
    # Standard macOS PNG-backed ICNS chunks (macOS 10.7+ / macOS 14+ Universal).
    chunk_specs = [
        (b"icp4", 16),    # 16x16 @1x
        (b"ic11", 32),    # 16x16 @2x
        (b"icp5", 32),    # 32x32 @1x
        (b"ic12", 64),    # 32x32 @2x
        (b"icp6", 64),    # 64x64 @1x
        (b"ic07", 128),   # 128x128 @1x
        (b"ic13", 256),   # 128x128 @2x
        (b"ic08", 256),   # 256x256 @1x
        (b"ic14", 512),   # 256x256 @2x
        (b"ic09", 512),   # 512x512 @1x
        (b"ic10", 1024),  # 512x512 @2x
    ]
    cache: dict[int, bytes] = {}
    body = bytearray()
    for tag, px in chunk_specs:
        if px not in cache:
            cache[px] = png_bytes(master.resize((px, px), Image.Resampling.LANCZOS))
        payload = cache[px]
        body += tag + struct.pack(">I", 8 + len(payload)) + payload
    header = b"icns" + struct.pack(">I", 8 + len(body))
    OUT_ICNS.write_bytes(header + body)


def bmp_dib_bytes(img: Image.Image) -> bytes:
    """Encode an RGBA image as a 32-bit BGRA ICO DIB (BITMAPINFOHEADER + pixels + AND mask)."""
    rgba = img.convert("RGBA")
    w, h = rgba.size
    header = struct.pack(
        "<IIIHHIIIIII",
        40,          # biSize
        w,           # biWidth
        h * 2,       # biHeight (XOR + AND)
        1,           # biPlanes
        32,          # biBitCount
        0,           # biCompression = BI_RGB
        w * h * 4,   # biSizeImage
        0, 0, 0, 0,
    )
    raw = rgba.tobytes()
    xor_rows = bytearray()
    for y in range(h - 1, -1, -1):
        row_start = y * w * 4
        for x in range(w):
            i = row_start + x * 4
            r, g, b, a = raw[i], raw[i + 1], raw[i + 2], raw[i + 3]
            xor_rows += bytes((b, g, r, a))
    # 1-bit AND mask (rows padded to 4 bytes; bit=1 means transparent)
    and_stride = ((w + 31) // 32) * 4
    and_rows = bytearray(and_stride * h)
    for y in range(h):
        dst_row = (h - 1 - y) * and_stride
        row_start = y * w * 4
        for x in range(w):
            if raw[row_start + x * 4 + 3] == 0:
                and_rows[dst_row + (x >> 3)] |= 0x80 >> (x & 7)
    return header + xor_rows + and_rows


def build_ico(src: Image.Image) -> None:
    # Windows taskbar/Explorer icons fill nearly the full tile (tight 3.5% margin, no outer shadow).
    master = render_framed(src, 1024, inset_ratio=36.0 / 1024.0, with_shadow=False)
    sizes = [16, 24, 32, 48, 64, 128, 256]
    # Standard Microsoft ICO layout: 32-bit BGRA DIB for <=128px, PNG for 256px.
    payloads = [
        png_bytes(master.resize((s, s), Image.Resampling.LANCZOS))
        if s >= 256
        else bmp_dib_bytes(master.resize((s, s), Image.Resampling.LANCZOS))
        for s in sizes
    ]
    out = bytearray(struct.pack("<HHH", 0, 1, len(sizes)))
    offset = 6 + 16 * len(sizes)
    for s, data in zip(sizes, payloads):
        dim = 0 if s == 256 else s
        out += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    for data in payloads:
        out += data
    OUT_ICO.write_bytes(out)


def build_mark(src: Image.Image) -> None:
    # Tight 512x512 squircle (no outer Dock margin/shadow) for razor-sharp Retina in-app branding.
    master = render_framed(src, 1024, inset_ratio=0.0, with_shadow=False)
    master.resize((512, 512), Image.Resampling.LANCZOS).save(
        OUT_MARK, format="PNG", optimize=True
    )


def main() -> None:
    if not SOURCE.is_file():
        raise SystemExit(f"Missing master icon source: {SOURCE}")
    src = Image.open(SOURCE).convert("RGBA")
    build_icns(src)
    build_ico(src)
    build_mark(src)
    print(f"Generated {OUT_ICNS.relative_to(ROOT)} ({OUT_ICNS.stat().st_size} bytes)")
    print(f"Generated {OUT_ICO.relative_to(ROOT)} ({OUT_ICO.stat().st_size} bytes)")
    print(f"Generated {OUT_MARK.relative_to(ROOT)} ({OUT_MARK.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
