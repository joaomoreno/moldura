#!/usr/bin/env python3
"""Pure-stdlib PNG pixel assertions for Moldura display screenshots."""

import struct
import sys
import zlib


def paeth(a: int, b: int, c: int) -> int:
    p = a + b - c
    pa = abs(p - a)
    pb = abs(p - b)
    pc = abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    if pb <= pc:
        return b
    return c


def decode_png(path: str):
    with open(path, "rb") as f:
        data = f.read()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError(f"{path}: not a PNG file")

    pos = 8
    width = height = bit_depth = color_type = 0
    idat_chunks = []
    while pos + 8 <= len(data):
        length = struct.unpack(">I", data[pos : pos + 4])[0]
        ctype = data[pos + 4 : pos + 8]
        chunk_data = data[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if ctype == b"IHDR":
            width, height, bit_depth, color_type, _, _, _ = struct.unpack(">IIBBBBB", chunk_data)
        elif ctype == b"IDAT":
            idat_chunks.append(chunk_data)
        elif ctype == b"IEND":
            break

    if bit_depth != 8 or color_type not in (2, 6):
        raise ValueError(f"{path}: unsupported PNG format bit_depth={bit_depth} color_type={color_type}")

    bpp = 3 if color_type == 2 else 4
    stride = width * bpp
    raw = zlib.decompress(b"".join(idat_chunks))
    if len(raw) < height * (stride + 1):
        raise ValueError(f"{path}: truncated IDAT data")

    pixels = bytearray(height * stride)
    for y in range(height):
        row_in = y * (stride + 1)
        filt = raw[row_in]
        row_out = y * stride
        prev_out = (y - 1) * stride
        for x in range(stride):
            val = raw[row_in + 1 + x]
            a = pixels[row_out + x - bpp] if x >= bpp else 0
            b = pixels[prev_out + x] if y > 0 else 0
            c = pixels[prev_out + x - bpp] if (y > 0 and x >= bpp) else 0
            if filt == 0:
                recon = val
            elif filt == 1:
                recon = (val + a) & 0xFF
            elif filt == 2:
                recon = (val + b) & 0xFF
            elif filt == 3:
                recon = (val + ((a + b) >> 1)) & 0xFF
            elif filt == 4:
                recon = (val + paeth(a, b, c)) & 0xFF
            else:
                raise ValueError(f"{path}: unsupported PNG filter {filt}")
            pixels[row_out + x] = recon

    return width, height, bpp, pixels


def region_stats(width, height, bpp, pixels, x0, y0, x1, y1):
    total = 0
    max_val = 0
    count = 0
    for y in range(max(0, y0), min(height, y1)):
        row = y * width * bpp
        for x in range(max(0, x0), min(width, x1)):
            idx = row + x * bpp
            r, g, b = pixels[idx], pixels[idx + 1], pixels[idx + 2]
            lum = (r + g + b) // 3
            total += lum
            if lum > max_val:
                max_val = lum
            count += 1
    mean = total / count if count else 0.0
    return mean, max_val


def main():
    cmd = sys.argv[1]
    path = sys.argv[2]
    w, h, bpp, px = decode_png(path)

    if cmd == "non-black":
        min_mean = float(sys.argv[3]) if len(sys.argv) > 3 else 1.0
        mean, max_val = region_stats(w, h, bpp, px, 0, 0, w, h)
        assert mean >= min_mean and max_val > 10, (
            f"{path}: expected non-black image (mean={mean:.2f}, max={max_val})"
        )
        print(f"OK non-black {path} ({w}x{h}, mean={mean:.2f}, max={max_val})")

    elif cmd == "center-non-black":
        mean, max_val = region_stats(w, h, bpp, px, w // 4, h // 4, (3 * w) // 4, (3 * h) // 4)
        assert mean >= 0.5 and max_val > 10, (
            f"{path}: expected non-black center (mean={mean:.2f}, max={max_val})"
        )
        print(f"OK center-non-black {path} (mean={mean:.2f}, max={max_val})")

    elif cmd == "black":
        mean, max_val = region_stats(w, h, bpp, px, 0, 0, w, h)
        assert max_val <= 2 and mean <= 0.5, (
            f"{path}: expected black frame (mean={mean:.2f}, max={max_val})"
        )
        print(f"OK black {path} (mean={mean:.2f}, max={max_val})")

    elif cmd == "letterbox-portrait":
        # Portrait photo on 800x480 has black pillarbox bars on left & right.
        c_mean, c_max = region_stats(w, h, bpp, px, w // 3, h // 4, (2 * w) // 3, (3 * h) // 4)
        l_mean, l_max = region_stats(w, h, bpp, px, 0, 0, w // 10, h)
        r_mean, r_max = region_stats(w, h, bpp, px, (9 * w) // 10, 0, w, h)
        assert c_mean > 5.0 and c_max > 20, f"{path}: center not lit (mean={c_mean:.2f})"
        assert l_mean < 2.0 and l_max <= 5, f"{path}: left pillarbox not black (mean={l_mean:.2f}, max={l_max})"
        assert r_mean < 2.0 and r_max <= 5, f"{path}: right pillarbox not black (mean={r_mean:.2f}, max={r_max})"
        print(f"OK letterbox-portrait {path} (center={c_mean:.2f}, L={l_mean:.2f}, R={r_mean:.2f})")

    elif cmd == "letterbox-landscape":
        # Tall/wide landscape photo on 800x480 (e.g. 800x200) has black letterbox bars top & bottom.
        c_mean, c_max = region_stats(w, h, bpp, px, w // 4, h // 3, (3 * w) // 4, (2 * h) // 3)
        t_mean, t_max = region_stats(w, h, bpp, px, 0, 0, w, h // 10)
        b_mean, b_max = region_stats(w, h, bpp, px, 0, (9 * h) // 10, w, h)
        assert c_mean > 5.0 and c_max > 20, f"{path}: center not lit (mean={c_mean:.2f})"
        assert t_mean < 2.0 and t_max <= 5, f"{path}: top letterbox not black (mean={t_mean:.2f}, max={t_max})"
        assert b_mean < 2.0 and b_max <= 5, f"{path}: bottom letterbox not black (mean={b_mean:.2f}, max={b_max})"
        print(f"OK letterbox-landscape {path} (center={c_mean:.2f}, T={t_mean:.2f}, B={b_mean:.2f})")

    elif cmd == "dimmed":
        dim_path = sys.argv[3]
        w2, h2, bpp2, px2 = decode_png(dim_path)
        bright_mean, _ = region_stats(w, h, bpp, px, 0, 0, w, h)
        dim_mean, _ = region_stats(w2, h2, bpp2, px2, 0, 0, w2, h2)
        assert dim_mean < bright_mean * 0.7, (
            f"expected {dim_path} (mean={dim_mean:.2f}) < 0.7 * {path} (mean={bright_mean:.2f})"
        )
        print(f"OK dimmed {dim_path} ({dim_mean:.2f} < {bright_mean:.2f})")

    elif cmd == "banner":
        mean, max_val = region_stats(w, h, bpp, px, 0, 0, w, h // 5)
        assert mean > 0.5 and max_val > 20, (
            f"{path}: expected non-black status banner at top (mean={mean:.2f}, max={max_val})"
        )
        print(f"OK banner {path} (mean={mean:.2f}, max={max_val})")

    else:
        raise ValueError(f"Unknown check: {cmd}")


if __name__ == "__main__":
    main()
