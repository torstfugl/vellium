<!-- SPDX-License-Identifier: MIT -->
# Local Stylo patches

This directory contains the published `stylo` 0.24.0 crate from Servo
Stylo commit `32359dc3f17780ee269980cb7a3a7f8597a1dc0e`. It remains under
MPL-2.0. See LICENSE for the full licence text.

## Parse SVG pointer-events keywords in Servo builds

Upstream candidate. In `values/specified/ui.rs`, remove the Gecko-only
guards on `PointerEvents` variants for the SVG keywords. Chromium accepts
these values on HTML as well as SVG and preserves them in computed style.
For example, a `var()` that resolves to `all` must override an inherited
`none`. The embedding renderer remains responsible for hit-test semantics.

## Keep computed font sizes unquantized in Servo builds

In `values/specified/font.rs`, `FontSize::to_computed_value_against` calls
`quantize_font_size` only in Gecko builds. Gecko snaps a computed font size
to whole app units (1/60 px); Chromium keeps the float. KaTeX sizes its
formulas at 1.21em, so under a 14px paragraph Chromium computes 16.94px
where the snapped size is 16.9333px, and every em length below it, such as
KaTeX's fractional `vertical-align`, differed from Chromium's.

## Parse scrollbar-gutter in Servo builds

In `properties/longhands.toml`, expose the existing ScrollbarGutter type to
Servo's cascade. The embedding layout engine consumes the computed value.

## Parse resize in Servo builds

In `properties/longhands.toml`, remove the Gecko-only guard on `resize`. In
`values/computed/box.rs`, Servo builds keep the `inline` and `block` keywords
as computed values, where Gecko resolves them against the writing mode.
Chromium's computed style reports the keywords. The embedding layout engine
decides from the computed value whether a box has a resize grip.

## Parse vector-effect, paint-order, text-decoration-skip-ink and overflow-anchor in Servo builds

In `properties/longhands.toml`, remove the Gecko-only guards on the four
properties. `overflow-anchor` also takes `visible`, as in Chromium. The embedding layout engine draws strokes and text lines by their
computed values.

## Cascade WebKit scrollbar pseudo-elements in Servo builds

`servo/selector_parser.rs` parses the scrollbar, thumb, track, corner and
button as lazy pseudos. Scrollbar selectors can qualify a part by its axis,
button position or interaction state. In `stylist.rs`, the embedding can
supply those states while resolving the part. Only the pseudo-element's
compound uses the supplied state. The originating element and its
ancestors match through the ordinary selector engine, with normal
stylesheet scope, declaration ordering and inheritance.

## Cascade list markers with their elements in Servo builds

In `servo/selector_parser.rs`, `::marker` is an eager pseudo, so that a restyle
of an element finds the rules for its marker as it does those for `::before`. An
element that no such rule matches has no style for one. The properties that the
CSS Lists module allows there are the only ones that apply, without the
preference for that. In `properties/data.py` Chromium's list adds `letter-spacing`,
`line-break`, `overflow-wrap`, `tab-size`, `text-decoration-skip-ink`,
`word-break` and `word-spacing`.

## Resolve viewport units against unconditional root gutters

In `device/servo.rs`, the embedder can set the space reserved by the root
element's scrollbar policy. Viewport unit resolution deducts this space.
Media queries continue to use the device's full CSS viewport.

## Stop the cascade where only reset properties changed in Servo builds

Upstream candidate. In `servo/restyle_damage.rs`, `compute_style_difference`
compares the structs of inherited properties and sets `reset_only` when they
are equal, as Gecko builds do. A new transform on an element then no longer
cascades each of its children again, apart from those that inherit a reset
property.

## Use pregenerated Servo properties in runtime source distributions

When `properties/pregenerated/properties.rs` is present, `build.rs` copies
the Servo generator outputs into Cargo's output directory. The release archive
supplies the Rust properties and their HTML and JSON descriptions so that
compiling an app runtime does not require a Python interpreter. A checkout
generates the same files with the upstream Python script.

