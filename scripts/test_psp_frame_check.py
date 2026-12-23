"""Unit tests for psp_frame_check.py.

Run: python3 -m unittest discover -s scripts -p "test_*.py"
"""

import contextlib
import io
import os
import struct
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import psp_frame_check as fc  # noqa: E402

STRIDE = 512


def _bmp(pixel, width=STRIDE, height=fc.SCREEN_H, bpp=32):
    """A 32-bit BMP laid out like PPSSPP's, pixel(x, y) -> 0xAARRGGBB."""
    body = b"".join(
        struct.pack("<I", pixel(x, y)) for y in range(height) for x in range(width)
    )
    header = b"BM" + struct.pack("<IHHI", 54 + len(body), 0, 0, 54)
    header += struct.pack("<IiiHHIIiiII", 40, width, height, 1, bpp, 0, 0, 0, 0, 0, 0)
    return header + body


def _drawn(x, y):
    return 0xFF000000 | (x // 4) << 8 | y // 4


class FrameCheckTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = tmp.name

    def _write(self, name, data):
        path = os.path.join(self.dir, name)
        with open(path, "wb") as f:
            f.write(data)
        return path

    def _run(self, *paths):
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
            code = fc.main(["psp_frame_check.py", *paths])
        return code, out.getvalue()

    def test_drawn_and_reacting_frame_passes(self):
        a = self._write("a.bmp", _bmp(_drawn))
        b = self._write("b.bmp", _bmp(lambda x, y: 0 if y < 80 else _drawn(x, y)))
        self.assertEqual(self._run(a, b)[0], 0)

    def test_solid_frame_fails(self):
        a = self._write("a.bmp", _bmp(lambda x, y: 0xFF804020))
        code, out = self._run(a)
        self.assertEqual(code, 1)
        self.assertIn("looks blank", out)

    def test_mostly_one_colour_fails_despite_many_colours(self):
        a = self._write("a.bmp", _bmp(lambda x, y: _drawn(x, y) if y < 40 else 0))
        self.assertEqual(self._run(a)[0], 1)

    def test_stride_padding_and_alpha_are_ignored(self):
        # Colourful only right of the visible 480 columns / only in alpha.
        a = self._write("a.bmp", _bmp(lambda x, y: x * y if x >= 480 else 0))
        b = self._write("b.bmp", _bmp(lambda x, y: (x & 0xFF) << 24))
        self.assertEqual(self._run(a)[0], 1)
        self.assertEqual(self._run(b)[0], 1)

    def test_frozen_screen_fails(self):
        a = self._write("a.bmp", _bmp(_drawn))
        # A clock tick is not a reaction to the button.
        b = self._write("b.bmp", _bmp(lambda x, y: 0 if y > 260 else _drawn(x, y)))
        for later in (a, b):
            code, out = self._run(a, later)
            self.assertEqual(code, 1)
            self.assertIn("did not react", out)

    def test_unusable_input_is_an_error(self):
        good = _bmp(_drawn)
        bad = {
            "missing": None,
            "text": b"not a picture" * 10,
            "truncated": good[:-1],
            "small": _bmp(_drawn, width=64),
        }
        for name, data in bad.items():
            path = os.path.join(self.dir, name)
            if data is not None:
                self._write(name, data)
            with self.subTest(name):
                self.assertEqual(self._run(path)[0], 2)


if __name__ == "__main__":
    unittest.main()
