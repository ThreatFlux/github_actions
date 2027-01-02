"""Draw captured terminal output as a PNG, with the standard library alone.

The glyphs are in ``terminal_font.png``: DejaVu Sans Mono 2.37 at 20 pixels,
drawn once, regular above bold, in the order of ``GLYPHS``. Nothing has to be
installed in the job that holds the write token, and the same text always gives
the same file.
"""

from __future__ import annotations

import struct
import zlib
from dataclasses import dataclass
from functools import cache
from pathlib import Path

GLYPHS = (
    "".join(map(chr, range(0x20, 0x7F))) + "".join(map(chr, (*range(0xA1, 0xAD), *range(0xAE, 0x100))))
    + "…–—‘’“”•→←↑↓✓✔✗✘⚠─│┌┐└┘├┤┬┴┼═║╔╗╚╝╠╣█▉▊▋▌▍▎▏░▒▓▶►●○◆■□�≤≥≠╭╮╯╰━┃┏┓┗┛┣┫┳┻╋╦╩╬╞╡╪╌┆▀▄▐▪▸◇★❯➜✖⏎"
)
SHEET = Path(__file__).resolve().with_name("terminal_font.png")
SIGNATURE = b"\x89PNG\r\n\x1a\n"
CELL_WIDTH, CELL_HEIGHT, SHEET_COLUMNS = 12, 26, 32
SHEET_ROWS = -(-len(GLYPHS) // SHEET_COLUMNS)
LEVELS = 16
MARGIN = 24
HEADER_HEIGHT = 46
COLUMNS = 110
MAX_LINES = 150

Color = tuple[int, int, int]
BACKGROUND: Color = (0x0D, 0x11, 0x17)
WHITE: Color = (0xFF, 0xFF, 0xFF)
# The styles of a line: its color and whether it is bold.
STYLES: dict[str, tuple[Color, bool]] = {
    "command": (WHITE, True),
    "output": ((0xC9, 0xD1, 0xD9), False),
    "note": ((0x8B, 0x94, 0x9E), False),
}
HEADERS: dict[str, Color] = {"before": (0x6E, 0x4A, 0x12), "after": (0x1A, 0x5C, 0x2E)}


@dataclass(frozen=True)
class Line:
    """One line of text in one of the ``STYLES``."""

    text: str
    style: str = "output"


def wrap(line: Line) -> list[Line]:
    """Cut a line that is wider than the picture, as a terminal does."""
    parts = [line.text[start : start + COLUMNS] for start in range(0, len(line.text), COLUMNS)]
    return [Line(part, line.style) for part in parts or [""]]


@cache
def sheet() -> tuple[bytes, ...]:
    """Return the rows of the glyph sheet, one byte per pixel from 0 to 15."""
    data = SHEET.read_bytes()
    chunks: dict[bytes, bytes] = {}
    at = len(SIGNATURE)
    while at < len(data):
        (length,) = struct.unpack(">I", data[at : at + 4])
        kind = data[at + 4 : at + 8]
        chunks[kind] = chunks.get(kind, b"") + data[at + 8 : at + 8 + length]
        at += length + 12
    width, height, depth, color, *_ = struct.unpack(">IIBBBBB", chunks[b"IHDR"])
    expected = (CELL_WIDTH * SHEET_COLUMNS, CELL_HEIGHT * SHEET_ROWS * 2, 4, 0)
    if (width, height, depth, color) != expected:
        raise ValueError("the glyph sheet does not match the script")
    packed, stride = zlib.decompress(chunks[b"IDAT"]), width // 2 + 1
    # Every row starts with its filter type, which is 0 in this file.
    rows = [packed[row * stride + 1 : (row + 1) * stride] for row in range(height)]
    return tuple(bytes(level for byte in row for level in (byte >> 4, byte & 15)) for row in rows)


@cache
def glyph(character: str, bold: bool) -> tuple[bytes, ...]:
    """Return the pixel rows of one character. An unknown one is a box."""
    index = GLYPHS.index(character if character in GLYPHS else "□")
    top = (index // SHEET_COLUMNS + (SHEET_ROWS if bold else 0)) * CELL_HEIGHT
    left = index % SHEET_COLUMNS * CELL_WIDTH
    return tuple(row[left : left + CELL_WIDTH] for row in sheet()[top : top + CELL_HEIGHT])


class Canvas:
    """Rows of palette indexes. Each ink gets 16 shades towards its background."""

    def __init__(self, width: int) -> None:
        self.width = width
        self.rows: list[bytes] = []
        self.palette = bytearray()

    def ink(self, color: Color, background: Color) -> int:
        """Add the shades of a color and return the index of the first, the background."""
        first = len(self.palette) // 3
        for level in range(LEVELS):
            self.palette += bytes(
                back + (front - back) * level // (LEVELS - 1) for front, back in zip(color, background, strict=True)
            )
        return first

    def space(self, height: int, ink: int) -> None:
        """Add empty rows."""
        self.rows += [bytes([ink]) * self.width] * height

    def text(self, text: str, ink: int, bold: bool) -> None:
        """Add one line of text."""
        shades = bytes(ink + level if level < LEVELS else 0 for level in range(256))
        drawn = [glyph(character, bold) for character in text[:COLUMNS]]
        left, blank = bytes([ink]) * MARGIN, bytes([ink])
        for row in range(CELL_HEIGHT):
            pixels = left + b"".join(rows[row] for rows in drawn).translate(shades)
            self.rows.append(pixels.ljust(self.width, blank))

    def png(self) -> bytes:
        """Encode the rows as a PNG with a palette."""
        header = struct.pack(">IIBBBBB", self.width, len(self.rows), 8, 3, 0, 0, 0)
        pixels = zlib.compress(b"".join(b"\0" + row for row in self.rows), 9)
        chunks = ((b"IHDR", header), (b"PLTE", bytes(self.palette)), (b"IDAT", pixels), (b"IEND", b""))
        return SIGNATURE + b"".join(
            struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body)) for kind, body in chunks
        )


def draw(side: str, title: str, lines: list[Line]) -> bytes:
    """Draw the lines below a colored title bar and return the PNG."""
    wrapped = [part for line in lines for part in wrap(line)]
    if len(wrapped) > MAX_LINES:
        left_out = len(wrapped) - MAX_LINES
        wrapped = [*wrapped[:MAX_LINES], Line(f"[{left_out} more lines are left out of the picture]", "note")]
    canvas = Canvas(COLUMNS * CELL_WIDTH + 2 * MARGIN)
    bar = canvas.ink(WHITE, HEADERS[side])
    inks = {style: canvas.ink(color, BACKGROUND) for style, (color, _) in STYLES.items()}
    canvas.space((HEADER_HEIGHT - CELL_HEIGHT) // 2, bar)
    canvas.text(title, bar, bold=True)
    canvas.space((HEADER_HEIGHT - CELL_HEIGHT) // 2, bar)
    canvas.space(MARGIN // 2, inks["output"])
    for line in wrapped:
        canvas.text(line.text, inks[line.style], STYLES[line.style][1])
    canvas.space(MARGIN // 2, inks["output"])
    return canvas.png()
