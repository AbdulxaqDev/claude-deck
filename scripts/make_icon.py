"""Generate the app icon source (1024x1024 PNG) with only the stdlib.
Run: python3 scripts/make_icon.py && npx tauri icon app-icon.png
"""
import struct, zlib, sys

N = 1024
px = bytearray(N * N * 4)

def rr_inside(x, y, x0, y0, x1, y1, r):
    if x < x0 or x > x1 or y < y0 or y > y1:
        return False
    cx = min(max(x, x0 + r), x1 - r)
    cy = min(max(y, y0 + r), y1 - r)
    return (x - cx) ** 2 + (y - cy) ** 2 <= r * r

def fill_rr(x0, y0, x1, y1, r, col):
    for y in range(int(y0), int(y1) + 1):
        for x in range(int(x0), int(x1) + 1):
            if rr_inside(x + .5, y + .5, x0, y0, x1, y1, r):
                i = (y * N + x) * 4
                px[i:i + 4] = bytes(col)

M = 100  # macOS icon grid margin
fill_rr(M, M, N - M, N - M, 185, (28, 29, 34, 255))           # body
fill_rr(M + 40, M + 40, 400, N - M - 40, 120, (40, 42, 50, 255))  # sidebar
for k, c in enumerate([(217, 119, 87, 255), (95, 98, 110, 255), (95, 98, 110, 255)]):
    y = 260 + k * 110
    fill_rr(190, y, 350, y + 50, 25, c)                       # chat rows
# prompt chevron ">" and cursor "_" in the terminal area
def thick_line(xa, ya, xb, yb, w, col):
    steps = int(max(abs(xb - xa), abs(yb - ya)))
    for s in range(steps + 1):
        t = s / steps
        fill_rr(xa + (xb - xa) * t - w, ya + (yb - ya) * t - w,
                xa + (xb - xa) * t + w, ya + (yb - ya) * t + w, w, col)
orange = (217, 119, 87, 255)
thick_line(500, 420, 610, 512, 30, orange)
thick_line(610, 512, 500, 604, 30, orange)
fill_rr(650, 575, 820, 630, 26, (220, 220, 225, 255))

raw = b"".join(b"\x00" + bytes(px[y * N * 4:(y + 1) * N * 4]) for y in range(N))
def chunk(t, d):
    return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xffffffff)
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", N, N, 8, 6, 0, 0, 0)) \
    + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")
open(sys.argv[1] if len(sys.argv) > 1 else "app-icon.png", "wb").write(png)
