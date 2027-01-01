# Local changes to Parley 0.13.0

The source is from the crates.io release at Parley commit
`32a137efbb228ad0b1c6a46b979dfb55d4584eae`. A comment that starts with
`Vellium:` marks each change. The cases that compare them with Chromium are in
`crates/vellium-layout/tests/static_layout/pages.rs`.

- `layout/tabs.rs` is new. A tab reaches to the next tab stop of its line, by
  the `tab_size` of its style. `line_break.rs` sets its advance when the line is
  broken, and `data.rs` adds it up for the content widths. The stops of a line
  beside a float count from where `BreakerState::set_line_start` says.
- `spacing.rs`: a tab gets no letter spacing, as that is in the distance of the
  stops, and justified lines get wider at tabs too.
- `line_break.rs`: white space at the end of a line gets the direction of the
  paragraph (UAX #9, L1), so it goes to the end of the line also after text in
  the other direction.
- `line.rs`: `Line::justified_advance` counts what justification adds.
- `line.rs`: `GlyphRun::place` and `Line::glyph_run` keep what is worked out for a glyph
  run, to have it again on another thread. `GlyphRun::visit_glyphs` gives the glyphs and
  the text behind them in one walk.
- `IndentOptions::continues` is for text after other content of its paragraph,
  whose first line is not the first of the paragraph.
- `line_break.rs`: a line that wraps at a soft hyphen shows a hyphen and has the
  room for it, and `data.rs` counts it in the content widths. Whoever overrides
  the opportunities reads `TextStyle::soft_hyphens`.
- `layout/hyphens.rs` is new. A line that has no room for a word asks the `Hyphenator` of the
  layout for the places in it, goes back to the start of the word and wraps at the last place
  whose hyphen has room. The rest of a word is a word of its own on the next line, as in
  Chromium. The content widths take the places of whole words, and
  `BreakLines::hyphenate_whole_words` has lines take them too. No cluster has the hyphen: the
  last item of the line says so, the glyph run ends with it, and `Run::hyphen_advance` and
  `Line::hyphen_advance` give its width. A hyphen without room leaves a line to a break
  between any letters where the text has those.
- `TextStyle::hyphen` is the text of hyphens, and `TextStyle::hyphenates` says whether the
  hyphenator of the layout has a say in the text.
- `spacing.rs`: justified lines also get wider beside ideographs, kana and symbols,
  and `Layout::set_text_justify` changes where.
- `shape/mod.rs`: an emoji takes the emoji font before the generic families, and
  before all fonts if the text asks for one with U+FE0F.
- `line_break.rs`: a line has room for 1/64 of a pixel more than its width in whole
  1/64, as in Chromium.
- `TextStyle::caps` says which small capitals to make for a font without them, and
  `SpanMetrics::font_size` the size of the text around those.
- Layouts are kept, so their lists have no more room than they need, the decorations of
  a `Style` are boxed, and a run takes its synthesis from its font.
- `inline_box.rs`, `line_break.rs`: an out-of-flow box with a height makes its
  line as high as a box without any width does. With `InlineBox::opens` it goes
  to the next line where the text wraps between it and the text after it.
- `analysis.rs`, `line_break.rs`, `data.rs`: `word-break`, `line-break` and
  `overflow-wrap` of the text before a break decide about it, not those of the
  text after it.
- `line_break.rs`, `style_metrics.rs`: lines, and what is raised or lowered on
  them, can be between two pixels. Only the ascent, the descent and the space
  above and below the text are whole ones. Lines start at 64ths of a pixel.
- `line_break.rs`: a line can wrap after a box without a width.
- `layout/aligned.rs` is new. A line places an inline box in the middle or at an
  edge of the text around it, or at an edge of the line, by all that is in it on
  that line. `VerticalAlign::group` says which one text or a box is in, and
  `Layout::set_aligned_groups` gives their sizes.
- `shape/mod.rs`: an out-of-flow box goes along with the direction of the text
  after it, and with that of the paragraph at the end.
- `shape/mod.rs`: a language that fontique has no fallback fonts for, such as English,
  asks for those of the script alone, which fontique keeps.
- `data.rs`: whitespace at the end of a line does not count in the content widths
  of text in the other direction than the paragraph either.
- `font.rs`: `FontContext::find_family` finds the family for a name and the attributes of a
  style in place of the collection. Vellium sets it on Windows.
- `builder.rs`, `data.rs`, `shape/mod.rs`: copies of a layout share its styles, their
  metrics, runs and items, and `line_break.rs` keeps the few style indices of a line in
  place.
- `layout.rs`, `data.rs`: `Layout::unbroken` copies a layout without its lines, and
  `Layout::take_shaped` does so into another one that has room for lines.
  `line_break.rs` leaves some of that room.
