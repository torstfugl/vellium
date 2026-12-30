# SPDX-License-Identifier: MIT
"""Writes capitals.ttf, a font with every feature for small capitals.

Run with fontTools 4 installed: `python3 capitals.py`. The advance of a glyph
tells which feature it came from, and is 10 units wider before a glyph that was
shaped along with it.
"""

from pathlib import Path

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

LOWER = ["a", "b"]
UPPER = ["A", "B"]
FEATURES = {
    "smcp": (600, [*LOWER, "one"]),
    "c2sc": (650, [*UPPER, "one"]),
    "pcap": (700, [*LOWER, "one"]),
    "c2pc": (750, [*UPPER, "one"]),
    "unic": (800, [*LOWER, *UPPER, "one"]),
}

advances = {".notdef": 500, "space": 500, "one": 500, "a": 500, "b": 500, "A": 450, "B": 450}
rules = ""
for tag, (advance, letters) in FEATURES.items():
    advances |= {f"{letter}.{tag}": advance for letter in letters}
    rules += f"feature {tag} {{ {' '.join(f'sub {letter} by {letter}.{tag};' for letter in letters)} }} {tag};\n"
every = f"[{' '.join(name for name in advances if name != '.notdef')}]"
rules += f"feature kern {{ pos {every} {every} 10; }} kern;\n"

pen = TTGlyphPen(None)
for index, point in enumerate([(50, 0), (50, 500), (400, 500), (400, 0)]):
    (pen.lineTo if index else pen.moveTo)(point)
pen.closePath()
bar, empty = pen.glyph(), TTGlyphPen(None).glyph()

builder = FontBuilder(1000, isTTF=True)
builder.setupGlyphOrder(list(advances))
builder.setupCharacterMap({32: "space", 49: "one", **{ord(letter): letter for letter in LOWER + UPPER}})
builder.setupGlyf({name: empty if name == "space" else bar for name in advances})
builder.setupHorizontalMetrics({name: (advance, 50) for name, advance in advances.items()})
builder.setupHorizontalHeader(ascent=800, descent=-200)
builder.setupNameTable({"familyName": "Capitals", "styleName": "Regular"})
builder.setupOS2(sTypoAscender=800, sTypoDescender=-200, usWinAscent=800, usWinDescent=200)
builder.setupPost(keepGlyphNames=False)
builder.addOpenTypeFeatures(rules)
builder.font.recalcTimestamp = False
builder.font["head"].created = builder.font["head"].modified = 0
builder.save(Path(__file__).with_name("capitals.ttf"))
