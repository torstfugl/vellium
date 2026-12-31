# Local changes to Parley Engine 0.13.0

The source is from the crates.io release at Parley commit
`32a137efbb228ad0b1c6a46b979dfb55d4584eae`. The local
`macos-legacy-ascent` feature adjusts the ascent of resolved Times,
Helvetica and Courier faces. Parley's public layout API does not expose
an override for a resolved face's ascent. The feature applies to both
shaped runs and primary-font metrics for spans with no shaped run.

The adjustment follows Chromium 159.0.8154.6's `AscentDescentWithHacks`
in `third_party/blink/renderer/platform/fonts/font_metrics.cc`.

On Windows the ascent, descent and line gap of all fonts are those of DirectWrite, as in
Chromium: `FontMetrics::win_lines` reads them.

`installed_face.rs` is new. On Windows a blob can stand for one face of an installed font,
such as a named instance of a variable font. Shaping and metrics then keep to its place on
the axes, and `stands_for_another` tells Parley which fonts of a collection file to skip.

`LineBreakContext` also has the byte offset of the potential break. Vellium
marks the edges of padded inline boxes with inline objects, and lines may not
wrap between such an edge and what is in the box. The characters around it do
not tell an edge from an atomic box.

Clones of a `ShapedText` share its data until one of them changes, and shaping
gives back the capacity it did not use. Parley clones a shaped layout for each
width it breaks lines at, and these are kept. Text of up to 4 KiB is shaped into
buffers that the shaper keeps, and copied out of them. Threads that shape at the
same time wait for each other in some allocators.

Shaping does not ask for the font of an ASCII character again while the style
and the font stay the same. Asking reads the character map of the font for each
character. The metrics of the last fonts and sizes are kept too.

A tab takes the glyph of a space, and `ShapedText::set_tab_advance` sets how far
it reaches. `FontMetrics::space_advance` gives the advance of a space, which tab
stops are placed by.

A soft hyphen has no glyph until `ShapedText::set_soft_hyphen` shows those in
`ShapedRun::hyphen`, which a run also has if `ShapeOptions::hyphenates` says that its words
can be hyphenated. `ShapeOptions::hyphen` is the text of the hyphen. Its characters are not
kerned, and come from the font of the run. The rules for Chinese and Japanese in `analysis.rs` go to the
languages that Chromium has them for with `line-break: auto` and `loose`.

`expandable.rs` has the characters that Chromium widens justified lines beside,
found by laying each one out in Chromium 159. `ShapedCluster::is_expandable_after`
tells the clusters beside one.

`caps.rs` is new. `ShapeOptions::caps` asks for small capitals, which come from
the features of the font or, where it has none, are made: a run is split into
the letters that get them and the rest, and the letters are shaped as capitals
of a smaller size. `ShapedRun::font_size` has that size.

Layouts are kept, so what there is one of for each character is small. A flag of
`CharacterFlags` says whether a character begins a grapheme, and a `ShapedCluster` has
the length of its characters in 16 bits. Longer clusters go on in others without glyphs.
The runs in a font and size share their `FontMetrics`, and their ranges have 32 bits.