## Play script animations through the CSS animation machinery

`servo/script_animation.rs` is new. It holds the Web Animations timing model
and the effects that script plays on an element. In `servo/animation.rs`, an
`Animation` or `Transition` may carry such a timing, which then decides its
progress, and the keyframes of script effects are computed with the same code
as `@keyframes` rules. In `matching.rs`, an element with new script effects
updates its animations, and animations that start with a style change keep
transitions from starting on the properties they hold.

## Cascade `::highlight()` in Servo builds

`servo/selector_parser.rs` parses `::highlight(name)` as a lazy pseudo. Its
names are interned, so `PseudoElement` stays `Copy`. All names share one
index, and the embedding compares the name through
`pseudo_element_matching_fn`.

## Cascade `::selection` when asked in Servo builds

In `servo/selector_parser.rs`, `::selection` is a lazy pseudo, as in Gecko.
Pages often have a rule for it that matches all elements, and only those with
selected text need the style.

## Say whether a `:has()` looks at siblings

In `invalidation/element/invalidation_map.rs`, the map of relative selectors
notes whether any of them starts with `+` or `~`. When none does, a change to
a child list cannot reach the anchors among the siblings, and the embedding
leaves them alone.

## Accept AVIF and SVG in `image-set()` type hints

In `device/servo.rs`, `is_supported_mime_type` reports `image/avif` and
`image/svg+xml` as supported. The embedding's image decoder handles both, so
an `image-set()` item guarded by `type("image/avif")` or
`type("image/svg+xml")` must not be discarded during computed-value
selection.

## Note structural dependencies while invalidating

Upstream candidate. Stylo notes on an element that its style depends on
`:empty`, on its place or on its siblings when it matches the selector for a
style. The ancestor filter and the rule map skip selectors that cannot match
yet. When a class, attribute or state change then brings an element in reach
of such a selector, only the invalidation looks at it, and a selector that
still does not match left no note. With `.d :empty`, a class `d` on the body
and then the removal of an element's only child left the old style.

In `invalidation/element/state_and_attributes.rs`, the invalidation now asks
for selector flags. In `invalidation/element/invalidator.rs`, an invalidation
that comes down to an element also looks at the compounds behind sibling
combinators, such as `.g` in `.d div + .g`, and notes the dependence on
siblings where the element matches one. In
`invalidation/element/element_wrapper.rs`, the old state of an element ignores
the flags.

## Say how far a child list change reaches among the siblings after it

`invalidation/element/sibling_reach.rs` is new. Stylo marks a parent for
`+`, `~` and `:nth-*()` alike, so that an inserted or removed child restyles
all siblings after it. `CascadeData` in `stylist.rs` now also keeps the most
`+` in one selector, and the selectors that count siblings with the part of
each that the parent has to match. The embedding then restyles only as many
siblings as `+` reaches, where nothing counts the children of the parent. A
selector that counts siblings without saying below what is asked for by
`counts_anywhere`. One with `:host`, `::slotted()` or `::part()` is among those only
if it also looks at siblings. In the same way it keeps the selectors that match
what is inside a first, last or only child by that place, as `.list >
:last-child b` does. Any other child at an edge is restyled without what it
contains.

## Keep what the ancestor filter rejects for style sharing

Upstream candidate. Before an element shares the style of another, both are
matched against all selectors that look at more than the element itself. Each
utility for the children of an element, such as `.divide > * + *`, is one that
every element has to be checked for. In `stylist.rs`, the selectors that the
filter does not reject are now kept with the hashes in the filter, so that
elements with the same ancestors do not go through the others again. Each
rebuild of the selectors gets a new number, which the kept ones are looked up
by. `selector_map.rs` can look up the entries for any element apart from the
others, `bloom.rs` tells the hashes in the filter, and in `sharing/mod.rs` the
results are the positions of the selectors that match and not a bit for each.

