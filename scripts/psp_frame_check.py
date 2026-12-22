#!/usr/bin/env python3
"""Check screenshots that PPSSPPHeadless saved of a PSP EBOOT.

    psp_frame_check.py FRAME.bmp [LATER.bmp]

FRAME must look drawn: enough distinct colours, and no single colour covering
nearly all of it (a blank, cleared or solid-colour screen fails). LATER, taken
after an input event, must differ from FRAME in a good part of the screen: a
frozen display or an ignored button press fails.

There is no golden image on purpose. The dashboard shows the host's clock, and
a comparison with a stored picture would break on every intended UI change.

Input is the BMP that `--screenshot-at` / `--screenshot-save` writes: 32 bits
per pixel, 512 pixels of stride of which the left 480 are the PSP's screen.
Exits 0 when the checks pass, 1 when one fails, 2 on unusable input.
"""

import collections
import struct
import sys

SCREEN_W = 480
SCREEN_H = 272
MIN_COLOURS = 64
MAX_DOMINANT = 0.80
MIN_CHANGED = 0.10


def load_frame(path):
    """Return the visible pixels of a PPSSPP BMP as a tuple of 32-bit ints."""
    with open(path, "rb") as f:
        data = f.read()
    if len(data) < 54 or data[:2] != b"BM":
        raise ValueError(f"{path}: not a BMP file")
    offset = struct.unpack_from("<I", data, 10)[0]
    width, height, _, bpp = struct.unpack_from("<iiHH", data, 18)
    height = abs(height)
    if width < SCREEN_W or height != SCREEN_H or bpp != 32:
        raise ValueError(f"{path}: unexpected format {width}x{height}, {bpp} bpp")
    if len(data) < offset + width * height * 4:
        raise ValueError(f"{path}: truncated")
    pixels = []
    for row in range(height):
        words = struct.unpack_from(f"<{SCREEN_W}I", data, offset + row * width * 4)
        # Alpha is not displayed.
        pixels.extend(w & 0xFFFFFF for w in words)
    return tuple(pixels)


def colour_stats(pixels):
    """(number of distinct colours, share of the most common one)."""
    counts = collections.Counter(pixels)
    return len(counts), counts.most_common(1)[0][1] / len(pixels)


def changed_share(before, after):
    """Share of the pixels that differ between two frames."""
    return sum(a != b for a, b in zip(before, after)) / len(before)


def check(frame_path, later_path=None):
    """Return a list of problems (empty when the frames pass)."""
    problems = []
    frame = load_frame(frame_path)
    colours, dominant = colour_stats(frame)
    print(f"frame: {colours} colours, most common one covers {dominant:.1%}")
    if colours < MIN_COLOURS or dominant > MAX_DOMINANT:
        problems.append(
            f"screen looks blank: {colours} colours (need {MIN_COLOURS}), "
            f"most common covers {dominant:.1%} (limit {MAX_DOMINANT:.0%})"
        )
    if later_path is not None:
        changed = changed_share(frame, load_frame(later_path))
        print(f"after input: {changed:.1%} of the screen changed")
        if changed < MIN_CHANGED:
            problems.append(
                f"screen did not react to the button press: {changed:.1%} "
                f"changed (need {MIN_CHANGED:.0%})"
            )
    return problems


def main(argv):
    if len(argv) not in (2, 3) or argv[1].startswith("-"):
        print(__doc__, file=sys.stderr)
        return 2
    try:
        problems = check(*argv[1:])
    except (OSError, ValueError) as e:
        print(f"error: {e}", file=sys.stderr)
        return 2
    for problem in problems:
        print(problem)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
