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
- `float.rs`, `block.rs`: the float context is written again. Each block has the
  floats around it in its own space, and gives back a record of what it asked
  about them and of its own floats. With that record its layout can be kept
  while the floats near it stay the same. A float also counts only where it
  reaches between the edges of the block, as in Chromium.
- `block.rs`: a block whose margins collapse with those of its children is laid
  out again at its final place if floats are near. `traits.rs` asks the tree
  whether a block has floats that reach out of it, since its size alone is then
  not enough. `Cargo.toml` turns floats on wherever blocks are.
- `block.rs`, `float.rs`: a box with a context of its own counts its width beside
  the floats before it in what its parent is sized by.
- `traits.rs`: the tree can say that a block only groups some of the children of
  the block around it (`is_group`). Margins and floats at its start then go where
  they would without the group. An empty block with `clear` asks how far
  down the floats reach in the block around the group, and the group is laid out
  again only if that answer changes.
- `block.rs`, `traits.rs`: a block that is a button is as wide as its content if it
  has no width and does not stretch (`fits_content`).
- `block.rs`: a box with a context of its own is aligned by `-webkit-center` or
  `-webkit-right` in the space beside a float, and `clear` moves it below a float
  with no width.
- `block.rs`: a table in a box sized by its content counts with the width that it
  gets, not with its `width`.
- `block.rs`, `traits.rs`: `last_block_child_with_height` can end the content of
  a block before its last child, as `-webkit-line-clamp` does. A group only
  says how much of its height counts (`note_group_height`).
- `block.rs`: the static position of an out-of-flow box after an empty block that
  margins collapse through is below the bottom margin of that block as well.
- `traits.rs`, `oof.rs`: the tree can say that an out-of-flow box
  goes past a containing block (`passes`), as the backdrop of a transformed dialog
  does.
- `flexbox.rs`, `grid/alignment.rs`: an item with an auto margin that is larger
  than its line or area reaches out of it at the end.
- `common/table.rs`, `flexbox.rs`, `grid/alignment.rs`, `grid/types/grid_item.rs`,
  `oof.rs`, `style/flex.rs`, `style/grid.rs`, `style/mod.rs`: a table is never
  smaller than its content, whatever its size, its maximum size or the box around
  it say.
- `block.rs`: a block with a known size that is only measured still says which
  margin goes out of it at the top, if there can be one.
- `block.rs`, `traits.rs`: `grows_with_floats` can keep the floats in a block
  from making it higher, as `-webkit-line-clamp` does.
- `flexbox.rs`, `traits.rs`: with `fits_flex_items`, as in a `-webkit-box`, items
  fit their content up to the size of the container and do not shrink.
- `track_sizing.rs`: rows of a grid with an open height are not sized under a
  constraint, but have all the space they want. When the size of the grid is known,
  that is the space, also in the second pass for percentages.
- `track_sizing.rs`: tracks with a minimum of `auto` do not grow for the
  `max-content` size of an item over more than one track before the others do.
- `track_sizing.rs`: an item without a size also limits how far its track grows
  for an item over more than one.
- `track_sizing.rs`: an item over more than one track of which some are flexible has no
  automatic minimum size, also under a constraint.
- `grid/mod.rs`: rows with flex factors below one in sum take their part of the height
  once it is known. The baseline of a grid is that of its first item in the order of
  the grid.
- `grid_item.rs`: the automatic minimum size of a scroll container is its padding and
  border.
- `block.rs`, `flexbox.rs`, `grid_item.rs`, `style/mod.rs`: `compressed_width` gives the least
  width of a field or an image with a percentage of an unknown width, as in Chromium. It
  counts in flex containers and in `min-content` tracks too.
- `float_shape.rs` is new: what the lines beside a float go around instead of its
  margin box. `float_shape` in `traits.rs` asks the tree for it, `float.rs` keeps it with
  the float, and `find_line_slot` goes by it. As in Chromium, a line beside a shape that
  has no room moves down one pixel at a time.