## Parse a value with `var()` once for the same custom properties

Upstream candidate. A value with `var()` was put together and parsed again for
each element that a rule matches, unless elements shared their whole style. In
`rule_cache.rs`, a traversal now keeps the declarations that such values come
to. In `properties/cascade.rs`, another element takes one if the custom
properties that the value reads are the same for it, it has the same writing
mode, and the value has no `attr()`. A debug build parses the value again and compares.
`custom_properties_map.rs` can tell whether two maps are the same one, or have
the same values for some names.
`SubstitutionCache::parsed` counts the values parsed, for the embedding's tests.

## Skip the damage of a style with new inherited values

In `servo/restyle_damage.rs`, `compute_style_difference` compares the structs of
inherited properties first. When they differ, all children are cascaded, and the
damage is `RELAYOUT` without a comparison of the other structs. The embedding
does not use the kind of damage. It compares the styles itself.

## Match around a `:has()` with the shadow host of its rule

Upstream candidate. In `invalidation/element/relative_selector.rs`, a possible
anchor of a changed `:has()` is matched against the rest of the selector, but
without the host of the shadow tree that the rule is from. Nothing below a
`:host` matched, so `:host .a:has(+ .b)` kept its old style.

## Let the embedding list what a slot takes

In `dom.rs`, `slotted_nodes` returns a `Cow`. The embedding has no slice of
nodes to lend, only their ids. The invalidation reaches the elements in a slot
through it when a rule with `::slotted()` can match them in another way.

## Look past a child of a host that no slot takes

Upstream candidate. Such a child has no style, but the siblings after it can be
in a slot and have one. In `invalidation/element/relative_selector.rs`, it can
be the anchor of a `:has()` in `.a:has(+ .b) ~ .c`. In
`invalidation/element/state_and_attributes.rs`, the embedding can ask for the
invalidation of an element without a style.

## Take the language of an element from what is around it

Upstream candidate. In `invalidation/element/element_wrapper.rs`, `get_lang`
goes up to the ancestors, but looked at the snapshot of the element itself for
each of them. With another class, an element whose parent has the `lang` no
longer had a language before the change. It now also goes from a shadow tree to
its host. In `stylist.rs`, a selector with `:lang()` counts as one that depends
on the `lang` attribute, so that the embedding knows when to restyle for it.

## Go on to the ancestors after siblings without an anchor

Upstream candidate. In `invalidation/element/relative_selector.rs`, the search
for the anchors of `:has(~ .a .b)` goes through the siblings before each
ancestor. It ended at the first one that is no anchor's sibling, and now goes on
with the next ancestor.

## Say what `:nth-child(... of ...)` counts elements by

In `invalidation/element/sibling_reach.rs`, `counts_by_others` tells whether
such a selector counts elements by what is around, beside or in them, or is in
a `:has()`. In `stylist.rs`, what is named after an `of` inside of a `:has()`
is noted too. The embedding restyles the siblings of a changed element that an
`:nth-child()` counts, or the page where it can be for others.

## Answer container queries in Servo builds

Servo builds parse `@container`, the `container` shorthand and the `cq*` units
like Gecko builds do, in `stylesheets/rule_parser.rs`,
`properties/shorthands.toml` and `values/specified/length.rs`. The preference
`layout.css.container-queries.enabled` turns on the rule and the properties.

The embedding tells the sizes in `query_container_size`, and needs to know what
to style again when one changes:

- `DEPENDS_ON_CONTAINER_SIZE_QUERY` in `properties/computed_value_flags.rs` marks
  a style whose rules asked for a size, whatever the answer. In
  `style_resolver.rs`, the style of the element gets the flags for rules of a
  pseudo-element that is not there with this answer. Upstream candidate: with
  style queries such an element was not matched again.
- `ContainerCondition::may_change` in `stylesheets/container_rule.rs` compares
  the answers of a container for two sizes. `CascadeData::container_conditions`
  in `stylist.rs` lists the conditions.
