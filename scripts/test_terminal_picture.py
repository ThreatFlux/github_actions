"""Check the pictures by decoding them again."""

import struct
import unittest
import zlib

import terminal_picture as picture
from terminal_picture import Line, draw


def decode(png):
    """Return the size of a picture and its rows of RGB pixels."""
    chunks, at = {}, 8
    while at < len(png):
        (length,) = struct.unpack(">I", png[at : at + 4])
        kind, body = png[at + 4 : at + 8], png[at + 8 : at + 8 + length]
        if zlib.crc32(kind + body) != struct.unpack(">I", png[at + 8 + length : at + 12 + length])[0]:
            raise AssertionError(f"bad checksum in {kind}")
        chunks[kind] = body
        at += length + 12
    width, height, depth, color, *_ = struct.unpack(">IIBBBBB", chunks[b"IHDR"])
    if (depth, color) != (8, 3):
        raise AssertionError("expected a palette picture")
    colors = [tuple(chunks[b"PLTE"][start : start + 3]) for start in range(0, len(chunks[b"PLTE"]), 3)]
    pixels = zlib.decompress(chunks[b"IDAT"])
    rows = [pixels[row * (width + 1) + 1 : (row + 1) * (width + 1)] for row in range(height)]
    return width, height, [[colors[index] for index in row] for row in rows]


class TerminalPictureTests(unittest.TestCase):
    def test_every_character_has_its_own_glyph(self):
        self.assertEqual(len(set(picture.GLYPHS)), len(picture.GLYPHS))
        self.assertEqual(len(picture.sheet()), picture.SHEET_ROWS * picture.CELL_HEIGHT * 2)
        for bold in (False, True):
            drawn = {picture.glyph(character, bold) for character in map(chr, range(0x20, 0x7F))}
            self.assertEqual(len(drawn), 95)
            self.assertFalse(any(map(any, picture.glyph(" ", bold))))

    def test_the_picture_holds_the_title_bar_and_every_line(self):
        width, height, rows = decode(draw("before", "BEFORE", [Line("$ a --version", "command"), Line("a 1.0.0")]))
        self.assertEqual(width, picture.COLUMNS * picture.CELL_WIDTH + 2 * picture.MARGIN)
        self.assertEqual(height, picture.HEADER_HEIGHT + 2 * picture.CELL_HEIGHT + picture.MARGIN)
        self.assertEqual(rows[0][0], picture.HEADERS["before"])
        self.assertEqual(rows[-1][0], picture.BACKGROUND)
        command = rows[picture.HEADER_HEIGHT + picture.MARGIN // 2 :][: picture.CELL_HEIGHT]
        self.assertIn(picture.WHITE, {pixel for row in command for pixel in row})

    def test_the_sides_have_different_colors(self):
        self.assertNotEqual(draw("before", "x", []), draw("after", "x", []))

    def test_a_long_line_wraps_and_an_unknown_character_is_a_box(self):
        self.assertEqual([len(part.text) for part in picture.wrap(Line("x" * 250))], [110, 110, 30])
        self.assertEqual(picture.wrap(Line("")), [Line("")])
        self.assertEqual(draw("after", "x", [Line("\U0001f512")]), draw("after", "x", [Line("□")]))

    def test_a_very_long_output_is_cut_with_a_note(self):
        lines = [Line(str(number)) for number in range(picture.MAX_LINES + 5)]
        _, height, _ = decode(draw("after", "x", lines))
        expected = [*lines[: picture.MAX_LINES], Line("[5 more lines are left out of the picture]", "note")]
        self.assertEqual(height, picture.HEADER_HEIGHT + len(expected) * picture.CELL_HEIGHT + picture.MARGIN)


if __name__ == "__main__":
    unittest.main()
