#!/usr/bin/env python3
"""zmandel — print an ASCII Mandelbrot set using fixed-point arithmetic."""

import sys

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(newline="\n")
if hasattr(sys.stderr, "reconfigure"):
    sys.stderr.reconfigure(newline="\n")

PALETTE = " .:-=+*#%@"


def usage():
    print("usage: zmandel <width> <height> <max_iter>", file=sys.stderr)
    return 2


def parse_arg(text):
    try:
        return int(text)
    except ValueError:
        return 0


def tdiv(a, b):
    if a >= 0:
        return a // b
    return -((-a) // b)


def main():
    args = sys.argv[1:]
    if len(args) != 3:
        return usage()
    width = parse_arg(args[0])
    height = parse_arg(args[1])
    max_iter = parse_arg(args[2])
    if width < 2 or height < 2 or max_iter < 1:
        return usage()

    scale = 1024
    min_x = -2 * scale
    max_x = 1 * scale
    min_y = -1 * scale
    max_y = 1 * scale
    limit = 4 * scale * scale
    span_x = max_x - min_x
    span_y = max_y - min_y

    out = []
    for py in range(height):
        ci = max_y - (py * span_y) // (height - 1)
        row = []
        for px in range(width):
            cr = min_x + (px * span_x) // (width - 1)
            zr = 0
            zi = 0
            iteration = 0
            while iteration < max_iter:
                zr2 = tdiv(zr * zr, scale)
                zi2 = tdiv(zi * zi, scale)
                if zr2 + zi2 > limit:
                    break
                cross = tdiv(2 * zr * zi, scale)
                zr = zr2 - zi2 + cr
                zi = cross + ci
                iteration += 1
            index = 9 if iteration >= max_iter else iteration % 9
            row.append(PALETTE[index])
        out.append("".join(row))
    sys.stdout.write("\n".join(out) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