- `TElement::postpones_children` in `dom.rs` has the traversal leave the children
  of a new container for later. They keep their hints.
- `TElement::keyframes_changed` has the keyframes of an element computed again when
  they can use the units of a container with another size.
- `TElement::drops_ended_transitions` keeps an element that is styled once more
  after its transitions ended from starting others.
- `TElement::before_change_styles` gives the styles to start transitions from
  when one update takes several traversals.
- In `matching.rs`, all descendants are matched again when an element gets another
  `container-type` or `container-name`, or a container another writing mode, or
  comes to or from `display: contents`. Gecko leaves a part of that to its layout.
- In `sharing/mod.rs`, a container whose pseudo-elements go by its size does not
  share its styles. One just like it can have another size.

## Cascade the same rules once for all that inherit the same

Upstream candidate. Elements that were not matched against the last 32 at their
depth cascaded their rules again, although others with the same rules that
inherit the same had done so, and links and pseudo-elements always did. In
`sharing/by_rules.rs`, a traversal now keeps every style by what a cascade reads:
the rules, what the parent passes on, the display of the parent and the layout
parent, the flags from matching and the name of the element. The parent style
itself only counts for a style that takes values from it that are not inherited
by themselves, so elements that differ in a place or a size of their own do not
keep what is in them from sharing. It takes the place of `lookup_by_rules` in
`sharing/mod.rs`. Styles that depend on more than that, such as those with
`attr()`, `sibling-index()` or container units, are not kept.

`cascade_on_top` in `properties/cascade.rs` applies a `style` attribute to the
style that the other rules of the element come to, if no other value depends on
its declarations. It does the same with a rule that only declares a few custom
properties, such as one for each item of a list. `VariableReads` lists what the
other rules read of these, which is cascaded again. `own_rules` in
`style_resolver.rs` finds such rules, also below a few that declare something
else. What is in such an element takes its styles from the ones below another
element that only differs in these custom properties (`Variant` in
`by_rules.rs`). `StyleAdjuster::reads` names the properties that lead to
adjustments, and `RuleCacheConditions` tells whether there were any. Where that
does not do, the element still takes the inherited values, and custom properties
that are the same as those of another (`SubstitutionCache::share_map`), from
there. A debug build cascades each style from a shortcut again, without any
cache, and compares.

## Skip the animations of elements that have none

In `matching.rs`, `process_animations` returns at once in Servo builds if the new
styles name no animation or transition and `DocumentAnimationSet` knows none for
the element. It took a write lock on all animation sets for each element.

## Parse `-webkit-text-stroke` and `background-attachment: local` in Servo builds

In `properties/longhands.toml`, `properties/shorthands.toml` and
`properties/shorthands.rs`, remove the Gecko-only guards on
`-webkit-text-stroke` and its two longhands. In
`values/specified/background.rs`, remove the one on `local`. The embedding
layout engine and painter draw both by their computed values.

## Tell which custom states an element had in Servo builds

In `servo/selector_parser.rs`, `ServoElementSnapshot` always answered that an
element had no custom states, so a rule with `:state()` did not follow a
change. The embedder keeps the names in the `-vellium-states` attribute, which
the snapshot has with the other attributes, and the three custom state
functions read it from there.

## Transition from `@starting-style` and discrete values in Servo builds

In `matching.rs`, an element or a `::before` or `::after` that starts to be
rendered takes its style with the `@starting-style` rules as the one before the
change, as Gecko does for elements. `style_resolver.rs` cascades the styles
before and after a change of a pseudo-element from its own element and not from
the parent of that. In `servo/animation.rs`, `display: none` cancels the
transitions of an element only when `display` does not transition itself, those
that end at the same time as that of `display` are completed, and the current
value of a transition that script holds counts when it is reversed. Keyframes
can animate `display`. `ElementAnimationSet::hides_element` says that
animations and not the rules hide an element, which `style_without_animations`
in `style_resolver.rs` finds, so that the embedding keeps them. Keyframes that
say nothing about a property take it from the style without the CSS animations.
`Animation::ended` marks an animation that is over, which stays so when the
style changes. One whose name goes gives the element its other style at once.
`TElement::was_taken_out` in `dom.rs` lets the embedding say that an element
was moved, so that its old style starts no transition.

