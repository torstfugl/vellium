# Local changes to Parley 0.13.0

The source is from the crates.io release at Parley commit
`32a137efbb228ad0b1c6a46b979dfb55d4584eae`. A comment that starts with
`Vellium:` marks each change. The cases that compare them with Chromium are in
`crates/vellium-layout/tests/static_layout/pages.rs`.

- `layout/tabs.rs` is new. A tab reaches to the next tab stop of its line, by
  the `tab_size` of its style. `line_break.rs` sets its advance when the line is
  broken, and `data.rs` adds it up for the content widths.
- `spacing.rs`: a tab gets no letter spacing, as that is in the distance of the
  stops, and justified lines get wider at tabs too.
