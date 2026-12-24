<!-- SPDX-License-Identifier: MIT -->
# Local changes to Taffy 0.16.0

The source is from the crates.io release at Taffy commit
`497de49c200daee81a18ce627bec98d5340ae57a`, without its examples. The archive
has no licence text, so `LICENSE` is from that commit.

Each change makes the layout that of Chromium 159, and a comment that starts
with `Vellium:` marks it. The tests are in
`crates/vellium-layout/tests/static_layout/pages.rs`.

- `block.rs`: when `max-height` cuts the content of a block off, the margin
  below its last child no longer collapses with its own.
- `flexbox.rs`: a column as high as its content adds up the hypothetical sizes
  of its items. An item with `flex-basis: 0` and `min-height: 0` adds nothing.
- `flexbox.rs`: percentages of a height that is not definite count as none for
  an item, also when the height is known by then.
- `flexbox.rs`: padding in percent counts in the width that an item starts from.
- `flexbox.rs`: a row sized by its content is no narrower than the flex basis
  of items that cannot shrink.
- `flexbox.rs`: a row that wraps is no narrower than the size or content of each
  item, whatever its flex basis.
- `flexbox.rs`: a box is never smaller than its padding and border, also when a
  block around it says so.
- `flexbox.rs`: an item with a width such as `min-content` does not stretch.
- `block.rs`, `flexbox.rs`, `geometry.rs`: `aspect-ratio` carries a minimum or
  maximum size over to the other axis only if that has no size of its own.
- `alignment.rs`: `space-between` packs items that overflow to the start of the
  flex direction, not to the start of the box.