## Transition registered custom properties in Servo builds

In `servo/animation.rs`, a custom property transitions without
`allow-discrete` when its values can be interpolated. A style does not hold a
registered property with its initial value, so that value is looked up.

## Add `overlay` to Servo builds

In `properties/longhands.toml`, `overlay` takes the place of the internal
`-servo-top-layer`. In `properties/cascade.rs`, only declarations of the user
agent and transitions apply. In `properties/helpers/animated_properties.mako.rs`,
an element that enters or leaves the top layer is in it until the end of the
transition.

## Know the element that an implicit `@scope` is about in Servo builds

In `stylesheets/stylesheet.rs`, `Stylesheet::scope_root` holds the parent of
the element that owns the stylesheet, or the host of its shadow tree, which the
embedding sets. In `stylist.rs` it is used as it is, since Servo builds share
no style data between shadow trees. `invalidation/element/sibling_reach.rs`
looks into the selectors of the rules and of the bounds, so that a scope that
looks at no siblings restyles none.

## Follow changes around the bounds of an `@scope`

Upstream candidates, all found by random edits with `@scope`:

- In `invalidation/element/invalidation_map.rs`, `normal_invalidation_kind` also
  answers for a selector in a bound. A change inside of a `:has()` in one
  panicked.
- In `sharing/mod.rs` and `stylist.rs`, two elements share a style only if the
  roots of each scope are as far from both. It compared whether there were any,
  but an element can be its own root where the end of the scope takes it out of
  the one around it.
- In `invalidation/element/invalidator.rs`, an element that starts or no longer
  starts the end of a scope is styled again itself, and not only what is in it,
  when a sibling before it changed. An element with a rule for a pseudo-element
  that comes into a scope or leaves it is styled again too.
- In `invalidation/element/invalidation_map.rs`, `bounds_scopes` says whether a
  bound has a `:has()`, so that an embedding that looks for changed anchors
  itself restyles all that is in one.

## Parse `@counter-style` in Servo builds

In `stylesheets/rule_parser.rs`, the rule is no longer for Gecko alone.
`CascadeData::counter_styles` in `stylist.rs` gives the embedding the rules of a
shadow tree. The embedding writes the list markers.

## Parse unknown `::-webkit-` pseudo-elements in Servo builds

In `servo/selector_parser.rs`, a selector list with an unknown `::-webkit-`
name keeps its other selectors, as in Gecko and Chromium. `@supports` does not
know the name. `::-webkit-scrollbar-track-piece` is one of the scrollbar parts.

## Clamp lines in Servo builds

In `properties/longhands.toml`, `-webkit-line-clamp` and `-webkit-box-orient`
are longhands of Servo builds, as in Chromium, which has no `line-clamp`. In
`values/specified/box.rs`, `display` takes `-webkit-box` and
`-webkit-inline-box`, and `-webkit-line-clamp` only its old syntax.
`style_adjuster.rs` makes a `-webkit-box` that clamps lines a block container, as
in Gecko builds. The embedding layout engine does the rest.

## Hyphens in Servo builds

In `properties/longhands.toml`, `hyphens` no longer needs a preference, which
`hyphenate-character` and `hyphenate-limit-chars` have too. The embedding turns that,
`layout.css.hyphens.enabled`, on.

## Parse the values of masks that Chromium takes in Servo builds