- `subgrid.rs` is new, and the rest of the grid algorithm calls it: `subgrid` for
  the columns, the rows or both. `compute_grid_layout` now sets the grid up in
  `set_up_grid` and sizes its tracks in `size_columns` and `size_rows`. A grid takes
  the items of its subgrids into the sizes of its tracks, and hands the tracks down
  with `set_subgrid` in `traits.rs`. The layout of a subgrid depends on those, so
  a tree that keeps layouts has to compare them as well. The outer grid only measures
  the items of a subgrid for their baselines (`measure_baseline`), so the subgrid can
  keep the places that they have. `Style::subgrid` has the
  line names. A grid that asks for tracks and has no grid around it gets narrow
  ones, as in Chromium.
- `oof.rs`: `perform_oof_layout` asks the tree for the place of each box just before
  its layout, with `place_by_anchors` in `traits.rs`, and `try_oof_place` lays one out
  for a place that it may get. A box can be centered on a point, and one that is too
  large for its area goes on in the containing block. The boxes come in document
  order, those that come out of others too, and then those in the top layer.
  `adds_overflow` leaves the fixed boxes out of what the root scrolls.
- `common/content_limits.rs` is new: `min-height` and `max-height` by content.
  `content_limits` in `traits.rs` says which boxes have one. Such a box holds its
  height between them itself when it is laid out, and flex, grid and absolute layout
  measure it for the result (`limited_height`). A column needs the height of the
  content for all its items first (`hold_content_height`). While such a box is laid out,
  `percentage_height` has the height that it would have without those limits: its
  percentages, its rows and the lines of a column go by that, and with no known
  height the layout only measures the content.
- `flexbox.rs`, `oof.rs`: a minimum or maximum size of `stretch` is that of the line or
  of the space in the containing block (`stretch_limits` in `traits.rs`).
- `block.rs`: a size of `stretch` is as large for a replaced element as for any other box.
- `flexbox.rs`: a minimum size in percent of nothing is none, and not the automatic one.
  A column as high as its content holds the flex basis of its items under their maximum.
- `block.rs`: a block without a height that is only measured lets its margins collapse
  through it. The last margin in a block whose height comes from `aspect-ratio` stays in
  it.
- `block.rs`, `flexbox.rs`, `leaf.rs`, `oof.rs`, `grid/`: a box is never smaller than its
  padding and border, but it can be smaller than its scrollbars (`scrollbars_in_border`).
- `util/resolve.rs`: lengths from percentages, `calc()` and `aspect-ratio` are whole 64ths
  of a pixel (`in_64ths`), as Chromium keeps them.
- `float.rs`: a line that goes down beside the shape of a float tries fewer places once
  that is 65,536 pixels long. An edge that is not a number does not panic.
- `block.rs`, `traits.rs`: a block with a context of its own and nothing in it but text
  takes a short way, `compute_around_line`, and `only_line` says which ones those are. With
  debug assertions it is compared with the general one. The items of a block are kept in
  place when there is one, and `Cargo.toml` turns `smallvec` on for blocks.
- `geometry.rs`, `flexbox.rs`, `oof.rs`, `leaf.rs`, `block.rs`, `grid/`: the limits of a box
  with `aspect-ratio` reach the other axis only where that has no size of its own, and a
  minimum and a maximum from there do not undo those of the axis itself
  (`transfer_limits`). A flex or grid box takes its width from a height that it is given
  (`width_by_ratio`).
- `flexbox.rs`, `grid/`, `oof.rs`: an item or an absolute box with `aspect-ratio` grows with
  its content (`grows_from_ratio` in `traits.rs`). The cross size of a flex item goes by
  the main size that it has in the end. The ratio of a stretched item goes by the size of
  the line only where the container has that size.
- `flexbox.rs`: an item as wide as `min-content` or `max-content` counts as that wide in the
  least width of a row. A column in a space with a height is as high as its items, as one
  without. The baseline of a reversed row is that of its last item.
- `oof.rs`: the height of an absolute box that comes from its content is not definite.
- `grid/mod.rs`: rows are aligned in the height that the content gives a grid with a ratio.