In `values/specified/background.rs`, the boxes of SVG and `no-clip` are no longer
for Gecko alone, `-webkit-mask-clip` also takes `text`, and that and
`-webkit-mask-origin` take the old names of the boxes. In
`values/specified/svg.rs`, `-webkit-mask-composite` takes the old keywords, such
as `xor` and `source-in`, and only those. `ParserContext::is_for_property` in
`parser.rs` tells the name that a declaration uses. In
`properties/longhands.toml`, `mask-origin` and `mask-composite` are parsed that
way. In `properties/shorthands.rs`, `mask` writes `no-clip` as Gecko builds do.
The embedding turns the preference `layout.css.masking.enabled` on.

## The ends of animations in Servo builds

In `servo/animation.rs`, a transition that is over gives the end value itself.
Interpolated to its end, one to `transform: none` left an identity matrix behind,
which holds absolutely positioned boxes and stacks. An animation that fills gives
the interpolated value of its first or last keyframe, as in Chromium, where such
a matrix stays.

## Resolve anchor functions in Servo builds

In `values/computed/length_percentage.rs`, `CalcLengthPercentage` can replace
the `anchor()` and `anchor-size()` functions in a `calc()` with lengths from the
embedding layout engine, as it does for Gecko. In `values/specified/position.rs`,
`ScopedNameList` tells whether it has a name. `CascadeData::position_try_rules` in
`stylist.rs` gives the embedding the rules of a shadow tree. The layout engine finds the anchors,
and reads all else of anchor positioning from the computed values. A flip of a
`position-area` with one keyword, such as `top`, flips the axis of that keyword.
A flip leaves percentages as they are but for those that are a side in `anchor()`,
as the specification and Chromium have it. `position-visibility` has the keywords of
Chromium 159, `anchor-valid` and `anchor-visible`, and still takes `anchors-visible`.

## Shapes of floats in Servo builds

In `properties/longhands.toml`, `shape-outside` and `shape-margin` are longhands of
Servo builds as well, and have their `-webkit-` names, which
`properties/counted_unknown_properties.py` listed as unknown. In
`values/specified/basic_shape.rs`, `shape-outside` takes `path()` and `shape()`, as in
Chromium. It takes no images in Servo builds, since the embedding layout engine makes no
shape of them.

## Parse the paint, marker and filter properties of SVG in Servo builds

In `properties/longhands.toml`, remove the Gecko-only guards on `stop-color`,
`stop-opacity`, `flood-color`, `flood-opacity`, `lighting-color`,
`color-interpolation-filters`, `marker-start`, `marker-mid`, `marker-end`,
`clip-rule`, `text-anchor` and `transform-box`, and in
`properties/shorthands.toml` and `properties/shorthands.rs` that on `marker`.
In `values/computed/effects.rs`, `values/specified/effects.rs` and
`values/animated/effects.rs`, `filter` takes `url()`. The embedding layout engine
writes drawings from the computed values.

## Keep a `url()` of only a fragment apart in Servo builds

In `url/servo.rs`, such a URL computes to `ComputedUrl::Local` with the text that
was written, whatever style sheet it is in, and `is_fragment` tells it from the
others. css-values-4 has these name an element of the document, not of the
style sheet, and Chromium gives them back as written.

## Match an element as if a tree started above it in Servo builds

In `bloom.rs`, `StyleBloom::rebuild_in` fills the filter of ancestors only up to a
given element. The embedding styles the copies that an SVG `use` element shows
with it, whose selectors do not see what is around the copied element.

## Match only what a flipped media query reaches

Upstream candidate. When the size of the viewport gave a media query another
answer, every element was matched again. `Stylist::media_features_changed` in
`stylist.rs` rebuilds the rules as before, but collects invalidations for the
style rules in the `@media` rules and sheets that flipped, as for sheets that come
or go. Other rules in one, such as `@layer` or `@font-face`, and `@import` still
have the whole document matched again.

## Fields as large as their text in Servo builds

In `properties/longhands.toml` and `properties/shorthands.toml`, `field-sizing` and the
`contain-intrinsic-*` properties are properties of Servo builds as well. The embedding
layout engine reads them.

## Leave out the pseudo-elements of an element with `display: none`

Upstream candidate. In `style_resolver.rs`, an element with `display: none` gets
no styles for `::before` and the others that are cascaded with it, unless
`PseudoElementResolution::Force` asks for them. When only its own rules are
cascaded again and it shows, `traversal.rs` matches them. So does `matching.rs`
when a transition of `display` shows it.

## Limit the size of fonts in Servo builds

In `values/computed/font.rs` and `values/specified/font.rs`, a font size computes to
at most 10,000 px, as in Chromium. The sizes in `em` of the element and
its children follow from that.

## Keep the thinnest lines

Upstream candidate. In `values/specified/border.rs`, a border or outline thinner than
an app unit is a device pixel wide, as any other below a pixel, and not gone.

## Scroll and view timelines in Servo builds

In `properties/longhands.toml`, `properties/shorthands.toml` and
`properties/shorthands.rs`, `scroll-timeline`, `view-timeline`, `animation-range`,
`timeline-scope` and their longhands are properties of Servo builds as well, behind
the same preference as in Gecko. `timeline-scope` takes names only, as Chromium
does (`ScopedName::parse_names` in `values/specified/position.rs`), and
`TimelineIdent::name` in `values/specified/animation.rs` gives a name to compare.
`animations_equals` in `properties/properties.mako.rs` compares timelines and ranges too.

In `servo/animation.rs`, `Animation::by_timeline` marks an animation with a timeline
that is not the clock, or was not before. It starts without an effect and keeps its
place until the embedding says how far it is, with the timing in
`servo/script_animation.rs`. `is_changed` tells the embedding that the style says
something else about it. Keyframes that a rule puts in ranges stay in
`RangedKeyframes`, which `set_range_offsets` arranges with the others once the
embedding knows where they are. The sampling of steps knows which side of an
animation it is on, for which `BeforeFlag` in `values/generics/easing.rs` is `Copy`.

## Let keyframes build on what is under them in Servo builds

In `servo/animation.rs`, a keyframe that says nothing of a property or adds to it
held the value that the style had when the animation started. `KeyframeValue::over`
now keeps how it comes about, and the animations of an element are applied one over
the other in the order of their names. `matching.rs` computes the keyframes again
when the rules, the custom properties or the font size of the element change, or a
value that it inherits (`ElementAnimationSet::inherited_from`). An animation that
is added beside another one, or changed beside it, no longer waits for that to end.

An element with `display: none` loses its animations at once and not a traversal
later. When an animation starts or goes, `StyleResolverForElement::cascade_pseudos_again`
has `::before` and the others inherit from the style that the element has then.

## Follow `@keyframes` rules in Servo builds

`Stylist::keyframes_rules` in `stylist.rs` and `KeyframesAnimation::is_same_rule` in
`stylesheets/keyframes_rule.rs` let the embedding find the animations whose rule
changed. `TElement::note_missing_keyframes` in `dom.rs` names the elements with an
animation that no rule gives keyframes, which stops if it ran.

## Keep what values depend on through animations

Upstream candidate. A style with the value of an animation or a transition did not say any
more that the rules below it use font or viewport units, container units, queries or
`sibling-index()`. Once the animation was over, the element did not follow the window, its
font or its container. `matching.rs` and `traversal.rs` carry those flags over
(`keep_value_dependencies`). An element whose rules still have the value of a transition
that has ended is matched again, and not only cascaded (`have_animation_rules` in
`data.rs`, `has_animation_rules` in `rule_tree/mod.rs`). The flag `HAS_ANIMATION_RULES`
keeps the answer, as it takes time to look at the rules of every element.

## Follow container queries that have units in them

Upstream candidate. In `style_resolver.rs`, a container query on a pseudo-element that is
not there passes on to its element that it uses viewport or font units, as it does that it
is a query. The pseudo-element comes once the query is true.
