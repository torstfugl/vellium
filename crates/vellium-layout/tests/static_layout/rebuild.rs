// SPDX-License-Identifier: MIT
//! Random edits give a document the styles, boxes, picture, hit regions,
//! query results and accessibility tree of a document built from nothing in
//! the state they end in.
//!
//! One thing depends on more than that state, as it does in Chromium: a
//! scrollbar stays while the content overflows beside it. So the new document
//! starts with the scrollbars that the edited one had, except in elements that
//! moved or have a new `display`, and `overflows` checks each on its own.
//!
//! `VELLIUM_LAYOUT_SEEDS=100..200` runs other seeds than the usual few. A
//! failure is reduced to a few edits before it is reported.
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt::Write,
    panic::{AssertUnwindSafe, catch_unwind},
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use vellium_assets::Pack;
use vellium_layout::StaticDocument;
use vellium_paint::{ClipShape, Frame, ItemId, ProjectionCache, PropertyRefs, SelectionPaint};
use vellium_types::{
    DocumentId, NodeId, Point, Rect, Size,
    a11y::accesskit::TreeId,
    engine::{
        ColorScheme, DocumentEngine, FrameInput, ProgressOf, ProgressRequest, Pseudo, Query,
        QueryValue, ScrollbarTheme, SelectMode,
    },
    fragment::{Fragment, FragmentKind, FragmentTree},
    journal::{ElementState, FOCUS_BLUR, FOCUS_PREVENT_SCROLL, Opcode},
    render::{PaintError, ResourceSeq},
};

use super::{
    Fixture,
    accessibility::{self, Client},
    editor::{Edits, sentence},
    incremental::{Random, dump_resolved},
    query_tests::input,
    stack_tests::within,
};

const DOCUMENT: u32 = 1;
/// The first name of a node that a test creates. Those of the pack are ids.
const FIRST: u32 = 100;

/// An edit. Nodes have names that both documents map to ids of their own, and
/// an edit that no longer applies does nothing, so any of them can be left out.
#[derive(Clone, Debug, PartialEq)]
enum Op {
    Element(u32, &'static str),
    Text(u32, String),
    /// Puts or moves a node into a parent, before a child or at the end.
    Insert(u32, u32, u32),
    Remove(u32),
    /// Frees a detached node and all in it, so that its ids are used again.
    Release(u32),
    SetText(u32, String),
    Attribute(u32, &'static str, Option<String>),
    Style(u32, &'static str, &'static str),
    State(u32, bool, ElementState),
    Value(u32, String),
    Listeners(u32, u32),
    /// Names what opened a popover, or nothing.
    Invoker(u32, u32),
    Shadow(u32, u32),
    /// Inserts a rule: a sheet, an index, what it is in, a selector and
    /// declarations.
    Rule(usize, usize, &'static str, String, Vec<Declaration>),
    DropRule(usize, usize),
    Adopt(u32, Vec<usize>),
    Scroll(u32, f32, f32),
    Focus(u32, bool),
    Resize(f32, f32),
    /// Changes between the dark theme and the light one.
    Dark(bool),
    /// Has scrollbars take up no room from here on.
    OverlayScrollbars,
    /// Has other threads shape and break the text, as in a long page.
    TextThreads,
    /// Reads that make the engine update part of what is pending.
    ReadStyle(u32),
    ReadBox(u32),
    Select(String),
    /// Draws, and updates the painter and the accessibility client or not.
    Frame(bool, bool),
}

type Declaration = (&'static str, &'static str);

const SHEETS: usize = 3;

/// The accessibility actions of a box that has a way to scroll.
const SCROLLS: [&str; 5] = [
    "ScrollDown",
    "ScrollLeft",
    "ScrollRight",
    "ScrollUp",
    "SetScrollOffset",
];

const TAGS: [&str; 36] = [
    "div", "div", "div", "div", "div", "p", "p", "span", "span", "span", "b", "ul", "ol", "li",
    "li", "li", "table", "tbody", "tr", "td", "td", "caption", "caption", "button", "input",
    "textarea", "br", "h2", "style", "slot", "slot", "a", "fieldset", "fieldset", "legend",
    "legend",
];

const CLASSES: [&str; 8] = ["a", "b", "c", "d", "e", "f", "g", "h"];

const DECLARATIONS: [Declaration; 164] = [
    ("border-collapse", "collapse"),
    ("border-collapse", "separate"),
    ("border", "3px double #0a0"),
    ("will-change", "opacity"),
    ("outline", "1px solid red"),
    ("display", "block"),
    ("display", "inline"),
    ("display", "inline-block"),
    ("display", "flex"),
    ("display", "inline-flex"),
    ("display", "grid"),
    ("display", "table"),
    ("display", "table-row"),
    ("display", "table-cell"),
    ("display", "table-caption"),
    ("caption-side", "bottom"),
    ("display", "list-item"),
    ("display", "flow-root"),
    ("display", "none"),
    ("display", "none"),
    ("display", "contents"),
    ("display", "contents"),
    ("float", "left"),
    ("float", "right"),
    ("float", "none"),
    ("clear", "both"),
    ("position", "static"),
    ("position", "relative"),
    ("position", "sticky"),
    ("position", "sticky"),
    ("position", "absolute"),
    ("position", "absolute"),
    ("position", "fixed"),
    ("top", "0"),
    ("top", "7px"),
    ("top", "10%"),
    ("bottom", "3px"),
    ("left", "5px"),
    ("left", "-40px"),
    ("left", "20%"),
    ("right", "4px"),
    ("width", "90px"),
    ("width", "50%"),
    ("width", "min-content"),
    ("width", "calc(100% - 13px)"),
    ("height", "30px"),
    ("height", "60px"),
    ("height", "50%"),
    ("height", "20vh"),
    ("min-height", "25px"),
    ("max-height", "50px"),
    ("max-width", "70px"),
    ("max-width", "fit-content"),
    ("max-width", "min-content"),
    ("min-width", "fit-content"),
    ("min-width", "max-content"),
    ("box-sizing", "border-box"),
    ("margin", "8px"),
    ("margin", "0 auto"),
    ("margin-top", "-6px"),
    ("margin-bottom", "12px"),
    ("margin", "0 9px -14px"),
    ("margin-left", "10%"),
    ("padding", "5px"),
    ("padding-left", "9px"),
    ("padding", "0 6px"),
    ("padding-top", "5%"),
    ("border", "1px solid red"),
    ("border-left", "3px dashed currentcolor"),
    ("border-radius", "6px"),
    ("border-collapse", "collapse"),
    ("overflow", "auto"),
    ("overflow", "auto"),
    ("overflow", "scroll"),
    ("overflow", "hidden"),
    ("overflow", "clip"),
    ("overflow-y", "auto"),
    ("transform", "translate(7px, 3px)"),
    ("transform", "rotate(9deg)"),
    ("transform", "scale(0.5)"),
    ("transform", "translate(70px, 160px)"),
    ("scale", "2"),
    ("transform", "rotateY(50deg)"),
    ("transform", "rotateX(-40deg) translateZ(150px)"),
    ("transform", "none"),
    ("transform-style", "preserve-3d"),
    ("transform-style", "preserve-3d"),
    ("perspective", "300px"),
    ("opacity", "0"),
    ("opacity", "0.5"),
    ("opacity", "1"),
    ("filter", "blur(2px)"),
    ("isolation", "isolate"),
    ("z-index", "1"),
    ("z-index", "-1"),
    ("z-index", "0"),
    ("order", "-1"),
    ("order", "2"),
    ("flex", "1"),
    ("flex", "none"),
    ("flex-direction", "column"),
    ("flex-direction", "row-reverse"),
    ("flex-direction", "column-reverse"),
    ("flex-wrap", "wrap"),
    ("gap", "4px"),
    ("grid-template-columns", "40px 1fr"),
    ("grid-template-columns", "repeat(3, auto)"),
    ("grid-template-columns", "90px 700px"),
    ("grid-column", "span 2"),
    ("align-items", "center"),
    ("align-self", "flex-end"),
    ("justify-content", "space-between"),
    ("color", "green"),
    ("color", "var(--x, blue)"),
    ("--x", "purple"),
    ("--x", "orange"),
    ("background-color", "#fed"),
    ("background-color", "var(--x)"),
    ("outline", "2px solid blue"),
    ("box-shadow", "1px 2px 3px black"),
    ("font-size", "11px"),
    ("font-size", "1100px"),
    ("font-size", "1.4em"),
    ("font-weight", "bold"),
    ("font-family", "monospace"),
    ("line-height", "2"),
    ("letter-spacing", "2px"),
    ("font-variant-caps", "small-caps"),
    ("font-variant-caps", "all-petite-caps"),
    ("font-synthesis-small-caps", "none"),
    ("text-align", "center"),
    ("text-align", "right"),
    ("text-indent", "12px"),
    ("text-decoration", "underline"),
    ("text-transform", "uppercase"),
    ("vertical-align", "middle"),
    ("vertical-align", "top"),
    ("white-space", "nowrap"),
    ("white-space", "pre-wrap"),
    ("direction", "rtl"),
    ("visibility", "hidden"),
    ("visibility", "visible"),
    ("pointer-events", "none"),
    ("cursor", "pointer"),
    ("list-style-type", "decimal"),
    ("list-style-position", "inside"),
    ("list-style-type", "none"),
    ("contain", "strict"),
    ("aspect-ratio", "2"),
    ("background", "linear-gradient(90deg, #f00, #00f) text"),
    ("background-clip", "text"),
    ("background", "linear-gradient(90deg, #f00, #00f) fixed"),
    (
        "background",
        "repeating-linear-gradient(20deg, #0a08 0 9px, #a0f8 0 20px) local",
    ),
    ("background-blend-mode", "multiply"),
    ("border-image", "linear-gradient(#f00, #00f) 1"),
    ("border-image", "none"),
    ("-webkit-text-stroke", "1px #f00"),
    ("-webkit-text-fill-color", "transparent"),
    ("clip-path", "path(\"M5 5h90l-20 60z\")"),
    ("clip-path", "none"),
    ("clip", "rect(4px, 70px, 30px, 6px)"),
    ("background-image", "linear-gradient(red, blue)"),
    ("box-decoration-break", "clone"),
    ("content", "'gen '"),
];

/// What the mixed pages use far more than the others: gutters, boxes out of
/// flow, transforms, tables and what they are placed by.
const MIXED: [Declaration; 54] = [
    ("scrollbar-gutter", "stable"),
    ("scrollbar-gutter", "stable"),
    ("scrollbar-gutter", "stable both-edges"),
    ("scrollbar-gutter", "auto"),
    ("scrollbar-width", "thin"),
    ("scrollbar-width", "none"),
    ("overflow", "auto"),
    ("overflow", "auto"),
    ("overflow", "auto"),
    ("overflow", "scroll"),
    ("overflow", "hidden auto"),
    ("overflow-x", "auto"),
    ("overflow-y", "scroll"),
    ("overflow", "visible"),
    ("position", "absolute"),
    ("position", "absolute"),
    ("position", "absolute"),
    ("position", "relative"),
    ("position", "fixed"),
    ("position", "static"),
    ("inset", "0"),
    ("inset", "auto"),
    ("right", "0"),
    ("bottom", "0"),
    ("top", "50%"),
    ("left", "60px"),
    ("width", "100%"),
    ("width", "120px"),
    ("width", "40px"),
    ("height", "100%"),
    ("height", "45px"),
    ("height", "110px"),
    ("transform", "translate(30px, -12px)"),
    ("transform", "translate(50%, 50%)"),
    ("transform", "scale(1.5)"),
    ("transform", "rotate(90deg)"),
    ("transform", "none"),
    ("translate", "15px 40px"),
    ("transform-origin", "0 0"),
    // Not `transform`, below which text keeps the scale it was first drawn at.
    ("will-change", "opacity"),
    ("display", "table"),
    ("display", "table-cell"),
    ("display", "table-row"),
    ("display", "table-caption"),
    ("caption-side", "bottom"),
    ("display", "inline-table"),
    ("display", "flex"),
    ("display", "grid"),
    ("display", "inline-block"),
    ("display", "block"),
    ("vertical-align", "bottom"),
    ("flex-direction", "row-reverse"),
    ("direction", "rtl"),
    ("direction", "ltr"),
];

/// Containers, and what decides their size or takes it.
const CONTAINERS: [Declaration; 42] = [
    ("container-type", "inline-size"),
    ("container-type", "inline-size"),
    ("container-type", "inline-size"),
    ("container-type", "size"),
    ("container-type", "size"),
    ("container-type", "normal"),
    ("container-name", "one"),
    ("container-name", "one two"),
    ("container-name", "none"),
    ("container", "two / inline-size"),
    ("width", "90px"),
    ("width", "160px"),
    ("width", "240px"),
    ("width", "50%"),
    ("width", "50cqw"),
    ("width", "calc(100cqi - 9px)"),
    ("height", "30cqh"),
    ("height", "120px"),
    ("height", "40px"),
    ("max-width", "80cqmin"),
    ("padding", "3cqmax"),
    ("font-size", "4cqw"),
    ("font-size", "18px"),
    ("letter-spacing", "0.5cqi"),
    ("margin-left", "10cqb"),
    ("display", "flex"),
    ("display", "grid"),
    ("display", "inline-block"),
    ("display", "inline"),
    ("display", "none"),
    ("display", "block"),
    ("display", "contents"),
    ("display", "table-cell"),
    ("grid-template-columns", "90px 1fr"),
    ("flex", "1"),
    ("overflow", "auto"),
    ("position", "absolute"),
    ("position", "static"),
    ("float", "left"),
    ("clear", "both"),
    ("color", "green"),
    ("--x", "purple"),
];

/// What a rule can ask containers.
const QUERIES: [&str; 14] = [
    "@container (width >= 100px)",
    "@container (width < 200px)",
    "@container (width > 300px)",
    "@container (height > 50px)",
    "@container (width > 150px) and (height > 20px)",
    "@container one (width > 120px)",
    "@container two (inline-size < 250px)",
    "@container not (width > 180px)",
    "@container (aspect-ratio > 2) or (orientation: portrait)",
    "@container (width > 10em)",
    "@container (width > 50cqw)",
    "@container (width > 30vw)",
    "@container one",
    "@container style(--x: purple)",
];

/// What puts a box beside its default anchor.
const BESIDE: [Declaration; 10] = [
    ("position-area", "top"),
    ("position-area", "right"),
    ("position-area", "bottom span-right"),
    ("position-area", "left center"),
    ("position-area", "span-all bottom"),
    ("inset", "anchor(bottom) auto auto anchor(left)"),
    ("inset", "auto anchor(left) anchor(top) auto"),
    ("inset", "anchor(top) auto anchor(bottom) anchor(right)"),
    ("width", "anchor-size(width)"),
    ("place-self", "anchor-center"),
];

/// Anchors, and boxes beside them.
const ANCHORS: [Declaration; 73] = [
    ("anchor-name", "--a"),
    ("anchor-name", "--a"),
    ("anchor-name", "--a"),
    ("anchor-name", "--b"),
    ("anchor-name", "--b"),
    ("anchor-name", "--a, --b"),
    ("anchor-name", "none"),
    ("anchor-scope", "--a"),
    ("anchor-scope", "all"),
    ("anchor-scope", "none"),
    ("position", "absolute"),
    ("position", "absolute"),
    ("position", "absolute"),
    ("position", "absolute"),
    ("position", "fixed"),
    ("position", "relative"),
    ("position", "relative"),
    ("position", "sticky"),
    ("position", "static"),
    ("position-anchor", "--a"),
    ("position-anchor", "--a"),
    ("position-anchor", "--a"),
    ("position-anchor", "--b"),
    ("position-anchor", "--b"),
    ("position-anchor", "auto"),
    ("position-area", "top"),
    ("position-area", "right"),
    ("position-area", "bottom span-right"),
    ("position-area", "left center"),
    ("position-area", "span-all"),
    ("position-area", "none"),
    ("top", "anchor(bottom)"),
    ("top", "anchor(--b top, 5px)"),
    ("left", "anchor(right)"),
    ("left", "anchor(--a 30%)"),
    ("right", "anchor(left)"),
    ("bottom", "anchor(top)"),
    ("bottom", "calc(anchor(--a top) + 4px)"),
    ("top", "auto"),
    ("left", "auto"),
    ("top", "3px"),
    ("width", "anchor-size(width)"),
    ("height", "anchor-size(--b height, 20px)"),
    ("max-width", "anchor-size(height)"),
    ("width", "80px"),
    ("height", "40px"),
    ("width", "auto"),
    ("margin-top", "anchor-size(--a height)"),
    ("justify-self", "anchor-center"),
    ("align-self", "anchor-center"),
    ("align-self", "stretch"),
    ("align-self", "normal"),
    ("position-try-fallbacks", "flip-block"),
    ("position-try-fallbacks", "flip-inline, flip-block"),
    ("position-try-fallbacks", "bottom, right"),
    ("position-try-fallbacks", "--x"),
    ("position-try-fallbacks", "none"),
    ("position-try-order", "most-height"),
    ("position-try-order", "normal"),
    ("position-visibility", "always"),
    ("position-visibility", "no-overflow"),
    ("position-visibility", "anchor-valid no-overflow"),
    ("overflow", "auto"),
    ("overflow", "hidden"),
    ("overflow", "visible"),
    ("transform", "translate(9px, 5px)"),
    ("transform", "none"),
    ("visibility", "hidden"),
    ("visibility", "visible"),
    ("display", "grid"),
    ("display", "inline"),
    ("display", "none"),
    ("display", "block"),
];

/// Floats, and what decides where they go and what is beside them.
const FLOATS: [Declaration; 56] = [
    ("float", "left"),
    ("float", "left"),
    ("float", "left"),
    ("float", "right"),
    ("float", "right"),
    ("float", "inline-start"),
    ("float", "inline-end"),
    ("float", "none"),
    ("clear", "left"),
    ("clear", "right"),
    ("clear", "both"),
    ("clear", "none"),
    ("clear", "inline-start"),
    ("display", "flow-root"),
    ("display", "inline-block"),
    ("display", "block"),
    ("display", "inline"),
    ("display", "flex"),
    ("display", "grid"),
    ("overflow", "hidden"),
    ("overflow", "visible"),
    ("position", "relative"),
    ("position", "static"),
    ("width", "40px"),
    ("width", "120px"),
    ("width", "50%"),
    ("width", "auto"),
    ("width", "33.3%"),
    ("height", "15px"),
    ("height", "64px"),
    ("height", "300px"),
    ("height", "auto"),
    ("margin", "0"),
    ("margin", "7px 11px"),
    ("margin", "0 auto"),
    ("margin-top", "-9px"),
    ("margin-top", "26px"),
    ("margin-bottom", "17px"),
    ("margin-left", "-30px"),
    ("margin-right", "-8px"),
    ("padding", "4px"),
    ("direction", "rtl"),
    ("white-space", "nowrap"),
    ("text-align", "right"),
    ("text-indent", "20px"),
    ("shape-outside", "circle()"),
    ("shape-outside", "ellipse(30% 40px at 10px 20px)"),
    ("shape-outside", "inset(10% 20px round 12px)"),
    ("shape-outside", "polygon(0 0, 100% 30px, 20px 100%)"),
    ("shape-outside", "path('M0 0L40 20L10 60Z')"),
    ("shape-outside", "border-box"),
    ("shape-outside", "none"),
    ("shape-margin", "9px"),
    ("shape-margin", "5%"),
    ("shape-margin", "0"),
    ("border-radius", "30px"),
];

/// Sizes that come from content or from the box around, and what they go by.
const LIMITS: [Declaration; 64] = [
    ("min-height", "min-content"),
    ("min-height", "max-content"),
    ("min-height", "fit-content"),
    ("min-height", "fit-content"),
    ("min-height", "stretch"),
    ("min-height", "0"),
    ("max-height", "min-content"),
    ("max-height", "max-content"),
    ("max-height", "fit-content"),
    ("max-height", "fit-content"),
    ("max-height", "stretch"),
    ("max-height", "none"),
    ("max-height", "40px"),
    ("min-width", "stretch"),
    ("max-width", "stretch"),
    ("max-width", "min-content"),
    ("height", "10px"),
    ("height", "70px"),
    ("height", "70px"),
    ("height", "150px"),
    ("height", "50%"),
    ("height", "100%"),
    ("height", "auto"),
    ("height", "stretch"),
    ("width", "30px"),
    ("width", "120px"),
    ("display", "flex"),
    ("display", "flex"),
    ("display", "inline-flex"),
    ("display", "grid"),
    ("display", "inline-block"),
    ("display", "block"),
    ("flex-direction", "column"),
    ("flex-direction", "column"),
    ("flex-direction", "row"),
    ("flex-wrap", "wrap"),
    ("flex", "1"),
    ("align-items", "center"),
    ("align-items", "stretch"),
    ("align-self", "flex-end"),
    ("align-content", "start"),
    ("align-content", "space-between"),
    ("grid-template-rows", "1fr 20px"),
    ("grid-template-rows", "50% auto"),
    ("position", "absolute"),
    ("position", "static"),
    ("inset", "0"),
    ("inset", "auto"),
    ("margin", "4px"),
    ("padding", "3px 5%"),
    ("box-sizing", "border-box"),
    ("overflow", "auto"),
    ("overflow", "hidden"),
    ("float", "left"),
    ("aspect-ratio", "2"),
    ("aspect-ratio", "auto"),
    ("width", "stretch"),
    ("width", "-webkit-fill-available"),
    ("field-sizing", "content"),
    ("field-sizing", "content"),
    ("field-sizing", "fixed"),
    ("contain", "size"),
    ("contain-intrinsic-size", "40px 20px"),
    ("contain-intrinsic-size", "none"),
];

/// What rules for `::first-letter` have.
/// What makes the markers of lists.
const LISTS: [Declaration; 34] = [
    ("display", "list-item"),
    ("display", "list-item"),
    ("display", "block"),
    ("display", "flex"),
    ("list-style-type", "disc"),
    ("list-style-type", "circle"),
    ("list-style-type", "square"),
    ("list-style-type", "disclosure-open"),
    ("list-style-type", "disclosure-closed"),
    ("list-style-type", "decimal"),
    ("list-style-type", "upper-roman"),
    ("list-style-type", "'- '"),
    ("list-style-type", "none"),
    ("list-style-image", "linear-gradient(red, blue)"),
    ("list-style-image", "none"),
    ("list-style-position", "inside"),
    ("list-style-position", "outside"),
    ("font-size", "9px"),
    ("font-size", "31px"),
    ("line-height", "1"),
    ("line-height", "37px"),
    ("letter-spacing", "3px"),
    ("text-transform", "uppercase"),
    ("text-indent", "14px"),
    ("direction", "rtl"),
    ("color", "red"),
    ("height", "13px"),
    ("max-height", "26px"),
    ("overflow", "auto"),
    ("overflow", "visible"),
    ("float", "left"),
    ("float", "none"),
    ("margin", "0"),
    ("padding", "3px"),
];

/// What a rule for the markers has besides those.
const MARKER_CONTENTS: [&str; 6] = [
    "'xy '",
    "''",
    "none",
    "normal",
    "counter(list-item) ') '",
    "counter(list-item, upper-roman)",
];

const LIST_TAGS: [&str; 10] = ["li", "li", "li", "li", "ul", "ol", "ol", "div", "p", "span"];

const LETTERS: [Declaration; 26] = [
    ("initial-letter", "2"),
    ("initial-letter", "3"),
    ("initial-letter", "3 2"),
    ("initial-letter", "1.5"),
    ("initial-letter", "2 4"),
    ("initial-letter", "normal"),
    ("float", "left"),
    ("float", "right"),
    ("float", "none"),
    ("font-size", "30px"),
    ("font-size", "2em"),
    ("font-weight", "bold"),
    ("line-height", "1"),
    ("color", "red"),
    ("background-color", "#fed"),
    ("text-transform", "uppercase"),
    ("margin", "3px"),
    ("margin-right", "6px"),
    ("padding", "2px 4px"),
    ("border", "1px solid red"),
    ("vertical-align", "top"),
    ("letter-spacing", "3px"),
    ("direction", "rtl"),
    ("text-indent", "9px"),
    ("width", "90px"),
    ("display", "block"),
];

/// What a table takes from its cells, rows and row groups, and what those hold.
const TABLES: [Declaration; 65] = [
    ("visibility", "collapse"),
    ("visibility", "collapse"),
    ("visibility", "visible"),
    ("border-collapse", "collapse"),
    ("border-collapse", "separate"),
    ("border-spacing", "0"),
    ("border-spacing", "3px 7px"),
    ("border", "1px solid red"),
    ("border", "5px solid blue"),
    ("border-bottom", "3px double"),
    ("border", "none"),
    ("table-layout", "fixed"),
    ("table-layout", "auto"),
    ("width", "100%"),
    ("width", "40%"),
    ("width", "90px"),
    ("width", "auto"),
    ("min-width", "70px"),
    ("max-width", "50px"),
    ("height", "44px"),
    ("height", "90px"),
    ("height", "50%"),
    ("height", "auto"),
    ("vertical-align", "top"),
    ("vertical-align", "middle"),
    ("vertical-align", "bottom"),
    ("vertical-align", "baseline"),
    ("vertical-align", "baseline"),
    ("padding", "6px"),
    ("padding", "0"),
    ("padding", "3% 5px"),
    ("background-color", "#fed"),
    ("background-color", "#def"),
    ("background-color", "transparent"),
    ("background", "linear-gradient(red, blue)"),
    ("outline", "2px solid blue"),
    ("box-shadow", "1px 2px 30px black"),
    ("border-radius", "6px"),
    ("visibility", "hidden"),
    ("visibility", "visible"),
    ("opacity", "0.5"),
    ("opacity", "1"),
    ("transform", "translate(7px, 60px)"),
    ("transform", "none"),
    ("position", "relative"),
    ("position", "relative"),
    ("position", "static"),
    ("position", "sticky"),
    ("position", "absolute"),
    ("top", "0"),
    ("top", "9px"),
    ("top", "auto"),
    ("overflow", "auto"),
    ("overflow", "hidden"),
    ("overflow", "visible"),
    ("font-size", "11px"),
    ("font-size", "24px"),
    ("line-height", "2"),
    ("white-space", "nowrap"),
    ("direction", "rtl"),
    ("text-align", "right"),
    ("display", "none"),
    ("display", "table-cell"),
    ("display", "block"),
    ("display", "revert"),
];

/// Grids in each other, with the tracks of the outer ones.
const GRIDS: [Declaration; 69] = [
    ("display", "grid"),
    ("display", "grid"),
    ("display", "grid"),
    ("display", "grid"),
    ("display", "grid"),
    ("display", "grid"),
    ("display", "grid"),
    ("display", "inline-grid"),
    ("display", "contents"),
    ("display", "block"),
    ("display", "flex"),
    ("grid-template-columns", "subgrid"),
    ("grid-template-columns", "subgrid"),
    ("grid-template-columns", "subgrid"),
    ("grid-template-columns", "subgrid"),
    ("grid-template-columns", "subgrid"),
    ("grid-template-rows", "subgrid"),
    ("grid-template-rows", "subgrid"),
    ("grid-template-rows", "subgrid"),
    ("grid-template-rows", "subgrid"),
    ("grid-template-rows", "subgrid"),
    ("grid-template-columns", "subgrid [a] [b]"),
    ("grid-template-rows", "subgrid repeat(auto-fill, [a])"),
    ("grid-template-columns", "auto auto auto"),
    ("grid-template-columns", "1fr 2fr 60px"),
    (
        "grid-template-columns",
        "[a] minmax(20px, 1fr) [b] auto [c]",
    ),
    ("grid-template-columns", "none"),
    ("grid-template-rows", "auto 1fr"),
    ("grid-template-rows", "20px 30%"),
    ("grid-template-rows", "none"),
    ("grid-column", "span 2"),
    ("grid-column", "span 3"),
    ("grid-column", "1 / -1"),
    ("grid-column", "2"),
    ("grid-column", "a"),
    ("grid-column", "auto"),
    ("grid-row", "span 2"),
    ("grid-row", "span 3"),
    ("grid-row", "1 / -1"),
    ("grid-row", "auto"),
    ("grid-auto-flow", "column"),
    ("grid-auto-flow", "dense"),
    ("gap", "7px"),
    ("gap", "normal"),
    ("gap", "5%"),
    ("column-gap", "16px"),
    ("align-items", "baseline"),
    ("align-items", "baseline"),
    ("align-self", "baseline"),
    ("align-self", "center"),
    ("justify-self", "end"),
    ("justify-content", "space-between"),
    ("align-content", "center"),
    ("contain", "layout"),
    ("container-type", "inline-size"),
    ("position", "relative"),
    ("position", "absolute"),
    ("position", "static"),
    ("overflow", "auto"),
    ("overflow", "hidden"),
    ("padding", "6px 4%"),
    ("margin", "3px 9px"),
    ("border", "2px solid"),
    ("direction", "rtl"),
    ("width", "50%"),
    ("width", "120px"),
    ("height", "90px"),
    ("height", "50%"),
    ("font-size", "22px"),
];
/// How lines break and where they go.
const TEXTS: [Declaration; 58] = [
    ("text-wrap", "balance"),
    ("text-wrap", "pretty"),
    ("display", "-webkit-box"),
    ("display", "-webkit-box"),
    ("-webkit-box-orient", "vertical"),
    ("-webkit-box-orient", "vertical"),
    ("-webkit-line-clamp", "2"),
    ("-webkit-line-clamp", "3"),
    ("white-space", "normal"),
    ("white-space", "pre"),
    ("white-space", "pre-wrap"),
    ("white-space", "pre-wrap"),
    ("white-space", "pre-line"),
    ("white-space", "break-spaces"),
    ("white-space", "nowrap"),
    ("tab-size", "3"),
    ("tab-size", "4"),
    ("tab-size", "25px"),
    ("tab-size", "0"),
    ("text-indent", "14px hanging"),
    ("text-indent", "14px each-line"),
    ("text-indent", "-9px"),
    ("text-align", "justify"),
    ("text-align", "center"),
    ("text-align-last", "justify"),
    ("text-align-last", "end"),
    ("letter-spacing", "2px"),
    ("font-variant-caps", "small-caps"),
    ("font-variant-caps", "all-petite-caps"),
    ("font-synthesis-small-caps", "none"),
    ("word-spacing", "5px"),
    ("overflow-wrap", "anywhere"),
    ("word-break", "break-all"),
    ("hyphens", "none"),
    ("hyphens", "manual"),
    ("hyphens", "auto"),
    ("hyphens", "auto"),
    ("hyphens", "auto"),
    ("hyphens", "auto"),
    ("hyphenate-character", "'=='"),
    ("hyphenate-limit-chars", "8 3 4"),
    ("width", "min-content"),
    ("line-break", "loose"),
    ("text-justify", "inter-character"),
    ("text-justify", "none"),
    ("text-transform", "capitalize"),
    ("overflow", "hidden"),
    ("text-overflow", "ellipsis"),
    ("direction", "rtl"),
    ("width", "90px"),
    ("width", "160px"),
    ("width", "auto"),
    ("display", "block"),
    ("display", "inline-block"),
    ("padding", "0 6px"),
    ("font-size", "11px"),
    ("position", "relative"),
    ("--x", "purple"),
];

/// Inline boxes in each other and what is on their lines, tables with sizes.
const LINES: [Declaration; 57] = [
    ("vertical-align", "middle"),
    ("vertical-align", "middle"),
    ("vertical-align", "top"),
    ("vertical-align", "bottom"),
    ("vertical-align", "text-top"),
    ("vertical-align", "text-bottom"),
    ("vertical-align", "super"),
    ("vertical-align", "sub"),
    ("vertical-align", "3.3px"),
    ("vertical-align", "-20%"),
    ("line-height", "1.5"),
    ("line-height", "9px"),
    ("line-height", "34px"),
    ("line-height", "normal"),
    ("font-size", "9px"),
    ("font-size", "26px"),
    ("font-family", "Liberation Mono"),
    ("white-space", "nowrap"),
    ("white-space", "normal"),
    ("white-space", "pre-wrap"),
    ("word-break", "break-word"),
    ("display", "inline"),
    ("display", "inline"),
    ("display", "inline"),
    ("display", "inline-block"),
    ("display", "inline-block"),
    ("display", "inline-flex"),
    ("display", "flex"),
    ("display", "block"),
    ("display", "table"),
    ("display", "table-cell"),
    ("display", "-webkit-box"),
    ("-webkit-box-orient", "vertical"),
    ("-webkit-line-clamp", "2"),
    ("overflow", "hidden"),
    ("overflow", "auto"),
    ("width", "70px"),
    ("width", "140px"),
    ("width", "min-content"),
    ("width", "30%"),
    ("height", "50%"),
    ("height", "14px"),
    ("height", "80px"),
    ("min-height", "30px"),
    ("max-height", "25px"),
    ("table-layout", "fixed"),
    ("border-collapse", "collapse"),
    ("caption-side", "bottom"),
    ("margin", "auto"),
    ("margin", "0 auto"),
    ("padding", "3px"),
    ("padding-right", "12px"),
    ("border", "1px solid"),
    ("direction", "rtl"),
    ("text-indent", "12px"),
    ("position", "absolute"),
    ("float", "left"),
];

/// Words that are hyphenated in some languages.
const LONG_WORDS: [&str; 8] = [
    "international",
    "(considerations)",
    "typographical representation",
    "Understanding",
    "menneskerettigheter",
    "kjøleskapsdør,",
    "Østlandssendingen",
    "“justification”",
];

const LINE_TAGS: [&str; 12] = [
    "span", "span", "span", "span", "div", "div", "br", "table", "tr", "td", "td", "caption",
];

/// What pages with some of everything have besides the lists above.
const JOINED: [Declaration; 46] = [
    ("-webkit-line-clamp", "1"),
    ("-webkit-line-clamp", "2"),
    ("-webkit-line-clamp", "4"),
    ("-webkit-line-clamp", "none"),
    ("float", "left"),
    ("float", "right"),
    ("float", "none"),
    ("width", "35%"),
    ("width", "70px"),
    ("height", "23px"),
    ("margin", "3px 5px"),
    ("container-type", "inline-size"),
    ("container-type", "size"),
    ("caption-side", "bottom"),
    ("caption-side", "top"),
    ("counter-reset", "n"),
    ("counter-reset", "n 7 m"),
    ("counter-increment", "n"),
    ("counter-increment", "n 3 m"),
    ("counter-set", "n 2"),
    ("display", "list-item"),
    ("list-style", "own inside"),
    ("list-style", "other"),
    ("list-style-type", "own"),
    ("color-scheme", "light dark"),
    ("color-scheme", "dark"),
    ("color", "light-dark(navy, #fed)"),
    ("background-color", "light-dark(white, black)"),
    ("transition", "all .1s"),
    ("transition", "width .2s, height .1s"),
    ("transition", "opacity .2s, display .1s allow-discrete"),
    ("transition", "color .1s, font-size .2s"),
    ("transition", "none"),
    ("text-wrap", "balance"),
    ("text-wrap", "pretty"),
    ("text-wrap", "nowrap"),
    ("text-align", "justify"),
    ("white-space", "pre-wrap"),
    ("tab-size", "5"),
    ("text-indent", "18px"),
    ("text-overflow", "ellipsis"),
    ("overflow", "hidden"),
    ("aspect-ratio", "3"),
    ("max-height", "44px"),
    ("position", "relative"),
    ("top", "3px"),
];

/// What the rules of those pages are in, some in two at once.
const AROUND: [&str; 14] = [
    "@scope (.a)",
    "@scope (.b) to (.c)",
    "@scope (div) to (:scope > .d)",
    "@scope (.e, p) to (span)",
    "@starting-style",
    "@starting-style",
    "@media (prefers-color-scheme: dark)",
    "@container (width >= 100px) { @scope (.a)",
    "@container (width < 200px) { @scope (.f) to (.a)",
    "@scope (.b) { @container (width > 150px)",
    "@container (width > 120px) { @starting-style",
    "@scope (.c) { @starting-style",
    "@starting-style { @container (width < 250px)",
    "@media (prefers-color-scheme: dark) { @container (width > 90px)",
];

const COUNTERS: [&str; 5] = [
    "counter(n) ' '",
    "counters(n, '.', own)",
    "counter(m, other)",
    "counter(n, own) '\\9 x'",
    "'a\\ad b'",
];

/// The rules for the counter styles that `JOINED` names.
const STYLES: [&[Declaration]; 4] = [
    &[("system", "cyclic"), ("symbols", "x yy zzz")],
    &[
        ("system", "fixed 2"),
        ("symbols", "A B"),
        ("fallback", "upper-roman"),
    ],
    &[("system", "numeric"), ("symbols", "o i"), ("pad", "4 o")],
    &[
        ("system", "extends decimal"),
        ("prefix", "'('"),
        ("suffix", "') '"),
    ],
];

/// What meets in pages where all of it is mixed: subgrids and anchors in clamps,
/// beside floats and in containers, under masks and in scrollers.
const SEAMS: [Declaration; 56] = [
    ("display", "grid"),
    ("display", "grid"),
    ("display", "grid"),
    ("grid-template-columns", "subgrid"),
    ("grid-template-columns", "subgrid"),
    ("grid-template-rows", "subgrid"),
    ("grid-template-rows", "subgrid"),
    ("grid-template-columns", "60px auto 1fr"),
    ("grid-template-columns", "min-content minmax(30px, 1fr)"),
    ("grid-template-rows", "auto 40px"),
    ("grid-column", "span 2"),
    ("grid-row", "span 2"),
    ("grid-column", "1 / -1"),
    ("gap", "6px"),
    ("align-items", "baseline"),
    ("mask", "linear-gradient(#000, transparent)"),
    (
        "mask",
        "linear-gradient(currentcolor, #0004) content-box exclude, linear-gradient(#000 0 0)",
    ),
    ("mask-image", "radial-gradient(#000, transparent)"),
    ("mask-image", "none"),
    ("mask-size", "50% 20px"),
    ("mask-clip", "text"),
    ("opacity", "0.5"),
    ("filter", "blur(1px)"),
    ("will-change", "transform"),
    ("mix-blend-mode", "multiply"),
    ("clip-path", "inset(3px round 5px)"),
    ("shape-outside", "circle()"),
    ("shape-outside", "polygon(0 0, 100% 30px, 20px 100%)"),
    ("shape-margin", "6px"),
    ("float", "left"),
    ("float", "right"),
    ("-webkit-line-clamp", "2"),
    ("-webkit-line-clamp", "3"),
    ("display", "-webkit-box"),
    ("-webkit-box-orient", "vertical"),
    ("container-type", "inline-size"),
    ("container-type", "size"),
    ("container-type", "normal"),
    ("overflow", "auto"),
    ("overflow", "auto"),
    ("overflow", "hidden"),
    ("overflow", "visible"),
    ("position", "sticky"),
    ("top", "4px"),
    ("position", "static"),
    ("position", "relative"),
    ("width", "min-content"),
    ("width", "fit-content"),
    ("max-width", "max-content"),
    ("min-width", "min-content"),
    ("width", "50%"),
    ("height", "60px"),
    ("height", "auto"),
    ("display", "contents"),
    ("display", "block"),
    ("display", "none"),
];

/// Animations that go by a scroll, and what they go by.
const TIMELINES: [Declaration; 48] = [
    ("animation", "fade 1s both"),
    ("animation", "fade 1s linear both, grow 1s linear both"),
    ("animation", "grow 1s linear both, fade 1s both"),
    ("animation", "come 1s linear both"),
    ("animation", "tint 1s ease-in both, come 1s both"),
    ("animation", "half 1s steps(3) both"),
    ("animation", "none"),
    ("animation-name", "fade"),
    ("animation-name", "half, tint"),
    ("animation-name", "missing"),
    ("animation-duration", "1s"),
    ("animation-duration", "1s, 2s"),
    ("animation-composition", "add"),
    ("animation-delay", "-0.5s"),
    ("animation-timeline", "scroll()"),
    ("animation-timeline", "scroll(root inline)"),
    ("animation-timeline", "scroll(self), view()"),
    ("animation-timeline", "view()"),
    ("animation-timeline", "view(10px 1em)"),
    ("animation-timeline", "--a"),
    ("animation-timeline", "--a, --b"),
    ("animation-timeline", "--b"),
    ("animation-timeline", "none"),
    ("animation-timeline", "auto"),
    ("animation-range", "entry"),
    ("animation-range", "entry 10% cover 50px, contain"),
    ("animation-range", "2em 80%"),
    ("scroll-timeline", "--a"),
    ("scroll-timeline", "--b inline"),
    ("scroll-timeline", "--a, --b"),
    ("view-timeline", "--a"),
    ("view-timeline", "--b inline 5px"),
    ("timeline-scope", "--a"),
    ("timeline-scope", "--a, --b"),
    ("timeline-scope", "--b"),
    ("overflow", "auto"),
    ("overflow", "hidden"),
    ("overflow", "visible"),
    ("height", "60px"),
    ("height", "300px"),
    ("position", "sticky"),
    ("position", "absolute"),
    ("position", "static"),
    ("top", "0"),
    ("display", "none"),
    ("display", "block"),
    ("display", "contents"),
    ("opacity", "0.5"),
];
/// Rules for the animations in those, which can come and go too.
const KEYFRAMES: [(&str, &str, Declaration); 9] = [
    ("@keyframes fade", "from", ("opacity", "0.2")),
    ("@keyframes fade", "to", ("opacity", "0.9")),
    ("@keyframes grow", "to", ("width", "90px")),
    ("@keyframes grow", "40%", ("height", "3em")),
    ("@keyframes come", "entry 0%", ("opacity", "0")),
    ("@keyframes come", "exit 50%", ("margin-left", "20px")),
    ("@keyframes tint", "from, 70%", ("color", "red")),
    ("@keyframes half", "50%", ("opacity", "0.4")),
    ("@keyframes missing", "to", ("opacity", "0.1")),
];

const TEXT_TAGS: [&str; 7] = ["div", "div", "span", "span", "span", "p", "br"];

/// What boxes take without another layout, with what paints by it.
const COLORS: [Declaration; 40] = [
    ("color", "green"),
    ("color", "rgb(9 8 200 / 50%)"),
    ("color", "transparent"),
    ("color", "var(--x, blue)"),
    ("color", "inherit"),
    ("cursor", "pointer"),
    ("cursor", "wait"),
    ("pointer-events", "none"),
    ("pointer-events", "auto"),
    ("caret-color", "red"),
    ("--x", "purple"),
    ("--x", "orange"),
    ("--unused", "1"),
    ("--unused", "2"),
    ("background-color", "currentcolor"),
    ("background-image", "linear-gradient(currentcolor, red)"),
    ("border-left", "3px dashed currentcolor"),
    ("border", "2px solid"),
    ("outline", "1px solid"),
    ("box-shadow", "1px 2px 3px"),
    ("text-shadow", "1px 1px"),
    ("background", "linear-gradient(currentcolor, red) text"),
    ("border-image", "linear-gradient(currentcolor, red) 1"),
    ("-webkit-text-stroke", "1px"),
    ("-webkit-text-fill-color", "red"),
    ("-webkit-text-fill-color", "currentcolor"),
    ("text-decoration", "underline"),
    ("filter", "drop-shadow(2px 2px)"),
    ("scrollbar-color", "currentcolor var(--x)"),
    ("mask", "linear-gradient(currentcolor, transparent)"),
    (
        "mask",
        "linear-gradient(var(--x), #0004) content-box exclude, linear-gradient(#000 0 0) luminance",
    ),
    ("mask-image", "none"),
    ("mask-image", "radial-gradient(#000, transparent)"),
    ("mask-position", "3px 40%"),
    ("mask-size", "50% 20px"),
    ("mask-clip", "content-box"),
    ("overflow", "auto"),
    ("display", "table-cell"),
    ("pointer-events", "inherit"),
    ("user-select", "none"),
];

const MIXED_TAGS: [&str; 10] = [
    "div", "div", "div", "canvas", "canvas", "table", "td", "textarea", "video", "audio",
];

const PSEUDOS: [&str; 6] = [
    "::before",
    "::before",
    "::after",
    "::after",
    "::marker",
    "::placeholder",
];

const COMPOUNDS: [&str; 33] = [
    ".a",
    ".b",
    ".c",
    ".d",
    ".e",
    ".f",
    ".g",
    ".h",
    "div",
    "p",
    "span",
    "li",
    "#i1",
    "[title]",
    ":hover",
    ":focus",
    ":nth-child(2n + 1)",
    ":nth-child(3)",
    ":nth-last-child(2)",
    ":nth-of-type(2n)",
    ":first-child",
    ":last-child",
    ":only-child",
    ":empty",
    ":not(.a)",
    ":not(:has(.b))",
    ":has(.b)",
    ":has(> .c)",
    ":has(+ .d)",
    ":has(~ .e)",
    ":has(:hover)",
    ":is(.a, .f)",
    ":where(.g)",
];

const SHADOW_SELECTORS: [&str; 6] = [
    ":host",
    ":host(.a)",
    ":host(:hover) .b",
    "::slotted(.c)",
    "::slotted(:nth-child(2n))",
    "slot",
];

/// What a computed style is compared by, apart from what the fragments show.
const PROPERTIES: [&str; 40] = [
    "display",
    "position",
    "float",
    "top",
    "left",
    "width",
    "height",
    "min-height",
    "max-height",
    "margin-top",
    "margin-left",
    "padding-left",
    "padding-top",
    "border-left-width",
    "border-top-color",
    "overflow-x",
    "overflow-y",
    "transform",
    "opacity",
    "z-index",
    "order",
    "flex-grow",
    "flex-direction",
    "row-gap",
    "grid-template-columns",
    "align-items",
    "justify-content",
    "color",
    "--x",
    "background-color",
    "font-size",
    "font-weight",
    "line-height",
    "text-align",
    "vertical-align",
    "white-space",
    "direction",
    "visibility",
    "list-style-type",
    "content",
];

#[derive(Clone, Debug)]
enum Kind {
    Element(&'static str),
    Text(String),
    Shadow(u32),
}

/// The state of one node in the test's own copy of the document.
#[derive(Clone, Debug)]
struct Node {
    kind: Kind,
    parent: Option<u32>,
    children: Vec<u32>,
    attributes: Vec<(&'static str, String)>,
    style: Vec<(&'static str, &'static str)>,
    state: u32,
    mask: u32,
    value: Option<String>,
    listeners: u32,
    invoker: Option<u32>,
    shadow: Option<u32>,
    adopted: Vec<usize>,
    /// The slottables that the engine was last told a slot has.
    assigned: Vec<u32>,
}

impl Node {
    fn new(kind: Kind) -> Self {
        Self {
            kind,
            parent: None,
            children: Vec::new(),
            attributes: Vec::new(),
            style: Vec::new(),
            state: 0,
            mask: 0,
            value: None,
            listeners: 0,
            invoker: None,
            shadow: None,
            adopted: Vec::new(),
            assigned: Vec::new(),
        }
    }

    fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.as_str())
    }

    /// Whether a page puts children into it.
    fn holds_children(&self) -> bool {
        !matches!(
            self.kind,
            Kind::Text(_) | Kind::Element("input" | "textarea" | "br" | "style")
        )
    }
}

/// An engine with the ids it has for the names of nodes.
struct Side<'a> {
    engine: StaticDocument<'a>,
    edits: Edits,
    ids: HashMap<u32, u32>,
    names: HashMap<u32, u32>,
    sheets: [u32; SHEETS],
    client: Client,
    /// What the engine told of the animations with timelines, by their elements,
    /// pseudo-elements and names.
    timelines: BTreeMap<(u32, String, String), Value>,
    /// How far those were, and at which moment of the layout.
    measured: HashMap<String, (f64, String)>,
}

impl<'a> Side<'a> {
    fn new(pack: &'a Pack) -> Self {
        let pack_ids: HashMap<u32, u32> = [DOCUMENT, super::HTML, super::BODY]
            .map(|id| (id, id))
            .into();
        let mut edits = Edits::new();
        let sheets = std::array::from_fn(|_| edits.create_sheet("none {}"));
        Self {
            // A new document knows of no fallback that a box had before.
            engine: accessibility::engine(pack).with_kept_fallbacks(false),
            edits,
            names: pack_ids.clone(),
            ids: pack_ids,
            sheets,
            client: Client::new(),
            timelines: BTreeMap::new(),
            measured: HashMap::new(),
        }
    }

    /// Does what vellium-dom does with the animations that go by timelines, at
    /// times that only depend on where they are.
    fn follow_timelines(&mut self, frame: &FrameInput<'_>) {
        let query = Query::TimelineAnimations(self.id(DOCUMENT));
        let QueryValue::String(told) = self.engine.query(frame, query).unwrap() else {
            panic!("the animations with timelines")
        };
        let told: Value = serde_json::from_str(&told).unwrap();
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        for gone in told["gone"].as_array().unwrap() {
            if let Some(&name) = self.names.get(&(gone["target"].as_u64().unwrap() as u32)) {
                let key = (name, text(&gone["pseudo"]), text(&gone["name"]));
                self.timelines.remove(&key);
            }
        }
        for changed in told["changed"].as_array().unwrap() {
            let target = changed["target"].as_u64().unwrap() as u32;
            // The head is no part of the model.
            let name = self.names.get(&target).copied().unwrap_or_default();
            let animation = text(&changed["name"]);
            let length = |value: &Value| value.as_f64().unwrap_or_default();
            let (timing, offsets) = (&changed["timing"], changed["offsets"].as_array().unwrap());
            let duration = length(&timing["duration"]);
            let part = (name as usize * 7 + animation.len()) % 11;
            let (hold, count) = if changed["timeline"] == "clock" {
                (1e9, 0)
            } else {
                (duration * part as f64 / 10.0, offsets.len())
            };
            let mut timing = timing.clone();
            timing["duration"] = duration.into();
            timing["start"] = Value::Null;
            timing["hold"] = hold.into();
            timing["rate"] = 1.into();
            let places = (1..=count).map(|at| at as f64 / (count + 1) as f64);
            let command = json!({
                "op": "steer", "kind": "animation", "name": animation, "pseudo": changed["pseudo"],
                "timing": timing, "offsets": places.collect::<Vec<_>>(), "started": true,
            });
            let query = Query::Animate {
                target: NodeId::from_raw(target),
                command: &command.to_string(),
            };
            self.engine.query(frame, query).unwrap();
            let mut told = changed.clone();
            let Value::Object(fields) = &mut told else {
                panic!("an animation")
            };
            for own in ["target", "known", "steered", "started"] {
                fields.remove(own);
            }
            if let Some(element) = told["timeline"].get_mut("element") {
                let name = self.names.get(&(element.as_u64().unwrap() as u32));
                *element = name.copied().unwrap_or_default().into();
            }
            let key = (name, text(&changed["pseudo"]), animation);
            self.timelines.insert(key, told);
        }
        self.engine.update_layout(frame).unwrap();
    }

    /// The animations that go by timelines, and how far those are.
    fn timelines(&mut self, frame: &FrameInput<'_>) -> Vec<String> {
        let query = Query::LayoutMoment(self.id(DOCUMENT));
        let QueryValue::Number(moment) = self.engine.query(frame, query).unwrap() else {
            panic!("the moment of the layout")
        };
        let mut lines = Vec::new();
        for (key, told) in self.timelines.clone() {
            // The engine tells nothing of nodes that were freed.
            if told["timeline"] == "clock" || !self.ids.contains_key(&key.0) {
                continue;
            }
            let mut line = format!("{key:?} {told}");
            // As vellium-dom does, this only asks again if anything moved.
            let known = self.measured.get(&line);
            if let Some((_, known)) = known.filter(|(at, _)| at.to_bits() == moment.to_bits()) {
                lines.push(known.clone());
                continue;
            }
            let asked = line.clone();
            if let Some(element) = told["timeline"]["element"].as_u64()
                && self.ids.contains_key(&(element as u32))
            {
                let node = self.id(element as u32);
                for (of, horizontal) in [
                    (ProgressOf::Scroller, false),
                    (ProgressOf::Around(None), false),
                    (ProgressOf::Subject, false),
                    (ProgressOf::Subject, true),
                ] {
                    let asked = [ProgressRequest {
                        node,
                        of,
                        horizontal,
                    }];
                    let query = Query::ScrollProgress {
                        document: self.id(DOCUMENT),
                        asked: &asked,
                    };
                    let value = self.engine.query(frame, query).unwrap();
                    write!(line, " {}", self.name(&format!("{value:?}"))).unwrap();
                }
            }
            self.measured.insert(asked, (moment, line.clone()));
            lines.push(line);
        }
        lines
    }

    fn named(&mut self, name: u32, id: u32) {
        self.ids.insert(name, id);
        self.names.insert(id, name);
    }

    fn id(&self, name: u32) -> NodeId {
        NodeId::from_raw(self.ids[&name])
    }

    fn create(&mut self, name: u32, node: &Node) {
        let id = match &node.kind {
            Kind::Element(tag) => self.edits.create(tag),
            Kind::Text(text) => self.edits.create_text(text),
            Kind::Shadow(host) => self.edits.attach_shadow(self.ids[host]),
        };
        self.named(name, id);
    }

    fn record(&mut self, op: Opcode, name: u32, b: u32, c: u32) {
        self.edits.record(op, self.ids[&name], b, c);
    }

    /// `Edits` keeps its own tree only for nodes inserted with its helper,
    /// which would free what has moved elsewhere.
    fn insert(&mut self, parent: u32, node: u32, before: u32) {
        let before = self.ids.get(&before).copied().unwrap_or_default();
        self.record(Opcode::Insert, parent, self.ids[&node], before);
    }

    fn style(&mut self, name: u32, property: &str, value: &str) {
        self.edits.inline_style(self.ids[&name], property, value);
    }

    fn adopt(&mut self, scope: u32, sheets: &[usize]) {
        self.record(Opcode::AdoptSheet, scope, 0, 0);
        for &sheet in sheets {
            self.record(Opcode::AdoptSheet, scope, self.sheets[sheet], 0);
        }
    }

    fn assign(&mut self, slot: u32, nodes: &[u32]) {
        self.record(Opcode::AssignSlot, slot, 0, 0);
        for node in nodes {
            self.record(Opcode::AssignSlot, slot, self.ids[node], 0);
        }
    }

    fn rule(&mut self, sheet: usize, index: usize, rule: &str) {
        let rule = self.edits.string(rule);
        // The first rule is the one the sheet was made with.
        let index = index as u32 + 1;
        self.edits
            .record(Opcode::SheetInsert, self.sheets[sheet], index, rule);
    }

    fn flush(&mut self) {
        self.edits.flush(&mut [&mut self.engine]);
    }

    /// A debug text with the ids of nodes replaced by their names.
    fn name(&self, text: &str) -> String {
        renamed(text, "NodeId(", |id| match self.names.get(&(id as u32)) {
            Some(name) => format!("{name}"),
            None => format!("unknown {id}"),
        })
    }
}

/// A text with the number after each `marker` replaced.
fn renamed(text: &str, marker: &str, mut name: impl FnMut(u64) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(marker) {
        let (before, after) = rest.split_at(at + marker.len());
        out += before;
        let end = after
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(after.len());
        match after[..end].parse() {
            Ok(number) => out += &name(number),
            Err(_) => out += &after[..end],
        }
        rest = &after[end..];
    }
    out + rest
}

/// A box by the element it is for and its kind.
type Place = (u32, u8);

/// The scrollbars of a document after a layout, the horizontal one first.
type Bars = BTreeMap<Place, (FragmentKind, [bool; 2])>;

/// The boxes with a scrollbar that has nothing to scroll, with the size of their
/// port and their content.
type Left = BTreeMap<Place, [Size; 2]>;

/// What each box scrolls.
fn contents(side: &Side<'_>) -> BTreeMap<Place, Rect> {
    let nodes = &side.engine.snapshot().0.nodes;
    nodes
        .values()
        .filter_map(|fragment| {
            let content = fragment.scroll.as_deref()?.content;
            let name = *side.names.get(&fragment.owner.raw())?;
            Some(((name, fragment.kind as u8), content))
        })
        .collect()
}

fn bars(side: &Side<'_>) -> Bars {
    let nodes = &side.engine.snapshot().0.nodes;
    nodes
        .values()
        .filter_map(|fragment| {
            let gutter = fragment.scroll.as_deref()?.gutter;
            let axes = [gutter.bottom > 0.0, gutter.left + gutter.right > 0.0];
            let name = *side.names.get(&fragment.owner.raw())?;
            let place = (name, fragment.kind as u8);
            (axes != [false; 2]).then_some((place, (fragment.kind, axes)))
        })
        .collect()
}

/// The scrollbars that show, also those that take up no room.
fn shown(fragment: &Fragment) -> [bool; 2] {
    let gutter = fragment.scroll.as_deref().map(|scroll| scroll.gutter);
    let room = gutter.map_or([0.0; 2], |gutter| {
        [gutter.bottom, gutter.left + gutter.right]
    });
    let look = fragment.style.box_paint.scrollbars.as_deref();
    let over = look.filter(|look| look.overlay);
    let over = over.map_or([0.0; 2], |look| look.thickness);
    [0, 1].map(|axis| room[axis] > 0.0 || over[axis] > 0.0)
}

/// The elements around one, from itself up, with their `display`.
type Around = Vec<(u32, String)>;

/// What decides which scrollbars the next layout starts with.
#[derive(Default)]
struct History {
    generation: u64,
    /// The scrollbars that the last layout started with.
    start: Bars,
    contents: BTreeMap<Place, Rect>,
    /// The scrollbars, each with what was around it.
    bars: Vec<(Place, FragmentKind, [bool; 2], Around)>,
    /// The child lists that the engine was last told.
    lists: HashMap<u32, Vec<u32>>,
    /// Nodes put into a list since the last flush, and since the last layout.
    put: Vec<u32>,
    inserted: HashSet<u32>,
    left: Left,
}

impl History {
    fn around(model: &Model, side: &mut Side<'_>, frame: &FrameInput<'_>, name: u32) -> Around {
        let slots: HashMap<u32, u32> = model
            .nodes
            .iter()
            .flat_map(|(&slot, node)| node.assigned.iter().map(move |&child| (child, slot)))
            .collect();
        let up = std::iter::successors(Some(name), |name| {
            slots.get(name).copied().or(match model.nodes[name] {
                Node {
                    kind: Kind::Shadow(host),
                    ..
                } => Some(host),
                Node { parent, .. } => parent,
            })
        });
        up.filter(|name| *name != DOCUMENT && !matches!(model.nodes[name].kind, Kind::Shadow(_)))
            .map(|name| {
                let query = Query::ComputedStyle {
                    node: side.id(name),
                    pseudo: None,
                    property: "display",
                };
                (name, format!("{:?}", side.engine.query(frame, query)))
            })
            .collect()
    }

    /// Notes what a flush tells the engine. A list that ends as it was does
    /// not count as changed.
    fn flushed(&mut self, model: &Model) {
        for node in std::mem::take(&mut self.put) {
            let Some(parent) = model.nodes.get(&node).and_then(|node| node.parent) else {
                continue;
            };
            if self.lists.get(&parent) != Some(&model.nodes[&parent].children) {
                self.inserted.insert(node);
            }
        }
        self.lists = model
            .nodes
            .iter()
            .map(|(&name, node)| (name, node.children.clone()))
            .collect();
    }

    /// The scrollbars that a layout just now started with. Notes those that
    /// the next one starts with.
    fn laid_out(&mut self, model: &Model, side: &mut Side<'_>, frame: &FrameInput<'_>) -> Bars {
        let generation = side.engine.snapshot().0.generation;
        let contents = contents(side);
        if generation == self.generation {
            return self.start.clone();
        }
        self.generation = generation;
        let inserted = std::mem::take(&mut self.inserted);
        let counts = side.engine.layout_counts();
        let same = counts.layouts_recomputed == 0 && contents == self.contents;
        self.contents = contents;
        // A layout can end with a scrollbar that has nothing to scroll, and only
        // the next one takes it away. Chromium does so too.
        if same {
            return self.start.clone();
        }
        let mut start = Bars::new();
        for (place, kind, axes, around) in &self.bars {
            let kept = model.nodes.contains_key(&place.0)
                && (place.0 == DOCUMENT || model.connected(place.0))
                && !around.iter().any(|(name, _)| inserted.contains(name))
                && Self::around(model, side, frame, place.0) == *around;
            if kept {
                start.insert(*place, (*kind, *axes));
            }
        }
        self.bars = bars(side)
            .into_iter()
            .map(|(place, (kind, axes))| {
                let around = Self::around(model, side, frame, place.0);
                (place, kind, axes, around)
            })
            .collect();
        self.start.clone_from(&start);
        start
    }
}

const OVERFLOW: [&str; 2] = ["overflow-x", "overflow-y"];

/// Checks that no scrollbar is missing, and that one which a new document
/// does not have is there because the content overflows beside it. `left` gets those
/// for which that was so only before they had it.
fn overflows(
    side: &mut Side<'_>,
    plain: &Side<'_>,
    (start, left): (&Bars, &mut Left),
    model: &Model,
    frame: &FrameInput<'_>,
) -> Result<(), Failure> {
    let plain: HashMap<Place, [bool; 2]> = plain
        .engine
        .snapshot()
        .0
        .nodes
        .values()
        .filter_map(|fragment| {
            let name = *plain.names.get(&fragment.owner.raw())?;
            // An anonymous box of the same element has none.
            let axes = shown(fragment);
            (axes != [false; 2]).then_some(((name, fragment.kind as u8), axes))
        })
        .collect();
    let fragments: Vec<_> = side
        .engine
        .snapshot()
        .0
        .nodes
        .values()
        .filter(|fragment| fragment.scroll.is_some())
        .cloned()
        .collect();
    for fragment in fragments {
        let (Some(scroll), Some(&name)) = (
            fragment.scroll.as_deref(),
            side.names.get(&fragment.owner.raw()),
        ) else {
            continue;
        };
        let (port, content, gutter) = (scroll.scrollport, scroll.content, scroll.gutter);
        // The root element's style decides on the viewport's scrollbars.
        let styled = if name == DOCUMENT { super::HTML } else { name };
        // The caret at the end of a line of a field can stick out.
        let caret = match model.nodes[&name].kind {
            Kind::Element("textarea") => 1.0,
            _ => 0.0,
        };
        let has = shown(&fragment);
        let new = plain
            .get(&(name, fragment.kind as u8))
            .copied()
            .unwrap_or_default();
        let mut computed = |name, properties: [&str; 2]| {
            properties.map(|property| {
                let query = Query::ComputedStyle {
                    node: side.id(name),
                    pseudo: None,
                    property,
                };
                let QueryValue::String(value) = side.engine.query(frame, query).unwrap() else {
                    panic!("a computed style")
                };
                value
            })
        };
        let [thickness, stable] = computed(styled, ["scrollbar-width", "scrollbar-gutter"]);
        let tall = content.size.height > port.size.height + 0.01;
        // A gutter without a scrollbar in it is room for the content.
        let empty = if stable.starts_with("stable") {
            let scrolled = tall || computed(styled, OVERFLOW)[1] == "scroll";
            let edges = if stable.ends_with("both-edges") {
                2.0
            } else {
                1.0
            };
            let gutters = gutter.left + gutter.right;
            gutters * if scrolled { 1.0 - 1.0 / edges } else { 1.0 }
        } else {
            0.0
        };
        let over = [
            content.size.width > port.size.width + empty + caret + 0.01,
            tall,
        ];
        // A field scrolls its text without scrollbars.
        let auto = match (fragment.kind, &model.nodes[&name].kind) {
            (_, Kind::Element("input")) | (FragmentKind::Before | FragmentKind::After, _) => {
                [false; 2]
            }
            _ if thickness == "none" => [false; 2],
            (FragmentKind::Viewport, _) => {
                let [html, body] = [super::HTML, super::BODY].map(|name| computed(name, OVERFLOW));
                let from = if html == ["visible", "visible"] {
                    body
                } else {
                    html
                };
                from.map(|value| value == "auto" || value == "visible")
            }
            // A table has no scrollbars.
            _ if computed(name, ["display"; 2])[0].ends_with("table") => [false; 2],
            _ => computed(name, OVERFLOW).map(|value| value == "auto"),
        };
        // What a transform moves out by less than half a pixel does not count.
        let rounded = [
            content.size.width.round() > (port.size.width + empty).round(),
            content.size.height.round() > port.size.height.round(),
        ];
        for axis in 0..2 {
            let scrolls = auto[axis]
                && (rounded[axis]
                    || !over[axis]
                    || !model.nodes.iter().any(|(&name, node)| {
                        matches!(node.kind, Kind::Element(_))
                            && model.connected(name)
                            && computed(name, ["transform"; 2])[0] != "none"
                    }));
            // A scrollbar takes its room from the content, not from the padding,
            // so one beside a content box without a width has none either.
            let padding = fragment.padding;
            let room = [
                port.size.height - padding.top - padding.bottom,
                port.size.width - padding.left - padding.right,
            ][axis]
                > 0.0;
            let place = (name, fragment.kind as u8);
            // It took both when it was new, each perhaps only for the other one, and
            // was not laid out since.
            let sizes = [port.size, content.size];
            let is_left = has[axis] && !new[axis] && !over[axis];
            if is_left && (!start.contains_key(&place) || left.get(&place) == Some(&sizes)) {
                left.insert(place, sizes);
            } else if is_left || scrolls && room && over[axis] && !has[axis] {
                let text = format!("{name} axis {axis}: {scroll:?}, new {new:?}");
                return Err(Failure("scrollbars", text));
            }
        }
    }
    Ok(())
}

/// The test's own copy of the document.
#[derive(Clone)]
struct Model {
    nodes: BTreeMap<u32, Node>,
    sheets: [Vec<String>; SHEETS],
    focused: Option<u32>,
    size: Size,
    scrollbars: ScrollbarTheme,
    dark: bool,
    start: Instant,
    /// The time since `start`, which only goes on while something moves.
    now: Duration,
}

fn css(within: &str, selector: &str, declarations: &[Declaration]) -> String {
    let mut rule = format!("{selector} {{");
    for (name, value) in declarations {
        write!(rule, " {name}: {value};").unwrap();
    }
    rule += " }";
    if within.is_empty() {
        rule
    } else {
        let ends = " }".repeat(1 + within.matches('{').count());
        format!("{within} {{ {rule}{ends}")
    }
}

impl Model {
    fn new() -> Self {
        let mut nodes = BTreeMap::new();
        nodes.insert(DOCUMENT, Node::new(Kind::Element("#document")));
        nodes.insert(super::HTML, Node::new(Kind::Element("html")));
        nodes.insert(super::BODY, Node::new(Kind::Element("body")));
        for (parent, child) in [(DOCUMENT, super::HTML), (super::HTML, super::BODY)] {
            nodes.get_mut(&parent).unwrap().children.push(child);
            nodes.get_mut(&child).unwrap().parent = Some(parent);
        }
        nodes.get_mut(&DOCUMENT).unwrap().adopted = vec![0, 1];
        Self {
            nodes,
            sheets: Default::default(),
            focused: None,
            size: super::VIEWPORT,
            scrollbars: ScrollbarTheme::Fluent,
            dark: false,
            start: Instant::now(),
            now: Duration::ZERO,
        }
    }

    fn up(&self, node: u32) -> impl Iterator<Item = u32> {
        std::iter::successors(Some(node), |node| match self.nodes[node] {
            Node {
                kind: Kind::Shadow(host),
                ..
            } => Some(host),
            Node { parent, .. } => parent,
        })
    }

    fn connected(&self, node: u32) -> bool {
        self.up(node).last() == Some(DOCUMENT)
    }

    /// The nodes from one down, with shadow trees before the children.
    fn below(&self, node: u32) -> Vec<u32> {
        let mut all = Vec::new();
        let mut pending = vec![node];
        while let Some(node) = pending.pop() {
            all.push(node);
            pending.extend(self.nodes[&node].children.iter().rev());
            pending.extend(self.nodes[&node].shadow);
        }
        all
    }

    fn all(&self) -> Vec<u32> {
        self.below(super::HTML)
    }

    /// Whether a style can make a container.
    fn has_containers(&self) -> bool {
        let named = |text: &str| text.contains("container");
        self.sheets.iter().flatten().any(|rule| named(rule))
            || self.nodes.values().any(|node| match &node.kind {
                Kind::Text(text) => named(text),
                _ => node.style.iter().any(|(name, _)| named(name)),
            })
    }

    /// Slot assignment, which vellium-dom does. Gives the slots that changed.
    fn assign(&mut self) -> Vec<(u32, Vec<u32>)> {
        let mut assigned = BTreeMap::<u32, Vec<u32>>::new();
        for (&root, node) in &self.nodes {
            let Kind::Shadow(host) = node.kind else {
                continue;
            };
            let mut slots = Vec::new();
            let mut pending = vec![root];
            while let Some(name) = pending.pop() {
                let node = &self.nodes[&name];
                if matches!(node.kind, Kind::Element("slot")) {
                    slots.push((node.attribute("name").unwrap_or_default(), name));
                }
                pending.extend(node.children.iter().rev());
            }
            for &child in &self.nodes[&host].children {
                let wanted = self.nodes[&child].attribute("slot").unwrap_or_default();
                if let Some((_, slot)) = slots.iter().find(|(name, _)| *name == wanted) {
                    assigned.entry(*slot).or_default().push(child);
                }
            }
        }
        let mut changes = Vec::new();
        for (&name, node) in &mut self.nodes {
            let now = assigned.remove(&name).unwrap_or_default();
            if node.assigned != now {
                node.assigned.clone_from(&now);
                changes.push((name, now));
            }
        }
        changes
    }

    /// Applies an edit here and records it for a document. Returns false if it
    /// does nothing.
    fn apply(&mut self, op: &Op, side: &mut Side<'_>) -> bool {
        match op {
            Op::Element(name, tag) => {
                let node = Node::new(Kind::Element(tag));
                side.create(*name, &node);
                self.nodes.insert(*name, node);
            }
            Op::Text(name, text) => {
                let node = Node::new(Kind::Text(text.clone()));
                side.create(*name, &node);
                self.nodes.insert(*name, node);
            }
            &Op::Shadow(name, host) => {
                let Some(node) = self.nodes.get(&host) else {
                    return false;
                };
                if node.shadow.is_some()
                    || !matches!(
                        node.kind,
                        Kind::Element("div" | "p" | "span" | "h2" | "body" | "details" | "input")
                    )
                {
                    return false;
                }
                let shadow = Node::new(Kind::Shadow(host));
                side.create(name, &shadow);
                self.nodes.insert(name, shadow);
                self.nodes.get_mut(&host).unwrap().shadow = Some(name);
            }
            &Op::Insert(parent, node, before) => {
                let fits = |name| self.nodes.contains_key(&name);
                if !fits(parent)
                    || !fits(node)
                    || node < FIRST
                    || matches!(self.nodes[&node].kind, Kind::Shadow(_))
                    || parent == DOCUMENT
                    || !self.nodes[&parent].holds_children()
                        && !(matches!(self.nodes[&parent].kind, Kind::Element("style"))
                            && matches!(self.nodes[&node].kind, Kind::Text(_)))
                    || self.up(parent).any(|above| above == node)
                    || before == node
                {
                    return false;
                }
                self.take_out(node, side);
                let list = &mut self.nodes.get_mut(&parent).unwrap().children;
                let index = list.iter().position(|&child| child == before);
                let before = if index.is_some() { before } else { 0 };
                list.insert(index.unwrap_or(list.len()), node);
                self.nodes.get_mut(&node).unwrap().parent = Some(parent);
                side.insert(parent, node, before);
            }
            Op::Remove(node) => {
                if *node < FIRST || !self.nodes.contains_key(node) {
                    return false;
                }
                return self.take_out(*node, side);
            }
            Op::Release(node) => {
                if *node < FIRST
                    || self.nodes.get(node).is_none_or(|node| {
                        node.parent.is_some() || matches!(node.kind, Kind::Shadow(_))
                    })
                {
                    return false;
                }
                for (slot, nodes) in self.assign() {
                    side.assign(slot, &nodes);
                }
                let inside = self.below(*node);
                // A popover holds what opened it.
                let mut invokers = self.nodes.values().filter_map(|node| node.invoker);
                if invokers.any(|invoker| inside.contains(&invoker)) {
                    return false;
                }
                for node in inside {
                    self.nodes.remove(&node);
                    let id = side.ids.remove(&node).unwrap();
                    side.names.remove(&id);
                    side.edits.release(id);
                }
            }
            Op::SetText(name, text) => {
                let Some(Node {
                    kind: Kind::Text(old),
                    ..
                }) = self.nodes.get_mut(name)
                else {
                    return false;
                };
                old.clone_from(text);
                side.edits.set_text(side.ids[name], text);
            }
            Op::Attribute(name, key, value) => {
                let Some(node) = self.element(*name) else {
                    return false;
                };
                let old = node.attributes.iter().position(|(name, _)| name == key);
                match (value, old) {
                    (Some(value), Some(old)) => node.attributes[old].1.clone_from(value),
                    (Some(value), None) => node.attributes.push((*key, value.clone())),
                    (None, Some(old)) => {
                        node.attributes.remove(old);
                    }
                    (None, None) => return false,
                }
                if *key == "style" {
                    node.style.clear();
                }
                let id = side.ids[name];
                match value {
                    Some(value) => side.edits.attribute(id, key, value),
                    None => side.edits.remove_attribute(id, key),
                }
            }
            Op::Style(name, property, value) => {
                let Some(node) = self.element(*name) else {
                    return false;
                };
                node.style.retain(|(name, _)| name != property);
                node.style.push((*property, *value));
                side.style(*name, property, value);
            }
            &Op::State(name, on, state) => {
                let Some(node) = self.element(name) else {
                    return false;
                };
                let bits = if on { state.bits() } else { 0 };
                node.state = node.state & !state.bits() | bits;
                node.mask |= state.bits();
                side.record(Opcode::SetState, name, bits, state.bits());
            }
            Op::Value(name, value) => {
                let Some(node) = self.element(*name) else {
                    return false;
                };
                if !matches!(node.kind, Kind::Element("input" | "textarea")) {
                    return false;
                }
                node.value = Some(value.clone());
                let value = side.edits.string(value);
                side.record(Opcode::SetValue, *name, value, 0);
            }
            &Op::Listeners(name, bits) => {
                let Some(node) = self.nodes.get_mut(&name) else {
                    return false;
                };
                node.listeners = bits;
                side.record(Opcode::Listeners, name, bits, 0);
            }
            &Op::Invoker(name, invoker) => {
                let known = self.element(invoker).map(|_| invoker);
                let Some(node) = self.element(name) else {
                    return false;
                };
                node.invoker = known;
                let invoker = known.map_or(0, |invoker| side.ids[&invoker]);
                side.record(Opcode::SetInvoker, name, invoker, 0);
            }
            Op::Rule(sheet, index, within, selector, declarations) => {
                let rules = &mut self.sheets[*sheet];
                let index = (*index).min(rules.len());
                let rule = css(within, selector, declarations);
                side.rule(*sheet, index, &rule);
                rules.insert(index, rule);
            }
            &Op::DropRule(sheet, index) => {
                if index >= self.sheets[sheet].len() {
                    return false;
                }
                self.sheets[sheet].remove(index);
                side.edits
                    .record(Opcode::SheetDelete, side.sheets[sheet], index as u32 + 1, 0);
            }
            Op::Adopt(scope, sheets) => {
                match self.nodes.get_mut(scope) {
                    Some(node) if *scope == DOCUMENT || matches!(node.kind, Kind::Shadow(_)) => {
                        node.adopted.clone_from(sheets);
                    }
                    _ => return false,
                }
                side.adopt(*scope, sheets);
            }
            &Op::Scroll(name, x, y) => {
                if self.element(name).is_none() {
                    return false;
                }
                side.record(Opcode::ScrollTo, name, x.to_bits(), y.to_bits());
            }
            &Op::Focus(name, scrolls) => {
                if self.element(name).is_none() || !self.connected(name) {
                    return false;
                }
                self.blur(side);
                self.focused = Some(name);
                self.apply(&Op::State(name, true, ElementState::FOCUS), side);
                let flags = if scrolls { 0 } else { FOCUS_PREVENT_SCROLL };
                side.record(Opcode::Focus, name, flags, 0);
            }
            &Op::Resize(width, height) => self.size = Size { width, height },
            &Op::Dark(dark) => self.dark = dark,
            Op::OverlayScrollbars => self.scrollbars = ScrollbarTheme::MacOverlay,
            Op::TextThreads | Op::ReadStyle(_) | Op::ReadBox(_) | Op::Select(_) | Op::Frame(..) => {
            }
        }
        true
    }

    fn element(&mut self, name: u32) -> Option<&mut Node> {
        self.nodes
            .get_mut(&name)
            .filter(|node| name != DOCUMENT && matches!(node.kind, Kind::Element(_)))
    }

    fn blur(&mut self, side: &mut Side<'_>) {
        if let Some(name) = self.focused.take() {
            self.apply(&Op::State(name, false, ElementState::FOCUS), side);
            side.record(Opcode::Focus, name, FOCUS_BLUR, 0);
        }
    }

    fn take_out(&mut self, node: u32, side: &mut Side<'_>) -> bool {
        let Some(parent) = self.nodes[&node].parent else {
            return false;
        };
        if self
            .focused
            .is_some_and(|focused| self.up(focused).any(|above| above == node))
        {
            self.blur(side);
        }
        let list = &mut self.nodes.get_mut(&parent).unwrap().children;
        list.retain(|&child| child != node);
        self.nodes.get_mut(&node).unwrap().parent = None;
        side.record(Opcode::Remove, parent, side.ids[&node], 0);
        true
    }

    /// Records this state for a new document.
    fn build(&self, side: &mut Side<'_>) {
        for (sheet, rules) in self.sheets.iter().enumerate() {
            for (index, rule) in rules.iter().enumerate() {
                side.rule(sheet, index, rule);
            }
        }
        side.adopt(DOCUMENT, &self.nodes[&DOCUMENT].adopted);
        let all = self.all();
        for &name in &all {
            let node = &self.nodes[&name];
            if name >= FIRST {
                side.create(name, node);
            }
            for (key, value) in &node.attributes {
                side.edits.attribute(side.ids[&name], key, value);
            }
            for (property, value) in &node.style {
                side.style(name, property, value);
            }
            if node.mask != 0 {
                side.record(Opcode::SetState, name, node.state, node.mask);
            }
            if let Some(value) = &node.value {
                let value = side.edits.string(value);
                side.record(Opcode::SetValue, name, value, 0);
            }
            if node.listeners != 0 {
                side.record(Opcode::Listeners, name, node.listeners, 0);
            }
            if let (Some(parent), true) = (node.parent, name >= FIRST) {
                side.insert(parent, name, 0);
            }
            if !node.adopted.is_empty() {
                side.adopt(name, &node.adopted);
            }
        }
        let document = self.nodes[&DOCUMENT].listeners;
        side.record(Opcode::Listeners, DOCUMENT, document, 0);
        for &name in &all {
            if !self.nodes[&name].assigned.is_empty() {
                side.assign(name, &self.nodes[&name].assigned);
            }
        }
        for &name in &all {
            if let Some(invoker) = self.nodes[&name].invoker
                && let Some(&invoker) = side.ids.get(&invoker)
            {
                side.record(Opcode::SetInvoker, name, invoker, 0);
            }
        }
        if let Some(focused) = self.focused {
            side.record(Opcode::Focus, focused, FOCUS_PREVENT_SCROLL, 0);
        }
    }

    fn input(&self) -> FrameInput<'static> {
        let mut frame = input();
        frame.media.scrollbars.theme = self.scrollbars;
        if self.dark {
            frame.media.color_scheme = ColorScheme::Dark;
        }
        frame.tick.vsync = self.start + self.now;
        let viewport = &mut frame.tick.viewport;
        viewport.css = self.size;
        viewport.device = [self.size.width as u32, self.size.height as u32];
        frame
    }
}

/// What went wrong, with the kind of output it is in.
#[derive(Debug)]
struct Failure(&'static str, String);

/// How often the fast paths ran, so that a test can tell that it tests them.
#[derive(Clone, Copy, Debug, Default)]
struct Paths {
    frames: usize,
    repainted: usize,
    patched: usize,
    spliced: u64,
    /// Lists that got segments.
    segmented: u64,
    /// Updates that laid out fewer boxes than there are.
    partial: usize,
    /// Frames with a scrollbar that a new document would not have, or without
    /// one that it would.
    kept_bars: usize,
    /// Frames that were not compared, since containers led to other scrollbars.
    other_bars: usize,
}

/// Where the first difference is between two lists of lines.
fn differs(kind: &'static str, a: &[String], b: &[String], limit: f64) -> Result<(), Failure> {
    let pairs = a.iter().zip(b);
    let found = pairs
        .enumerate()
        .find(|(_, (a, b))| a != b && !(limit > 0.0 && within(a, b, limit)));
    if let Some((line, (a, b))) = found {
        let same = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
        let part = |text: &str| {
            let bytes = text.as_bytes();
            let from = same.saturating_sub(160).min(bytes.len());
            let to = (same + 160).min(bytes.len());
            let start = String::from_utf8_lossy(&bytes[..bytes.len().min(70)]);
            format!("{start} … {}", String::from_utf8_lossy(&bytes[from..to]))
        };
        let text = format!("line {line}\n  edited {}\n  built  {}", part(a), part(b));
        return Err(Failure(kind, text));
    }
    if a.len() != b.len() {
        let extra = a.get(b.len()).or(b.get(a.len())).unwrap();
        let extra: String = extra.chars().take(300).collect();
        let text = format!("{} lines, not {}: {extra}", a.len(), b.len());
        return Err(Failure(kind, text));
    }
    Ok(())
}

fn styles(side: &mut Side<'_>, frame: &FrameInput<'_>, nodes: &[(u32, bool)]) -> Vec<String> {
    let mut lines = Vec::new();
    for &(name, control) in nodes {
        let node = side.id(name);
        for pseudo in [
            None,
            Some(Pseudo::Before),
            Some(Pseudo::After),
            Some(Pseudo::Marker),
            Some(Pseudo::Placeholder),
        ] {
            let properties = match pseudo {
                None => &PROPERTIES[..],
                Some(Pseudo::Placeholder) if !control => continue,
                Some(_) => &[
                    "display",
                    "content",
                    "color",
                    "font-size",
                    "width",
                    "opacity",
                ],
            };
            let mut line = format!("{name} {pseudo:?}");
            for property in properties {
                let query = Query::ComputedStyle {
                    node,
                    pseudo,
                    property,
                };
                let value = side.engine.query(frame, query);
                write!(line, " {property}: {value:?}").unwrap();
            }
            lines.push(line);
        }
    }
    lines
}

fn selected(
    side: &mut Side<'_>,
    frame: &FrameInput<'_>,
    scopes: &[u32],
    selectors: &[String],
) -> Vec<String> {
    let mut lines = Vec::new();
    for &scope in scopes {
        for selector in selectors {
            for mode in [
                SelectMode::All,
                SelectMode::First,
                SelectMode::Match,
                SelectMode::Closest,
            ] {
                let query = Query::Selector {
                    scope: side.id(scope),
                    selector,
                    mode,
                };
                let found = side.engine.query(frame, query);
                lines.push(format!(
                    "{scope} {mode:?} {selector}: {}",
                    side.name(&format!("{found:?}"))
                ));
            }
        }
    }
    lines
}

fn fragments(side: &Side<'_>) -> Vec<String> {
    let text = dump_resolved(side.engine.snapshot().0);
    text.lines()
        .map(|line| {
            let (owner, rest) = line.split_once(' ').unwrap();
            // The painter alone reads how far a scroll container has moved,
            // which is a sum over all scrolls.
            let rest = match (rest.find("moved: "), rest.find("scrollport: ")) {
                (Some(from), Some(to)) if from < to => {
                    format!("{}{}", &rest[..from], &rest[to..])
                }
                _ => rest.to_owned(),
            };
            side.name(&format!("NodeId({owner}) {rest}"))
        })
        .collect()
}

fn boxes(side: &mut Side<'_>, frame: &FrameInput<'_>, model: &Model, all: &[u32]) -> Vec<String> {
    let mut lines = Vec::new();
    for &name in all {
        let node = side.id(name);
        let queries = match &model.nodes[&name].kind {
            Kind::Text(text) => {
                let end = text.encode_utf16().count() as u32;
                vec![
                    Query::TextRects {
                        node,
                        start_utf16: 0,
                        end_utf16: end,
                    },
                    Query::CaretRect(node, end / 2),
                ]
            }
            Kind::Element(_) => vec![
                Query::ClientRects(node),
                Query::BoundingRect(node),
                Query::BoxMetrics(node),
                Query::Scrollport(node),
            ],
            Kind::Shadow(_) => continue,
        };
        for query in queries {
            let line = format!("{query:?}: {:?}", side.engine.query(frame, query));
            lines.push(side.name(&line));
        }
    }
    lines
}

pub(super) fn paint(tree: &StaticDocument<'_>, cache: &mut ProjectionCache) -> Frame {
    try_paint(tree, cache).unwrap()
}

/// As [`paint`], or the groups of fragments that have to be made first.
pub(super) fn try_paint(
    tree: &StaticDocument<'_>,
    cache: &mut ProjectionCache,
) -> Result<Frame, PaintError> {
    let (tree, mirror) = tree.snapshot();
    vellium_paint::build_window_frame_with_overlays(
        DocumentId::ROOT,
        tree,
        mirror,
        ResourceSeq(0),
        1.0,
        Default::default(),
        SelectionPaint {
            focus: Default::default(),
            caret_visible: true,
        },
        vellium_types::render::DebugOverlays::NONE,
        cache,
    )
}

/// What a frame draws in the viewport and what a pointer can hit there, with
/// the transforms, clips and effects of each resolved. Paint leaves out groups
/// that are far from the view, so the property nodes have no names in common
/// and what is clipped away does not count.
fn picture(side: &Side<'_>, frame: &Frame, size: Size) -> [Vec<String>; 2] {
    let trees = &frame.property_trees;
    let matrices = vellium_paint::world_transforms(trees);
    let owner = |id: usize| format!("{:?}", trees.scrolls[id].owner);
    let clips = |mut id: vellium_paint::ClipId| {
        let mut text = String::new();
        while id.0 != 0 {
            let clip = &trees.clips[id.0 as usize];
            if let Some(shape) = &clip.shape {
                write!(text, " {shape:?} at {:?}", matrices[clip.space.0 as usize]).unwrap();
            }
            id = clip.parent;
        }
        text
    };
    let context = |props: PropertyRefs| {
        let mut text = format!(
            "at {:?} clip{} scroll {}",
            matrices[props.transform.0 as usize],
            clips(props.clip),
            owner(props.scroll.0 as usize)
        );
        let mut id = props.effect;
        while id.0 != 0 {
            let effect = &trees.effects[id.0 as usize];
            write!(
                text,
                " effect {} {:?} {:?} {:?} {} {:?} at {:?} clip{}",
                effect.opacity,
                effect.filters,
                effect.backdrop,
                effect.blend,
                effect.isolated,
                effect.bounds,
                matrices[effect.space.0 as usize],
                clips(effect.clip)
            )
            .unwrap();
            id = effect.parent;
        }
        text
    };
    // Whether a box is in the viewport and in all the clips around it.
    let shows = |rect: Rect, props: PropertyRefs| {
        let place = |rect, space: vellium_paint::TransformId| {
            vellium_paint::project_bounds(rect, matrices[space.0 as usize])
        };
        let Some(rect) = place(rect, props.transform) else {
            return true;
        };
        let mut view = [0.0, 0.0, size.width, size.height];
        let mut id = props.clip;
        while id.0 != 0 {
            let clip = &trees.clips[id.0 as usize];
            let (shape, axes) = match &clip.shape {
                Some(ClipShape::Rect(rect)) => (Some(*rect), [true; 2]),
                Some(ClipShape::RoundedRect(shape)) => (Some(shape.rect), [true; 2]),
                Some(ClipShape::AxisAligned { rect, axes }) => (Some(*rect), *axes),
                Some(ClipShape::Path(..)) | None => (None, [false; 2]),
            };
            if let Some(clip) = shape.and_then(|rect| place(rect, clip.space)) {
                let edges = [clip.origin.x, clip.origin.y, clip.max_x(), clip.max_y()];
                for axis in [0, 1].into_iter().filter(|&axis| axes[axis]) {
                    view[axis] = edges[axis].max(view[axis]);
                    view[axis + 2] = edges[axis + 2].min(view[axis + 2]);
                }
            }
            id = clip.parent;
        }
        rect.origin.x < view[2]
            && rect.origin.y < view[3]
            && rect.max_x() > view[0]
            && rect.max_y() > view[1]
    };
    let viewport = vellium_types::render::Viewport {
        css: size,
        device: [size.width as u32, size.height as u32],
        scale: 1.0,
        epoch: 1,
    };
    let area = [0, 0, viewport.device[0], viewport.device[1]];
    let order = fragment_order(side.engine.snapshot().0);
    let mut fonts = Vec::new();
    let areas = vec![Some(area); frame.property_trees.effects.len()];
    let visible = vellium_paint::visible_items(frame, &matrices, viewport, &areas);
    let items = frame.display_list.iter().zip(visible);
    let items = items.filter(|(item, visible)| *visible && shows(item.bounds, item.properties));
    // The texts that a background is cut to are counted from all that the view did not
    // leave out, by whole segments.
    let mut cut_to = HashMap::<_, u32>::new();
    let items = items.map(|(item, _)| {
        let ItemId(fragment, mut slot) = item.id;
        if (1 << 30..1 << 31).contains(&slot) {
            let count = cut_to.entry(fragment).or_default();
            *count += 1;
            slot = (1 << 30) + *count;
        }
        let text = format!(
            "{:?} {:?} {:?} {}",
            ItemId(fragment, slot),
            item.bounds,
            item.primitive,
            context(item.properties)
        );
        let text = renamed(&text, "FragmentId(", |id| {
            format!("{:?}", order.get(&id).copied())
        });
        let text = renamed(&text, "ScrollId(", |id| owner(id as usize));
        let text = renamed(&text, "FontInstanceId(", |id| {
            let known = fonts.iter().position(|&font| font == id);
            let index = known.unwrap_or_else(|| {
                fonts.push(id);
                fonts.len() - 1
            });
            index.to_string()
        });
        side.name(&text)
    });
    let items = items.collect();
    let regions = frame.hit_test.regions.iter().filter(|region| {
        let world = matrices[region.props.transform.0 as usize];
        vellium_paint::reaches(region.shape.rect, world, viewport, area)
            && shows(region.shape.rect, region.props)
    });
    let regions = regions.map(|region| {
        side.name(&format!(
            "{:?} {:?} {:?} {} {:?} inside {} bar {:?} {}",
            region.target,
            region.shape,
            region.cursor,
            region.pointer_events,
            region.listeners,
            owner(region.scroll.0 as usize),
            region.scrollbar,
            context(region.props)
        ))
    });
    [items, regions.collect()]
}

/// The place of each fragment among those that `dump_resolved` lists.
fn fragment_order(tree: &FragmentTree) -> HashMap<u64, usize> {
    let mut order = HashMap::new();
    let mut pending = vec![tree.root];
    while let Some(id) = pending.pop() {
        let fragment = &tree.nodes[&id];
        if fragment.kind != FragmentKind::Group {
            order.insert(id.0, order.len());
        }
        pending.extend(fragment.children.iter().rev());
    }
    order
}

fn hits(side: &Side<'_>, frame: &Frame, points: &[Point]) -> Vec<String> {
    points
        .iter()
        .map(|&point| {
            let hits =
                vellium_paint::hit_test_tree_all(&frame.hit_test, &frame.property_trees, point);
            side.name(&format!("{point:?}: {hits:?}"))
        })
        .collect()
}

fn accessible(
    side: &Side<'_>,
) -> (
    Vec<String>,
    Vec<Option<vellium_types::a11y::accesskit::Rect>>,
) {
    let state = side.client.tree().unwrap();
    let id = |id: u64| {
        let id = vellium_types::a11y::accesskit::NodeId(id);
        format!("{:?}", side.client.ids.resolve(TreeId::ROOT, id))
    };
    let mut lines = vec![renamed(
        &format!("focus {:?}", state.focus_id_in_tree()),
        "#",
        id,
    )];
    let mut bounds = vec![None];
    for (node, data, rect) in accessibility::list(state) {
        lines.push(renamed(&format!("{node:?} {data:?}"), "#", id));
        bounds.push(rect);
    }
    let lines = lines.iter().map(|line| side.name(line)).collect();
    (lines, bounds)
}

/// Lays a document out, and again at later times until nothing in it moves.
/// Returns the time that it has then.
fn settle(side: &mut Side<'_>, frame: &FrameInput<'static>) -> FrameInput<'static> {
    let mut frame = frame.clone();
    side.engine.update_layout(&frame).unwrap();
    side.follow_timelines(&frame);
    let engine = &mut side.engine;
    // What inherits a value starts once that has arrived.
    for _ in 0..200 {
        if !engine.has_running_animations() {
            return frame;
        }
        frame.tick.vsync += Duration::from_secs(1);
        engine.update_layout(&frame).unwrap();
    }
    panic!("transitions without an end")
}

/// The frame a while after another.
fn later(frame: &FrameInput<'static>) -> FrameInput<'static> {
    let mut frame = frame.clone();
    frame.tick.vsync += Duration::from_secs(300);
    frame
}

/// Runs edits on a document and compares each frame from the op `from` on with
/// a new document. Sets `at` to the op it is at.
fn run(
    pack: &Pack,
    ops: &[Op],
    from: usize,
    at: &mut usize,
    paths: &mut Paths,
) -> Result<(), Failure> {
    let mut edited = Side::new(pack);
    if ops.contains(&Op::TextThreads) {
        edited.engine = edited.engine.with_text_parts(150);
    }
    let mut model = Model::new();
    edited.adopt(DOCUMENT, &[0, 1]);
    let mut cache = ProjectionCache::default();
    let mut history = History::default();
    // Reads come from the edits, so that a reduced list reads the same.
    let mut random = Random(0x9e37_79b9);
    for (index, op) in ops.iter().enumerate() {
        *at = index;
        if !model.apply(op, &mut edited) {
            continue;
        }
        if let Op::Insert(_, node, _) = op {
            history.put.push(*node);
        }
        let frame = model.input();
        let mut send = |model: &mut Model, edited: &mut Side<'_>| {
            history.flushed(model);
            for (slot, nodes) in model.assign() {
                edited.assign(slot, &nodes);
            }
            edited.flush();
        };
        match op {
            Op::ReadStyle(name) if model.element(*name).is_some() => {
                send(&mut model, &mut edited);
                let query = Query::ComputedStyle {
                    node: edited.id(*name),
                    pseudo: None,
                    property: "color",
                };
                edited.engine.query(&frame, query).unwrap();
            }
            Op::ReadBox(name) if model.element(*name).is_some() => {
                send(&mut model, &mut edited);
                let query = Query::BoundingRect(edited.id(*name));
                edited.engine.query(&frame, query).unwrap();
                history.laid_out(&model, &mut edited, &frame);
            }
            Op::Select(selector) => {
                send(&mut model, &mut edited);
                let query = Query::Selector {
                    scope: edited.id(DOCUMENT),
                    selector,
                    mode: SelectMode::All,
                };
                edited.engine.query(&frame, query).unwrap();
            }
            &Op::Frame(paints, accessible) => {
                send(&mut model, &mut edited);
                let frame = settle(&mut edited, &frame);
                model.now = frame.tick.vsync - model.start;
                let start = history.laid_out(&model, &mut edited, &frame);
                if index < from {
                    if paints {
                        paint(&edited.engine, &mut cache);
                    }
                    if accessible {
                        edited.client.update(&mut edited.engine);
                    }
                    continue;
                }
                let caches = (&mut cache, paints, accessible);
                compare(
                    pack,
                    &mut model,
                    &mut edited,
                    (&start, &mut history.left),
                    caches,
                    &mut random,
                    paths,
                )?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn compare<'a>(
    pack: &'a Pack,
    model: &mut Model,
    edited: &mut Side<'a>,
    (start, left): (&Bars, &mut Left),
    (cache, paints, accessibility): (&mut ProjectionCache, bool, bool),
    random: &mut Random,
    paths: &mut Paths,
) -> Result<(), Failure> {
    let frame = model.input();
    let build = |start: &Bars| {
        let mut built = Side::new(pack);
        model.build(&mut built);
        built.flush();
        let ids = &built.ids;
        built.engine.start_with_scrollbars(
            start
                .iter()
                .map(|(place, &(kind, axes))| (NodeId::from_raw(ids[&place.0]), kind, axes)),
        );
        settle(&mut built, &frame);
        built
    };
    let mut built = build(start);
    if start.is_empty() {
        overflows(edited, &built, (start, left), model, &frame)?;
    } else {
        let plain = build(&Bars::new());
        overflows(edited, &plain, (start, left), model, &frame)?;
        paths.kept_bars += usize::from(bars(edited) != bars(&plain));
    }
    // A scroller that a layout left as it was can have a scrollbar with nothing
    // to scroll since its own last one, which started without it.
    let (own, new) = (bars(edited), bars(&built));
    let mut other = own.keys().chain(new.keys());
    if other.any(|place| own.get(place) != new.get(place) && left.contains_key(place)) {
        paths.other_bars += 1;
        return Ok(());
    }
    if own != new {
        let mut start = start.clone();
        start.retain(|place, _| own.get(place) == new.get(place));
        let again = build(&start);
        if bars(&again) == own {
            built = again;
        }
    }
    // A new document first lays containers out without what is in them, which can
    // take away a scrollbar that the content would keep. `overflows` found both
    // right for their sizes.
    if model.has_containers() && bars(edited) != bars(&built) {
        paths.other_bars += 1;
        return Ok(());
    }
    // Scrolling is state that no edit describes, since a layout can limit it.
    // A box generated for an element that scrolls can report for it too, with
    // no offset, so those go first.
    let mut scrollers = edited.engine.scroll_offsets();
    scrollers.sort_by_key(|scroller| scroller.offset != Point::default());
    for scroller in scrollers {
        if let Some(name) = edited.names.get(&scroller.owner.raw())
            && let Some(&id) = built.ids.get(name)
        {
            let Point { x, y } = scroller.offset;
            let edits = &mut built.edits;
            edits.record(Opcode::ScrollTo, id, x.to_bits(), y.to_bits());
        }
    }
    built.flush();
    // Neither has moved for longer than the other took to settle.
    let frame = settle(&mut built, &later(&frame));
    edited.engine.update_layout(&frame).unwrap();
    model.now = frame.tick.vsync - model.start;

    let counts = edited.engine.layout_counts();
    paths.frames += 1;
    paths.spliced += counts.stacks_spliced;
    paths.segmented += counts.stacks_segmented;
    let total = edited.engine.snapshot().0.nodes.len() as u64;
    paths.partial += usize::from(counts.boxes_visited * 2 < total);

    let all = model.all();
    let elements: Vec<(u32, bool)> = all
        .iter()
        .filter_map(|&name| match model.nodes[&name].kind {
            Kind::Element(tag) => Some((name, matches!(tag, "input" | "textarea"))),
            _ => None,
        })
        .collect();
    // A stack that has segments keeps them for longer than a new one gets
    // them, and their places round differently.
    // The rows of a table are one stack where the row groups have no box.
    let rows_in = |name: &u32| {
        let rows = model.nodes[name].children.iter();
        rows.filter(|name| matches!(model.nodes[name].kind, Kind::Element("tr")))
            .count()
    };
    let limit = if model.nodes.values().any(|node| {
        let rows: usize = node.children.iter().map(rows_in).sum();
        node.children.len() + node.assigned.len() + rows >= 64
    }) {
        1.0 / 32.0
    } else {
        0.0
    };
    let mut sides = [&mut *edited, &mut built];
    let mut check = |kind, limit, of: &mut dyn FnMut(&mut Side<'a>) -> Vec<String>| {
        let [a, b] = sides.each_mut().map(|side| of(side));
        differs(kind, &a, &b, limit)
    };
    check("timelines", limit, &mut |side| side.timelines(&frame))?;
    check("styles", limit, &mut |side| styles(side, &frame, &elements))?;
    let scopes = [DOCUMENT, random.pick(&all), random.pick(&all)].map(|name| {
        match model.nodes[&name].kind {
            Kind::Text(_) => super::BODY,
            _ => name,
        }
    });
    let selectors: Vec<_> = (0..6).map(|_| selector(random)).collect();
    check("selectors", 0.0, &mut |side| {
        selected(side, &frame, &scopes, &selectors)
    })?;
    check("fragments", limit, &mut |side| fragments(side))?;
    let metrics = if limit > 0.0 { 1.0 } else { 0.0 };
    check("boxes", metrics, &mut |side| {
        boxes(side, &frame, model, &all)
    })?;
    if paints {
        let kept = paint(&edited.engine, cache);
        let built_items = cache.counts().display_items_rebuilt as usize;
        paths.repainted += usize::from(built_items < kept.display_list.len());
        let fresh = paint(&edited.engine, &mut ProjectionCache::default());
        if kept.display_list != fresh.display_list
            || kept.property_trees != fresh.property_trees
            || kept.hit_test.regions != fresh.hit_test.regions
        {
            let lines = |frame: &Frame| {
                let list = frame.display_list.iter().map(|item| format!("{item:?}"));
                let regions = frame.hit_test.regions.iter();
                list.chain(regions.map(|region| format!("{region:?}")))
                    .chain([format!("{:?}", frame.property_trees)])
                    .collect::<Vec<_>>()
            };
            differs("kept paint", &lines(&kept), &lines(&fresh), 0.0)?;
        }
        let other = paint(&built.engine, &mut ProjectionCache::default());
        let [items, regions] = picture(edited, &kept, model.size);
        let [built_items, built_regions] = picture(&built, &other, model.size);
        differs("items", &items, &built_items, limit)?;
        differs("regions", &regions, &built_regions, limit)?;
        let points: Vec<_> = (0..12)
            .map(|_| Point {
                x: random.below(model.size.width as usize) as f32 + 0.3,
                y: random.below(model.size.height as usize) as f32 + 0.3,
            })
            .collect();
        differs(
            "hits",
            &hits(edited, &kept, &points),
            &hits(&built, &other, &points),
            limit,
        )?;
    }
    if accessibility {
        let patches = edited.client.patches;
        edited.client.update(&mut edited.engine);
        paths.patched += edited.client.patches - patches;
        built.client.update(&mut built.engine);
        let ((a, at), (b, expected)) = (accessible(edited), accessible(&built));
        // The rounding can leave a field a tiny way to scroll.
        let rounded = |lines: &[String]| {
            let mut lines = lines.to_vec();
            for line in lines.iter_mut().filter(|_| limit > 0.0) {
                for action in SCROLLS {
                    *line = line.replace(&format!("{action}, "), "");
                }
            }
            lines
        };
        differs("accessibility", &rounded(&a), &rounded(&b), limit)?;
        let limit = limit.max(1e-4);
        for ((node, at), expected) in a.iter().zip(at).zip(expected) {
            if !accessibility::near(at, expected, limit) {
                let text = format!("{node}\n  edited {at:?}\n  built  {expected:?}");
                return Err(Failure("accessible bounds", text));
            }
        }
    }
    Ok(())
}

fn compound(random: &mut Random) -> String {
    let mut text = random.pick(&COMPOUNDS).to_owned();
    if random.below(4) == 0 {
        let more = random.pick(&COMPOUNDS);
        // A tag comes first.
        if more.starts_with(|c: char| c.is_ascii_lowercase()) {
            if !text.starts_with(|c: char| c.is_ascii_lowercase()) {
                text = format!("{more}{text}");
            }
        } else {
            text += more;
        }
    }
    text
}

fn selector(random: &mut Random) -> String {
    let mut text = compound(random);
    while random.below(5) < 2 {
        text += random.pick(&[" ", " ", " > ", " + ", " ~ "]);
        text += &compound(random);
    }
    text
}

/// Makes up edits, following their effect in a model of its own.
struct Author<'a> {
    random: Random,
    model: Model,
    /// Takes the records of the model's edits, which nobody reads.
    side: Side<'a>,
    ops: Vec<Op>,
    next: u32,
    /// A child list long enough for segments, which many edits go to.
    stack: Option<u32>,
    /// Whether to put what is in `MIXED` in many places, and to edit the
    /// elements at the top.
    mixed: bool,
    /// Whether most edits are of `COLORS`.
    colors: bool,
    /// Whether most edits are of `CONTAINERS`, and most rules ask one.
    containers: bool,
    /// Whether most styles are those of floats and what is around them.
    floats: bool,
    /// Whether most styles are those of grids in each other.
    grids: bool,
    /// Whether the page is full of lists.
    lists: bool,
    /// Whether many rules are for first letters.
    letters: bool,
    /// Whether most styles are those of `LIMITS`.
    limits: bool,
    /// Whether most of the page is text with styles from `TEXTS`.
    texts: bool,
    top_layer: bool,
    /// Whether most of the page has styles from `LINES`.
    lines: bool,
    /// Whether most styles are those of anchors and what is beside them.
    anchors: bool,
    /// Whether the page has tables with many rows, which most edits go to.
    tables: bool,
    /// Whether some edits go to most of a list at once.
    many: bool,
    /// Whether the page has some of everything.
    joined: bool,
    /// Whether the page has inputs whose parts are in shadow trees.
    controls: bool,
    /// Whether it has subgrids, anchors, masks and a top layer as well.
    seams: bool,
    /// Whether the page has selects, and fields with suggestions.
    selects: bool,
    /// Whether most styles tie animations to a scroll.
    timelines: bool,
}

/// What the pages and the edits have the most of.
#[derive(Clone, Copy, PartialEq)]
enum Most {
    Usual,
    Mixed,
    Colors,
    Containers,
    Floats,
    Grids,
    Letters,
    Limits,
    Lists,
    Texts,
    TopLayer,
    Lines,
    Anchors,
    Tables,
    Joined,
    Controls,
    Seams,
    Selects,
    Timelines,
    Many,
}

impl Author<'_> {
    fn push(&mut self, op: Op) {
        if self.model.apply(&op, &mut self.side) {
            self.ops.push(op);
        }
    }

    fn name(&mut self) -> u32 {
        self.next += 1;
        self.next
    }

    /// A connected node that can have children.
    fn parent(&mut self) -> u32 {
        if let Some(stack) = self.stack
            && self.model.nodes.contains_key(&stack)
            && self.model.connected(stack)
            && self.random.below(2) == 0
        {
            return stack;
        }
        let mut parents = self.model.all();
        parents.retain(|name| *name != super::HTML && self.model.nodes[name].holds_children());
        self.random.pick(&parents)
    }

    fn element(&mut self) -> u32 {
        let mut elements = self.model.all();
        elements.retain(|name| matches!(self.model.nodes[name].kind, Kind::Element(_)));
        self.random.pick(&elements)
    }

    /// A child of a parent to insert before, or none.
    fn before(&mut self, parent: u32) -> u32 {
        let children = &self.model.nodes[&parent].children;
        let at = self.random.below(children.len() + 1);
        children.get(at).copied().unwrap_or(0)
    }

    fn classes(&mut self) -> String {
        (0..self.random.below(4))
            .map(|_| self.random.pick(&CLASSES))
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn words(&mut self) -> String {
        match self.random.below(8) {
            0 => String::new(),
            1 => " ".into(),
            2 => "a".into(),
            _ => {
                let words = 1 + self.random.below(if self.texts { 25 } else { 9 });
                let mut text = sentence(self.random.below(100), words);
                if self.texts && self.random.below(2) == 0 {
                    let space = self.random.pick(&["\t", " \t", "\t\t", "\n"]);
                    text = text.replacen(' ', space, 1 + self.random.below(4));
                }
                if self.texts && self.random.below(3) == 0 {
                    text = text.replace('e', "e\u{ad}");
                }
                if self.texts && self.random.below(4) == 0 {
                    text = text.replace('o', "漢");
                }
                for _ in 0..if self.texts { self.random.below(4) } else { 0 } {
                    let space = self.random.pick(&[" ", " ", ""]);
                    text = format!("{text}{space}{}", self.random.pick(&LONG_WORDS));
                }
                text
            }
        }
    }

    fn declarations(&mut self) -> Vec<Declaration> {
        let mut declarations: Vec<_> = (0..=self.random.below(3))
            .map(|_| self.declaration())
            .collect();
        // Apart from each other these seldom come to a box with an anchor.
        let anchored = self.anchors || self.seams && self.random.below(3) == 0;
        if anchored && self.random.below(3) != 0 {
            let name = self.random.pick(&["--a", "--a", "--b"]);
            if self.random.below(2) == 0 {
                declarations.push(("anchor-name", name));
            } else {
                let position = self.random.pick(&["absolute", "absolute", "fixed"]);
                declarations.extend([("position", position), ("position-anchor", name)]);
                declarations.push(self.random.pick(&BESIDE));
            }
        }
        declarations
    }

    fn declaration(&mut self) -> Declaration {
        if self.seams && self.random.below(2) == 0 {
            // Boxes in each other with the sizes of the others would have huge text.
            let letters = &LETTERS[..6];
            let lists = [
                &SEAMS[..],
                &SEAMS,
                &GRIDS,
                &ANCHORS,
                &LINES,
                &LIMITS,
                letters,
            ];
            let list = self.random.pick(&lists);
            self.random.pick(list)
        } else if self.joined && self.random.below(5) != 0 {
            let lists = [&JOINED[..], &JOINED, &MIXED, &CONTAINERS, &FLOATS, &TEXTS];
            let list = self.random.pick(&lists);
            self.random.pick(list)
        } else if self.mixed && self.random.below(3) != 0 {
            self.random.pick(&MIXED)
        } else if self.containers && self.random.below(3) != 0 {
            self.random.pick(&CONTAINERS)
        } else if self.floats && self.random.below(3) != 0 {
            self.random.pick(&FLOATS)
        } else if self.grids && self.random.below(3) != 0 {
            self.random.pick(&GRIDS)
        } else if self.limits && self.random.below(3) != 0 {
            self.random.pick(&LIMITS)
        } else if self.letters && self.random.below(3) != 0 {
            self.random.pick(&LETTERS)
        } else if self.lists && self.random.below(3) != 0 {
            self.random.pick(&LISTS)
        } else if self.anchors && self.random.below(3) != 0 {
            self.random.pick(&ANCHORS)
        } else if self.tables && self.random.below(3) != 0 {
            self.random.pick(&TABLES)
        } else if self.texts && self.random.below(3) != 0 {
            self.random.pick(&TEXTS)
        } else if self.timelines && self.random.below(4) != 0 {
            self.random.pick(&TIMELINES)
        } else if self.lines && self.random.below(4) != 0 {
            self.random.pick(&LINES)
        } else {
            self.random.pick(&DECLARATIONS)
        }
    }

    fn rule(&mut self) -> (&'static str, String, Vec<Declaration>) {
        let random = &mut self.random;
        if self.timelines && random.below(6) == 0 {
            let (rule, selector, declaration) = random.pick(&KEYFRAMES);
            return (rule, selector.into(), vec![declaration]);
        }
        if self.joined && random.below(8) == 0 {
            let name = random.pick(&["@counter-style own", "@counter-style other"]);
            return ("", name.into(), random.pick(&STYLES).to_vec());
        }
        let within = match random.below(12) {
            0 => "@media (min-width: 600px)",
            1 => "@media (max-height: 400px)",
            2 => "@layer one",
            _ if self.joined && random.below(2) == 0 => random.pick(&AROUND),
            _ if (self.containers || self.joined) && random.below(3) != 0 => random.pick(&QUERIES),
            _ => "",
        };
        let mut selector = selector(random);
        let mut declarations = self.declarations();
        let has_letter =
            self.letters && self.random.below(3) != 0 || self.seams && self.random.below(4) == 0;
        if has_letter {
            selector += "::first-letter";
        } else if self.lists && self.random.below(3) == 0 {
            selector += "::marker";
            if self.random.below(2) == 0 {
                declarations.push(("content", self.random.pick(&MARKER_CONTENTS)));
            }
        } else if self.random.below(5) == 0 {
            let pseudo = self.random.pick(&PSEUDOS);
            selector += pseudo;
            if matches!(pseudo, "::before" | "::after") {
                let content = if self.joined && self.random.below(2) == 0 {
                    self.random.pick(&COUNTERS)
                } else {
                    self.random.pick(&["'gen '", "''", "'x'", "attr(title)"])
                };
                declarations.push(("content", content));
            }
        }
        (within, selector, declarations)
    }

    fn create(&mut self) -> u32 {
        let name = self.name();
        if self.random.below(4) == 0 {
            let words = self.words();
            self.push(Op::Text(name, words));
            return name;
        }
        let tag = if self.mixed && self.random.below(3) == 0 {
            self.random.pick(&MIXED_TAGS)
        } else if self.texts && self.random.below(2) == 0 {
            self.random.pick(&TEXT_TAGS)
        } else if self.lists && self.random.below(4) != 0 {
            self.random.pick(&LIST_TAGS)
        } else if self.lines && self.random.below(4) != 0 {
            self.random.pick(&LINE_TAGS)
        } else {
            self.random.pick(&TAGS)
        };
        self.push(Op::Element(name, tag));
        if self.random.below(3) != 0 {
            let classes = self.classes();
            self.push(Op::Attribute(name, "class", Some(classes)));
        }
        if self.texts && self.random.below(3) == 0 {
            let language = self.random.pick(&["en", "en", "en-GB", "nb", "nn", "fi"]);
            self.push(Op::Attribute(name, "lang", Some(language.into())));
        }
        let text = match tag {
            "style" => {
                let (within, selector, declarations) = self.rule();
                Some(css(within, &selector, &declarations))
            }
            "input" | "textarea" => {
                if self.random.below(2) == 0 {
                    let words = self.words();
                    self.push(Op::Attribute(name, "placeholder", Some(words)));
                }
                None
            }
            "audio" => {
                self.push(Op::Attribute(name, "controls", Some(String::new())));
                None
            }
            "canvas" | "video" => {
                let width = self.random.pick(&["20", "90", "400"]);
                self.push(Op::Attribute(name, "width", Some(width.into())));
                None
            }
            "br" => None,
            "slot" => {
                if self.random.below(3) == 0 {
                    self.push(Op::Attribute(name, "name", Some("s".into())));
                }
                None
            }
            _ => (self.random.below(3) == 0).then(|| self.words()),
        };
        if let Some(text) = text {
            let inside = self.name();
            self.push(Op::Text(inside, text));
            self.push(Op::Insert(name, inside, 0));
        }
        name
    }

    /// Makes a box with something in it that takes several elements or styles.
    fn block(&mut self) -> u32 {
        if self.seams && self.random.below(2) == 0 {
            return if self.random.below(2) == 0 {
                self.subgrid()
            } else {
                self.anchored()
            };
        }
        match self.random.below(3) {
            0 => self.details(),
            1 => {
                let table = self.element_in(0, "table");
                let caption = self.element_in(table, "caption");
                self.words_in(caption);
                for _ in 0..=self.random.below(2) {
                    let row = self.element_in(table, "tr");
                    for _ in 0..=self.random.below(2) {
                        let cell = self.element_in(row, "td");
                        self.words_in(cell);
                    }
                }
                table
            }
            _ => {
                let clamped = self.element_in(0, "div");
                self.clamp(clamped);
                for _ in 0..=self.random.below(3) {
                    if self.random.below(3) == 0 {
                        let float = self.element_in(clamped, "div");
                        let side = self.random.pick(&["left", "right"]);
                        self.push(Op::Style(float, "float", side));
                        self.words_in(float);
                    }
                    let tag = self.random.pick(&["div", "p", "span"]);
                    let inside = self.element_in(clamped, tag);
                    self.words_in(inside);
                }
                clamped
            }
        }
    }

    /// A grid whose items take its tracks.
    fn subgrid(&mut self) -> u32 {
        let grid = self.element_in(0, "div");
        self.push(Op::Style(grid, "display", "grid"));
        let columns = ["auto 1fr 50px", "repeat(3, auto)", "1fr 2fr", "30% auto"];
        let columns = self.random.pick(&columns);
        self.push(Op::Style(grid, "grid-template-columns", columns));
        for _ in 0..=self.random.below(3) {
            let item = self.element_in(grid, "div");
            self.push(Op::Style(item, "display", "grid"));
            let spans = self.random.pick(&["span 2", "1 / -1", "span 3"]);
            self.push(Op::Style(item, "grid-column", spans));
            let axes = ["grid-template-columns", "grid-template-rows"];
            let axis = self.random.pick(&axes);
            self.push(Op::Style(item, axis, "subgrid"));
            for _ in 0..=self.random.below(3) {
                let cell = self.element_in(item, "div");
                match self.random.below(5) {
                    0 => self.clamp(cell),
                    1 => {
                        let float = self.element_in(cell, "div");
                        self.push(Op::Style(float, "float", "left"));
                        self.words_in(float);
                    }
                    2 => self.push(Op::Style(cell, "container-type", "inline-size")),
                    _ => {}
                }
                self.words_in(cell);
            }
        }
        grid
    }

    /// A box with an anchor in it, and one or two boxes beside that.
    fn anchored(&mut self) -> u32 {
        let around = self.element_in(0, "div");
        if self.random.below(3) != 0 {
            self.push(Op::Style(around, "position", "relative"));
        }
        if self.random.below(3) == 0 {
            self.push(Op::Style(around, "overflow", "auto"));
            self.push(Op::Style(around, "height", "60px"));
        }
        self.words_in(around);
        let tag = self.random.pick(&["div", "span", "button"]);
        let anchor = self.element_in(around, tag);
        self.words_in(anchor);
        if self.random.below(3) == 0 {
            self.push(Op::Style(anchor, "float", "right"));
        }
        self.push(Op::Style(anchor, "anchor-name", "--a"));
        for _ in 0..=self.random.below(2) {
            let beside = self.element_in(around, "div");
            self.words_in(beside);
            let position = self.random.pick(&["absolute", "fixed"]);
            self.push(Op::Style(beside, "position", position));
            self.push(Op::Style(beside, "position-anchor", "--a"));
            let (property, value) = self.random.pick(&BESIDE);
            self.push(Op::Style(beside, property, value));
        }
        around
    }

    fn element_in(&mut self, parent: u32, tag: &'static str) -> u32 {
        let name = self.name();
        self.push(Op::Element(name, tag));
        if self.random.below(2) == 0 {
            let classes = self.classes();
            self.push(Op::Attribute(name, "class", Some(classes)));
        }
        if parent != 0 {
            self.push(Op::Insert(parent, name, 0));
        }
        name
    }

    fn words_in(&mut self, parent: u32) {
        let (name, words) = (self.name(), self.words());
        self.push(Op::Text(name, words));
        self.push(Op::Insert(parent, name, 0));
    }

    fn clamp(&mut self, name: u32) {
        let lines = self.random.pick(&["1", "2", "3", "5"]);
        for (property, value) in [
            ("display", "-webkit-box"),
            ("-webkit-box-orient", "vertical"),
            ("-webkit-line-clamp", lines),
            ("overflow", "hidden"),
        ] {
            self.push(Op::Style(name, property, value));
        }
    }

    /// Makes what vellium-dom makes of `<details>`.
    fn details(&mut self) -> u32 {
        let details = self.element_in(0, "details");
        let shadow = self.name();
        self.push(Op::Shadow(shadow, details));
        let set = |author: &mut Self, name, key, value: &str| {
            author.push(Op::Attribute(name, key, Some(value.into())));
        };
        let head = self.name();
        self.push(Op::Element(head, "slot"));
        set(self, head, "name", "summary");
        self.push(Op::Insert(shadow, head, 0));
        let content = self.name();
        self.push(Op::Element(content, "slot"));
        set(self, content, "part", "-vellium-details-content");
        set(self, content, "hidden", "");
        self.push(Op::Insert(shadow, content, 0));
        let summary = self.element_in(details, "summary");
        set(self, summary, "slot", "summary");
        self.words_in(summary);
        self.words_in(details);
        let inside = self.create();
        self.push(Op::Insert(details, inside, 0));
        if self.random.below(2) == 0 {
            self.toggle(details);
        }
        details
    }

    /// Makes what vellium-dom makes of a date, color or file input.
    fn control(&mut self) -> u32 {
        let kind = self.random.pick(&["date", "color", "file"]);
        let input = self.element_in(0, "input");
        self.push(Op::Attribute(input, "type", Some(kind.into())));
        let shadow = self.name();
        self.push(Op::Shadow(shadow, input));
        let part = |author: &mut Self, parent, tag, part: &str| {
            let name = author.name();
            author.push(Op::Element(name, tag));
            author.push(Op::Attribute(name, "part", Some(part.into())));
            author.push(Op::Insert(parent, name, 0));
            name
        };
        match kind {
            "color" => {
                let wrapper = part(self, shadow, "div", "-webkit-color-swatch-wrapper");
                let swatch = part(self, wrapper, "div", "-webkit-color-swatch");
                self.push(Op::Style(swatch, "background-color", "#ff8000"));
            }
            "file" => {
                let holder = part(self, shadow, "div", "-vellium-file");
                part(self, holder, "div", "-vellium-file-space");
                let button = part(self, holder, "button", "-webkit-file-upload-button");
                self.words_in(button);
                let name = part(self, holder, "span", "-vellium-file-name");
                self.words_in(name);
            }
            _ => {
                let container = part(self, shadow, "div", "-vellium-datetime-container");
                let edit = part(self, container, "div", "-webkit-datetime-edit");
                let wrapper = part(self, edit, "div", "-webkit-datetime-edit-fields-wrapper");
                let sizer = part(self, edit, "div", "-vellium-datetime-sizer");
                for name in ["month", "text", "year"] {
                    let full = match name {
                        "text" => "-webkit-datetime-edit-text".to_owned(),
                        name => format!("-webkit-datetime-edit-{name}-field"),
                    };
                    let field = part(self, wrapper, "span", &full);
                    if name != "text" {
                        self.push(Op::Attribute(field, "role", Some("spinbutton".into())));
                    }
                    self.words_in(field);
                    let widest = part(self, sizer, "span", "-vellium-datetime-field");
                    let text = self.name();
                    self.push(Op::Text(text, "yyyy\n275760".into()));
                    self.push(Op::Insert(widest, text, 0));
                }
                part(self, container, "div", "-webkit-calendar-picker-indicator");
            }
        }
        input
    }

    /// What the user, a script or the page does to such an input.
    fn control_edit(&mut self) {
        let is_input =
            |author: &Self, name| matches!(author.model.nodes[&name].kind, Kind::Element("input"));
        let mut inputs = self.model.all();
        inputs.retain(|&name| is_input(self, name) && self.model.nodes[&name].shadow.is_some());
        if inputs.is_empty() || self.random.below(8) == 0 {
            let (control, parent) = (self.control(), self.parent());
            let before = self.before(parent);
            self.push(Op::Insert(parent, control, before));
            return;
        }
        let input = self.random.pick(&inputs);
        let shadow = self.model.nodes[&input].shadow.expect("a shadow tree");
        let parts = self.model.below(shadow);
        let of = |author: &Self, wanted: fn(&Kind) -> bool| -> Vec<u32> {
            let nodes = &author.model.nodes;
            parts
                .iter()
                .copied()
                .filter(|name| wanted(&nodes[name].kind))
                .collect()
        };
        let texts = of(self, |kind| matches!(kind, Kind::Text(_)));
        let elements = of(self, |kind| matches!(kind, Kind::Element(_)));
        match self.random.below(8) {
            0..=2 if !texts.is_empty() => {
                let (text, words) = (self.random.pick(&texts), self.words());
                self.push(Op::SetText(text, words.clone()));
                // A new file or date comes with its value.
                self.push(Op::Value(input, words));
            }
            3 if !elements.is_empty() => {
                let (part, on) = (self.random.pick(&elements), self.random.below(2) == 0);
                self.push(Op::State(part, on, ElementState::FOCUS));
            }
            4 if !elements.is_empty() => {
                let part = self.random.pick(&elements);
                let value = self.random.pick(&["hidden", "", "visible"]);
                self.push(Op::Style(part, "visibility", value));
            }
            5 => {
                let on = self.random.below(2) == 0;
                self.push(Op::State(input, on, ElementState::DISABLED));
            }
            6 => {
                // Another type takes the parts away and leaves the tree.
                let kind = self.random.pick(&["text", "date", "color", "file"]);
                self.push(Op::Attribute(input, "type", Some(kind.into())));
                // Another value than before, which puts the caret at its end.
                let value = format!("{} {kind}", self.ops.len());
                self.push(Op::Value(input, value));
                if let Some(&first) = self.model.nodes[&shadow].children.first() {
                    self.push(Op::Remove(first));
                }
            }
            _ => {
                let (name, value) = self.declaration();
                self.push(Op::Style(input, name, value));
            }
        }
    }

    /// A select with options, some of them in a group, or a field with suggestions.
    fn select(&mut self) -> u32 {
        if self.random.below(4) == 0 {
            let input = self.element_in(0, "input");
            self.push(Op::Attribute(input, "list", Some("words".into())));
            return input;
        }
        let select = self.element_in(0, "select");
        match self.random.below(6) {
            0 | 1 => self.push(Op::Attribute(select, "size", Some("3".into()))),
            2 => self.push(Op::Attribute(select, "multiple", Some(String::new()))),
            _ => {}
        }
        for _ in 0..=self.random.below(4) {
            self.option(select);
        }
        if self.random.below(2) == 0 {
            let group = self.element_in(select, "optgroup");
            self.push(Op::Attribute(group, "label", Some("A group".into())));
            self.option(group);
        }
        if self.random.below(4) == 0 {
            self.element_in(select, "hr");
        }
        select
    }

    fn option(&mut self, parent: u32) {
        let option = self.element_in(parent, "option");
        self.words_in(option);
    }

    /// What the user, a script or the page does to a select or its options.
    fn select_edit(&mut self) {
        let all = self.model.all();
        let of = |author: &Self, tags: &[&str]| -> Vec<u32> {
            let is = |name: &&u32| matches!(author.model.nodes[name].kind, Kind::Element(tag) if tags.contains(&tag));
            all.iter().filter(is).copied().collect()
        };
        let selects = of(self, &["select", "input"]);
        let options = of(self, &["option", "optgroup"]);
        if selects.is_empty() || options.is_empty() || self.random.below(8) == 0 {
            let (select, parent) = (self.select(), self.parent());
            let before = self.before(parent);
            self.push(Op::Insert(parent, select, before));
            return;
        }
        let (select, option) = (self.random.pick(&selects), self.random.pick(&options));
        let on = self.random.below(2) == 0;
        match self.random.below(10) {
            0 => self.push(Op::State(option, on, ElementState::SELECTED)),
            1 => {
                let either = self.random.pick(&[select, option]);
                self.push(Op::State(either, on, ElementState::DISABLED));
            }
            2 => {
                let label = self.random.pick(&["", "Label", "A longer label than all"]);
                let label = on.then(|| label.to_owned());
                self.push(Op::Attribute(option, "label", label));
            }
            3 => {
                let either = [
                    ("size", "1"),
                    ("size", "2"),
                    ("size", "5"),
                    ("multiple", ""),
                ];
                let (name, value) = self.random.pick(&either);
                self.push(Op::Attribute(select, name, on.then(|| value.to_owned())));
            }
            4 => self.push(Op::Attribute(
                select,
                "list",
                on.then(|| "words".to_owned()),
            )),
            5 => {
                let open = self.random.pick(&[select, option]);
                self.push(Op::State(open, on, ElementState::OPEN));
            }
            6 => {
                let state = self
                    .random
                    .pick(&[ElementState::HOVER, ElementState::FOCUS]);
                self.push(Op::State(select, on, state));
            }
            7 => self.option(select),
            8 => {
                let (name, value) = self.random.pick(&[
                    ("width", "30px"),
                    ("width", "auto"),
                    ("text-transform", "uppercase"),
                    ("text-transform", "none"),
                    ("color-scheme", "dark"),
                    ("color-scheme", "light"),
                    ("direction", "rtl"),
                    ("font-size", "40px"),
                    ("appearance", "none"),
                    ("appearance", "auto"),
                    ("padding", "3px 9px"),
                ]);
                self.push(Op::Style(select, name, value));
            }
            _ => {
                let (name, value) = self.declaration();
                self.push(Op::Style(option, name, value));
            }
        }
    }

    /// Opens or closes a `<details>`.
    fn toggle(&mut self, details: u32) {
        let node = &self.model.nodes[&details];
        let open = node.attribute("open").is_some();
        let shadow = node.shadow.map(|shadow| &self.model.nodes[&shadow]);
        let mut slots = shadow.into_iter().flat_map(|shadow| &shadow.children);
        let is_content = |name: &&u32| self.model.nodes[*name].attribute("part").is_some();
        let content = slots.find(is_content).copied();
        self.push(Op::Attribute(details, "open", (!open).then(String::new)));
        if let Some(content) = content {
            self.push(Op::Attribute(content, "hidden", open.then(String::new)));
        }
    }

    /// An edit that meets what several features keep.
    fn joined_edit(&mut self) {
        match self.random.below(8) {
            0 => {
                let (block, parent) = (self.block(), self.parent());
                let before = self.before(parent);
                self.push(Op::Insert(parent, block, before));
            }
            1 => {
                let mut details = self.model.all();
                details
                    .retain(|name| matches!(self.model.nodes[name].kind, Kind::Element("details")));
                if !details.is_empty() {
                    let details = self.random.pick(&details);
                    self.toggle(details);
                }
            }
            2 => {
                let dark = !self.model.dark;
                self.push(Op::Dark(dark));
            }
            3 | 4 => {
                let width = 180.0 + self.random.below(500) as f32;
                let height = self.random.pick(&[300.0, 480.0, 410.0]);
                self.push(Op::Resize(width, height));
            }
            5 => {
                let element = self.element();
                self.clamp(element);
            }
            6 => {
                let element = self.element();
                self.push(Op::ReadBox(element));
            }
            _ => self.sheet_rule(),
        }
    }

    fn sheet_rule(&mut self) {
        let sheet = self.random.below(SHEETS);
        let (within, mut selector, declarations) = self.rule();
        if sheet == SHEETS - 1 && self.random.below(2) == 0 {
            selector = self.random.pick(&SHADOW_SELECTORS).into();
        }
        let index = self.random.below(self.model.sheets[sheet].len() + 1);
        self.push(Op::Rule(sheet, index, within, selector, declarations));
    }

    fn shadow(&mut self) {
        let (name, host) = (self.name(), self.element());
        self.push(Op::Shadow(name, host));
        if !self.model.nodes.contains_key(&name) {
            return;
        }
        let sheets = [vec![2], vec![0, 2], vec![2, 1], vec![]];
        let sheets = sheets[self.random.below(4)].clone();
        self.push(Op::Adopt(name, sheets));
        for _ in 0..=self.random.below(3) {
            let node = self.create();
            self.push(Op::Insert(name, node, 0));
        }
        let slot = self.name();
        self.push(Op::Element(slot, "slot"));
        let mut parents = self.model.below(name);
        parents.retain(|name| self.model.nodes[name].holds_children());
        let parent = self.random.pick(&parents);
        self.push(Op::Insert(parent, slot, 0));
    }

    /// Makes a page. Many rules restyle or rebuild most of it in every edit,
    /// so some pages have few.
    fn page(&mut self, few_rules: bool, long: bool) {
        let rules = if few_rules {
            self.random.below(3)
        } else {
            3 + self.random.below(12)
        };
        for _ in 0..rules {
            self.sheet_rule();
        }
        if long {
            let stack = self.name();
            self.push(Op::Element(stack, "div"));
            self.push(Op::Insert(super::BODY, stack, 0));
            self.stack = Some(stack);
            for _ in 0..120 + self.random.below(60) {
                let (block, text) = (self.name(), self.name());
                self.push(Op::Element(block, "div"));
                if self.random.below(6) == 0 {
                    let classes = self.classes();
                    self.push(Op::Attribute(block, "class", Some(classes)));
                }
                let words = self.words();
                self.push(Op::Text(text, words));
                self.push(Op::Insert(block, text, 0));
                self.push(Op::Insert(stack, block, 0));
            }
        }
        if self.tables {
            let count = [170, 40, 12, 5][self.random.below(4)];
            self.table(count);
            if self.random.below(3) == 0 {
                self.table(4);
            }
        }
        if self.tables && self.seams {
            self.fill_cells();
        }
        let few = self.tables && !self.seams;
        for _ in 0..4 + self.random.below(if few { 6 } else { 22 }) {
            let (node, parent) = (self.create(), self.parent());
            self.push(Op::Insert(parent, node, 0));
        }
        for _ in 0..if self.joined {
            1 + self.random.below(4)
        } else {
            0
        } {
            let (block, parent) = (self.block(), self.parent());
            self.push(Op::Insert(parent, block, 0));
        }
        for _ in 0..if self.selects { 5 } else { 0 } {
            let (select, parent) = (self.select(), self.parent());
            self.push(Op::Insert(parent, select, 0));
        }
        for _ in 0..if self.controls { 6 } else { 0 } {
            let (control, parent) = (self.control(), self.parent());
            self.push(Op::Insert(parent, control, 0));
        }
        if self.random.below(3) == 0 {
            self.shadow();
        }
        self.push(Op::Frame(true, true));
    }

    fn table(&mut self, rows: usize) {
        let table = self.element_in(0, "table");
        self.push(Op::Insert(super::BODY, table, 0));
        let columns = 1 + self.random.below(3);
        let mut group = table;
        for row in 0..rows {
            if row == 0 && self.random.below(4) != 0 || self.random.below(rows.max(30)) == 0 {
                let tag = self.random.pick(&["tbody", "tbody", "thead", "tfoot"]);
                group = self.element_in(table, tag);
            }
            let row = self.row(columns);
            self.push(Op::Insert(group, row, 0));
        }
    }

    /// Puts boxes that have more to them than a style into some cells, and makes some
    /// cells such boxes.
    fn fill_cells(&mut self) {
        let mut cells = self.model.all();
        cells.retain(|name| matches!(self.model.nodes[name].kind, Kind::Element("td")));
        // A new document would open several in another order.
        let mut opens = true;
        for _ in 0..12 {
            let cell = self.random.pick(&cells);
            let inside = match self.random.below(8) {
                0 => {
                    let item = self.element_in(0, "li");
                    self.words_in(item);
                    item
                }
                1 => {
                    let list = self.element_in(0, "ol");
                    for _ in 0..=self.random.below(3) {
                        let item = self.element_in(list, "li");
                        self.words_in(item);
                    }
                    list
                }
                2 | 3 => {
                    let fieldset = self.element_in(0, "fieldset");
                    let legend = self.element_in(fieldset, "legend");
                    self.words_in(legend);
                    self.words_in(fieldset);
                    fieldset
                }
                4 => self.select(),
                5 => {
                    let popover = self.element_in(0, "div");
                    self.words_in(popover);
                    self.push(Op::Attribute(popover, "popover", Some(String::new())));
                    if self.random.below(3) == 0 && std::mem::take(&mut opens) {
                        self.push(Op::State(popover, true, ElementState::POPOVER_OPEN));
                    }
                    popover
                }
                6 => self.anchored(),
                _ => {
                    let styles = [
                        ("display", "list-item"),
                        ("anchor-name", "--a"),
                        ("mask-image", "linear-gradient(black, transparent)"),
                        ("max-width", "min-content"),
                        ("min-height", "max-content"),
                    ];
                    let (name, value) = self.random.pick(&styles);
                    let part = self
                        .random
                        .pick(&[Some(cell), self.model.nodes[&cell].parent]);
                    self.push(Op::Style(part.unwrap_or(cell), name, value));
                    continue;
                }
            };
            self.push(Op::Insert(cell, inside, 0));
        }
    }

    fn row(&mut self, columns: usize) -> u32 {
        let name = self.name();
        self.push(Op::Element(name, "tr"));
        if self.random.below(3) == 0 {
            let classes = self.classes();
            self.push(Op::Attribute(name, "class", Some(classes)));
        }
        for _ in 0..columns {
            let cell = self.name();
            self.push(Op::Element(cell, "td"));
            self.push(Op::Insert(name, cell, 0));
            if self.random.below(4) != 0 {
                self.words_in(cell);
            }
        }
        name
    }

    /// An edit in a table, in one row or in several.
    fn table_edit(&mut self) {
        let of = |author: &Self, tags: &[&str]| {
            let mut found = author.model.all();
            found.retain(
                |name| matches!(author.model.nodes[name].kind, Kind::Element(tag) if tags.contains(&tag)),
            );
            found
        };
        let (cells, rows) = (of(self, &["td"]), of(self, &["tr"]));
        if cells.is_empty() || rows.is_empty() {
            return;
        }
        let many = 1 + self.random.below(3) * self.random.below(12);
        let kind = self.random.below(10);
        for _ in 0..many {
            let (cell, row) = (self.random.pick(&cells), self.random.pick(&rows));
            match kind {
                0..=2 => {
                    let texts = self.model.nodes[&cell].children.iter().copied();
                    let is_text = |name: &u32| matches!(self.model.nodes[name].kind, Kind::Text(_));
                    match texts.clone().find(is_text) {
                        Some(text) => {
                            let words = self.words();
                            self.push(Op::SetText(text, words));
                        }
                        None => self.words_in(cell),
                    }
                }
                3 => {
                    let node = self.create();
                    self.push(Op::Insert(cell, node, 0));
                }
                4 | 5 => {
                    let part = of(self, &["td", "td", "tr", "tbody", "thead", "table"]);
                    let part = self.random.pick(&part);
                    let part = self.random.pick(&[cell, cell, row, part]);
                    let (name, value) = self.random.pick(&TABLES);
                    let value = if self.random.below(4) == 0 { "" } else { value };
                    self.push(Op::Style(part, name, value));
                }
                6 => {
                    let part = self.random.pick(&[cell, row]);
                    let classes = self.classes();
                    self.push(Op::Attribute(part, "class", Some(classes)));
                }
                7 => {
                    let parent = self.model.nodes[&row].parent.unwrap_or(super::BODY);
                    let columns = 1 + self.random.below(3);
                    let new = self.row(columns);
                    self.push(Op::Insert(parent, new, row));
                }
                8 => self.push(Op::Remove(row)),
                _ => {
                    let other = self.random.pick(&rows);
                    if let Some(parent) = self.model.nodes[&other].parent {
                        self.push(Op::Insert(parent, row, other));
                    }
                }
            }
        }
    }

    /// Puts an element in the top layer in place of the one there, takes that
    /// out, or changes the styles of backdrops.
    fn top_layer_edit(&mut self, element: u32) {
        let open = ElementState::POPOVER_OPEN;
        let kind = self.random.below(5);
        if kind < 3 {
            let nodes = self.model.nodes.iter();
            let shown = nodes.filter(|(_, node)| node.state & open.bits() != 0);
            for name in shown.map(|(&name, _)| name).collect::<Vec<_>>() {
                self.push(Op::State(name, false, open));
            }
        }
        match kind {
            0 | 1 => {
                if self.random.below(4) != 0 {
                    let value = Some("manual".to_owned());
                    self.push(Op::Attribute(element, "popover", value));
                }
                if self.seams {
                    let invoker = self.element();
                    let invoker = if self.random.below(3) == 0 {
                        0
                    } else {
                        invoker
                    };
                    self.push(Op::Invoker(element, invoker));
                }
                self.push(Op::State(element, true, open));
            }
            2 => {}
            3 => {
                let selector = ["", ".a", ".b", "div", ".c >"];
                let selector = format!("{}::backdrop", self.random.pick(&selector));
                let declarations = [
                    ("background-color", "rgba(0, 0, 200, 0.5)"),
                    ("background-color", "currentcolor"),
                    ("inset", "10px 20% auto 5px"),
                    ("inset", "auto"),
                    ("width", "50%"),
                    ("height", "40px"),
                    ("display", "none"),
                    ("position", "absolute"),
                    ("border", "2px solid"),
                    ("opacity", "0.5"),
                ];
                let declarations = vec![self.random.pick(&declarations)];
                let index = self.random.below(self.model.sheets[0].len() + 1);
                self.push(Op::Rule(0, index, "", selector, declarations));
            }
            _ => {
                let style = [
                    ("transform", "scale(0.5)"),
                    ("transform", "none"),
                    ("overflow", "hidden"),
                    ("position", "relative"),
                    ("contain", "paint"),
                    ("color", "red"),
                ];
                let (property, value) = self.random.pick(&style);
                self.push(Op::Style(element, property, value));
            }
        }
    }

    /// An edit that reaches far, or one that meets what other edits keep.
    fn mixed_edit(&mut self) {
        let element = self.element();
        let top = self.random.pick(&[super::HTML, super::BODY, super::BODY]);
        match self.random.below(10) {
            0 | 1 => {
                let classes = self.classes();
                self.push(Op::Attribute(top, "class", Some(classes)));
            }
            2 => {
                let (name, value) = self.declaration();
                let value = if self.random.below(2) == 0 { "" } else { value };
                self.push(Op::Style(top, name, value));
            }
            3 if matches!(self.model.nodes[&element].kind, Kind::Element("audio")) => {
                let controls = (self.random.below(2) == 0).then(String::new);
                self.push(Op::Attribute(element, "controls", controls));
            }
            3 => {
                let width = self.random.pick(&["20", "90", "400"]);
                self.push(Op::Attribute(element, "width", Some(width.into())));
            }
            4 | 5 => {
                let y = self.random.below(80) as f32 * 1.5;
                let x = self.random.below(4) as f32 * 9.0;
                for name in self.model.up(element).collect::<Vec<_>>() {
                    self.push(Op::Scroll(name, x, y));
                }
            }
            6 | 7 => {
                let (node, parent) = (self.element(), self.parent());
                let before = self.before(parent);
                self.push(Op::Insert(parent, node, before));
            }
            _ => {
                let (name, value) = self.random.pick(&MIXED);
                let value = if self.random.below(4) == 0 { "" } else { value };
                self.push(Op::Style(element, name, value));
            }
        }
    }

    /// The same edit to many of the children of an element, mostly of the longest list.
    fn many_edit(&mut self) {
        let mut lists = self.model.all();
        let length = |name: &u32| self.model.nodes[name].children.len();
        lists.retain(|name| length(name) > 3 && *name >= FIRST);
        let Some(&longest) = lists.iter().max_by_key(|name| length(name)) else {
            return;
        };
        let list = self.random.pick(&lists);
        let list = self.random.pick(&[longest, longest, longest, list]);
        let step = self.random.pick(&[1, 1, 1, 2, 10]);
        let items = self.model.nodes[&list].children.iter().copied();
        let mut items: Vec<_> = items.step_by(step).collect();
        match self.random.below(8) {
            0 | 1 => {
                for item in items {
                    let texts = self.model.below(item);
                    let is_text = |name: &u32| matches!(self.model.nodes[name].kind, Kind::Text(_));
                    let texts: Vec<_> = texts.into_iter().filter(is_text).collect();
                    if !texts.is_empty() {
                        let (text, words) = (self.random.pick(&texts), self.words());
                        self.push(Op::SetText(text, words));
                    }
                }
            }
            2 => {
                let classes = [self.classes(), self.classes()];
                for item in items {
                    if matches!(self.model.nodes[&item].kind, Kind::Element(_)) {
                        let classes = classes[self.random.below(8) / 7].clone();
                        self.push(Op::Attribute(item, "class", Some(classes)));
                    }
                }
            }
            3 | 4 => {
                let color = self.random.pick(&["red", "#123", ""]);
                let (name, value) = self.declaration();
                let (name, value) = self.random.pick(&[(name, value), ("color", color)]);
                for item in items {
                    if matches!(self.model.nodes[&item].kind, Kind::Element(_)) {
                        self.push(Op::Style(item, name, value));
                    }
                }
            }
            5 => {
                for item in items {
                    let children = &self.model.nodes[&list].children;
                    let at = children.iter().position(|&child| child == item).unwrap();
                    let before = children.get(at + 1).copied().unwrap_or(0);
                    let is_row = matches!(self.model.nodes[&item].kind, Kind::Element("tr"));
                    let new = if is_row {
                        self.row(2)
                    } else {
                        let block = self.name();
                        self.push(Op::Element(block, "div"));
                        self.words_in(block);
                        block
                    };
                    self.push(Op::Remove(item));
                    self.push(Op::Release(item));
                    self.push(Op::Insert(list, new, before));
                }
            }
            6 => {
                for at in (1..items.len()).rev() {
                    items.swap(at, self.random.below(at + 1));
                }
                for item in items {
                    self.push(Op::Insert(list, item, 0));
                }
            }
            _ => {
                for item in items {
                    self.push(Op::Remove(item));
                }
            }
        }
    }

    fn color_edit(&mut self) {
        let mut node = self.element();
        // Colors reach further from an element with others in it.
        for _ in 0..self.random.below(3) {
            let around = self
                .model
                .up(node)
                .find(|&up| up != node && matches!(self.model.nodes[&up].kind, Kind::Element(_)));
            node = around.unwrap_or(node);
        }
        let at = if self.random.below(4) == 0 {
            COLORS.len()
        } else {
            14
        };
        if self.random.below(12) == 0 {
            let inert = (self.random.below(2) == 0).then(String::new);
            self.push(Op::Attribute(node, "inert", inert));
            return;
        }
        let (name, value) = COLORS[self.random.below(at)];
        let value = if self.random.below(4) == 0 { "" } else { value };
        self.push(Op::Style(node, name, value));
    }

    fn edit(&mut self) {
        if self.many && self.random.below(4) == 0 {
            self.many_edit();
            return;
        }
        if self.colors && self.random.below(5) != 0 {
            self.color_edit();
            return;
        }
        if self.mixed && self.random.below(3) == 0 {
            self.mixed_edit();
            return;
        }
        if self.controls && self.random.below(2) == 0 {
            self.control_edit();
        } else if self.selects && self.random.below(2) == 0 {
            self.select_edit();
        } else if self.joined && self.random.below(4) == 0 {
            self.joined_edit();
            return;
        }
        if self.tables && self.random.below(if self.seams { 2 } else { 4 }) != 0 {
            self.table_edit();
            return;
        }
        let element = self.element();
        if self.top_layer && self.random.below(4) == 0 || self.seams && self.random.below(12) == 0 {
            self.top_layer_edit(element);
            return;
        }
        match self.random.below(40) {
            0..=4 => {
                let (node, parent) = (self.create(), self.parent());
                let before = self.before(parent);
                self.push(Op::Insert(parent, node, before));
            }
            5..=7 => {
                let mut nodes = self.model.all();
                nodes.retain(|&name| name >= FIRST);
                if !nodes.is_empty() {
                    let node = self.random.pick(&nodes);
                    self.push(Op::Remove(node));
                    if self.random.below(3) == 0 {
                        self.push(Op::Release(node));
                    }
                }
            }
            8 => {
                // Puts back what was taken out, or frees it.
                let mut nodes: Vec<_> = self.model.nodes.keys().copied().collect();
                nodes.retain(|&name| {
                    let node = &self.model.nodes[&name];
                    name >= FIRST && node.parent.is_none() && !matches!(node.kind, Kind::Shadow(_))
                });
                if !nodes.is_empty() {
                    let (node, parent) = (self.random.pick(&nodes), self.parent());
                    let before = self.before(parent);
                    self.push(Op::Insert(parent, node, before));
                }
            }
            9..=11 => {
                // Moves a range, within its parent or to another.
                let from = self.parent();
                let children = self.model.nodes[&from].children.clone();
                if !children.is_empty() {
                    let start = self.random.below(children.len());
                    let count = 1 + self.random.below(4);
                    let to = if self.random.below(2) == 0 {
                        from
                    } else {
                        self.parent()
                    };
                    let before = self.before(to);
                    for &node in children.iter().skip(start).take(count) {
                        self.push(Op::Insert(to, node, before));
                    }
                }
            }
            12 => {
                let parent = self.parent();
                let children = self.model.nodes[&parent].children.clone();
                if !children.is_empty() {
                    let start = self.random.below(children.len());
                    let count = 1 + self.random.below(5);
                    for &node in children.iter().skip(start).take(count) {
                        self.push(Op::Remove(node));
                    }
                }
            }
            13..=17 => {
                let mut texts = self.model.all();
                texts.retain(|name| matches!(self.model.nodes[name].kind, Kind::Text(_)));
                if !texts.is_empty() {
                    let text = self.random.pick(&texts);
                    let parent = self.model.nodes[&text].parent.unwrap();
                    let value = match self.model.nodes[&parent].kind {
                        Kind::Element("style") => {
                            let (within, selector, declarations) = self.rule();
                            css(within, &selector, &declarations)
                        }
                        _ => self.words(),
                    };
                    self.push(Op::SetText(text, value));
                }
            }
            18..=22 => {
                let classes = self.classes();
                self.push(Op::Attribute(element, "class", Some(classes)));
            }
            23 | 24 => {
                let (name, value) = self.random.pick(&[
                    ("id", "i1"),
                    ("id", "i2"),
                    ("title", "x"),
                    ("hidden", ""),
                    ("start", "7"),
                    ("value", "3"),
                    ("colspan", "2"),
                    ("rowspan", "2"),
                    ("placeholder", "hint"),
                    ("dir", "rtl"),
                    ("lang", "ja"),
                    ("lang", "en"),
                    ("lang", "nb"),
                    ("dir", "auto"),
                    ("aria-label", "name"),
                    ("aria-labelledby", "i1"),
                    ("aria-describedby", "i2"),
                    ("aria-hidden", "true"),
                    ("aria-owns", "i2"),
                    ("role", "list"),
                    ("role", "button"),
                    ("role", "presentation"),
                    ("tabindex", "0"),
                    ("slot", "s"),
                    ("name", "s"),
                    ("contenteditable", "true"),
                    ("inert", ""),
                    ("title", "longer than x"),
                    ("align", "right"),
                ]);
                // An input takes its value from the attribute only until the
                // page sets one, which the model does not follow.
                let tag = &self.model.nodes[&element].kind;
                if name != "value" || matches!(tag, Kind::Element("li")) {
                    let value = (self.random.below(3) != 0).then(|| value.to_owned());
                    self.push(Op::Attribute(element, name, value));
                }
            }
            25..=28 => {
                let (name, value) = self.declaration();
                let value = if self.random.below(4) == 0 { "" } else { value };
                self.push(Op::Style(element, name, value));
            }
            29 | 30 => {
                if self.random.below(3) == 0 {
                    let sheet = self.random.below(SHEETS);
                    let index = self.random.below(self.model.sheets[sheet].len() + 1);
                    self.push(Op::DropRule(sheet, index));
                } else {
                    self.sheet_rule();
                }
            }
            31..=33 => {
                let mut scrollers = vec![element, DOCUMENT + 1];
                scrollers.extend(self.model.focused);
                let scroller = self.random.pick(&scrollers);
                let y = self.random.below(300) as f32 * 0.75;
                let x = self.random.below(3) as f32 * 11.0;
                self.push(Op::Scroll(scroller, x, y));
            }
            34 | 35 => {
                // The pointer is in a chain of elements.
                let on = self.random.below(3) != 0;
                let chain: Vec<_> = self.model.up(element).collect();
                for name in chain {
                    self.push(Op::State(name, on, ElementState::HOVER));
                }
            }
            36 => {
                let scrolls = self.random.below(4) == 0;
                self.push(Op::Focus(element, scrolls));
            }
            37 => match self.random.below(4) {
                0 => self.shadow(),
                1 => {
                    let sheets = [vec![0], vec![1, 0], vec![0, 1], vec![2, 0]];
                    let sheets = sheets[self.random.below(4)].clone();
                    self.push(Op::Adopt(DOCUMENT, sheets));
                }
                2 => {
                    let bits = self.random.below(4) as u32;
                    self.push(Op::Listeners(element, bits));
                }
                _ => {
                    let width = 380.0 + self.random.below(300) as f32;
                    let height = self.random.pick(&[300.0, 480.0, 410.0]);
                    self.push(Op::Resize(width, height));
                }
            },
            38 => {
                let words = self.words();
                self.push(Op::Value(element, words));
            }
            _ => {
                let state = self
                    .random
                    .pick(&[ElementState::CHECKED, ElementState::DISABLED]);
                let on = self.random.below(2) == 0;
                self.push(Op::State(element, on, state));
            }
        }
        match self.random.below(30) {
            0 => self.push(Op::ReadStyle(element)),
            1 => self.push(Op::ReadBox(element)),
            2 => {
                let selector = selector(&mut self.random);
                self.push(Op::Select(selector));
            }
            _ => {}
        }
    }
}

const STEPS: usize = 16;

fn write(pack: &Pack, seed: u64, most: Most) -> Vec<Op> {
    let mut author = Author {
        random: Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1),
        model: Model::new(),
        side: Side::new(pack),
        ops: Vec::new(),
        next: FIRST,
        stack: None,
        mixed: most == Most::Mixed,
        colors: most == Most::Colors,
        containers: most == Most::Containers,
        floats: most == Most::Floats,
        grids: most == Most::Grids,
        limits: most == Most::Limits,
        letters: most == Most::Letters,
        lists: most == Most::Lists,
        texts: matches!(most, Most::Texts | Most::Joined | Most::Seams),
        top_layer: most == Most::TopLayer,
        lines: most == Most::Lines,
        anchors: most == Most::Anchors,
        joined: matches!(most, Most::Joined | Most::Seams),
        tables: most == Most::Tables
            || most == Most::Seams && seed % 3 == 1
            || most == Most::Many && seed % 2 == 1,
        many: most == Most::Many,
        seams: most == Most::Seams,
        controls: most == Most::Controls,
        selects: most == Most::Selects,
        timelines: matches!(most, Most::Timelines),
    };
    let long = seed % 8 == 6 || most == Most::Many && seed.is_multiple_of(2);
    author.page(seed.is_multiple_of(3), long);
    for _ in 0..STEPS {
        let edits = if author.random.below(2) == 0 {
            1
        } else {
            2 + author.random.below(5)
        };
        for _ in 0..edits {
            author.edit();
        }
        // vellium-dom assigns slots as it goes, and the author has none to tell.
        author.model.assign();
        let [paints, accessible] = [(); 2].map(|()| author.random.below(4) != 0);
        author.push(Op::Frame(paints, accessible));
    }
    author.ops
}

/// Runs edits and tells how and where they fail, if they do.
fn outcome(pack: &Pack, ops: &[Op], from: usize, paths: &mut Paths) -> Option<(Failure, usize)> {
    let mut at = 0;
    let failure = match catch_unwind(AssertUnwindSafe(|| run(pack, ops, from, &mut at, paths))) {
        Ok(result) => result.err(),
        Err(panic) => {
            let text = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()));
            Some(Failure("panic", text.unwrap_or_default()))
        }
    };
    failure.map(|failure| (failure, at))
}

/// Simpler edits to try in the place of one.
fn simpler(op: &Op) -> Vec<Op> {
    let shorter = |text: &str| {
        let words: Vec<_> = text.split(' ').collect();
        let half = words[..words.len() / 2].join(" ");
        ["a".to_owned(), half]
            .into_iter()
            .filter(|new| new.len() < text.len())
            .collect::<Vec<_>>()
    };
    match op {
        Op::Element(name, tag) if !matches!(*tag, "div" | "slot" | "style") => {
            vec![Op::Element(*name, "div")]
        }
        Op::Text(name, text) if !text.contains('{') => shorter(text)
            .into_iter()
            .map(|text| Op::Text(*name, text))
            .collect(),
        Op::SetText(name, text) if !text.contains('{') => shorter(text)
            .into_iter()
            .map(|text| Op::SetText(*name, text))
            .collect(),
        Op::Attribute(name, "class", Some(value)) => {
            let classes: Vec<_> = value.split(' ').collect();
            let without = |at: usize| {
                let mut classes = classes.clone();
                classes.remove(at);
                Op::Attribute(*name, "class", Some(classes.join(" ")))
            };
            (0..classes.len())
                .filter(|_| !value.is_empty())
                .map(without)
                .collect()
        }
        Op::Rule(sheet, index, within, selector, declarations) => {
            let rule = |within: &'static str, selector: &str, declarations: Vec<Declaration>| {
                Op::Rule(*sheet, *index, within, selector.to_owned(), declarations)
            };
            let mut all = Vec::new();
            if !within.is_empty() {
                all.push(rule("", selector, declarations.clone()));
            }
            if declarations.len() > 1 {
                for at in 0..declarations.len() {
                    let mut declarations = declarations.clone();
                    declarations.remove(at);
                    all.push(rule(within, selector, declarations));
                }
            }
            for combinator in [" > ", " + ", " ~ ", " "] {
                if let Some((_, rest)) = selector.split_once(combinator)
                    && !selector.contains('(')
                {
                    all.push(rule(within, rest, declarations.clone()));
                }
            }
            all
        }
        _ => Vec::new(),
    }
}

/// Leaves out and simplifies edits as long as the same kind of output is wrong.
fn reduce(pack: &Pack, mut ops: Vec<Op>, (failure, at): (Failure, usize)) -> (Vec<Op>, Failure) {
    let end = Instant::now() + Duration::from_secs(60);
    ops.truncate(at + 1);
    let (mut ops, mut failure) = (ops, failure);
    let fails = |ops: &[Op], kind| {
        let last = ops.len().saturating_sub(1);
        outcome(pack, ops, last, &mut Paths::default())
            .map(|(failure, _)| failure)
            .filter(|failure| failure.0 == kind)
    };
    loop {
        let before = ops.clone();
        let mut size = ops.len().div_ceil(2);
        while size > 0 {
            let mut at = 0;
            while at < ops.len() && Instant::now() < end {
                let mut fewer = ops.clone();
                fewer.drain(at..(at + size).min(ops.len()));
                match fails(&fewer, failure.0) {
                    Some(found) => (ops, failure) = (fewer, found),
                    None => at += size,
                }
            }
            size /= 2;
        }
        for at in 0..ops.len() {
            for op in simpler(&ops[at]) {
                let mut changed = ops.clone();
                changed[at] = op;
                if Instant::now() < end
                    && let Some(found) = fails(&changed, failure.0)
                {
                    (ops, failure) = (changed, found);
                    break;
                }
            }
        }
        if ops == before || Instant::now() >= end {
            return (ops, failure);
        }
    }
}

fn report(ops: &[Op], Failure(kind, text): &Failure) -> String {
    let ops: String = ops.iter().map(|op| format!("  {op:?}\n")).collect();
    format!("{kind}: {text}\n{ops}")
}

/// Runs the seeds that a variable names, or else the usual ones.
fn run_seeds(variable: &str, usual: &str, most: Most, overlay: bool) {
    let seeds = std::env::var(variable);
    let is_usual = seeds.is_err();
    let seeds = seeds.unwrap_or_else(|_| usual.into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    let pack =
        Fixture::new("@position-try --x { inset: auto; top: anchor(top); width: 30px }
            @keyframes fade { from { opacity: 0.3 } to { opacity: 0.8 } } @keyframes grow { to { width: 70px } } @keyframes half { 50% { opacity: 0.4 } }
            @keyframes come { entry 0% { opacity: 0 } entry 100% { opacity: 1; margin-left: 4px } exit 100% { color: blue } } @keyframes tint { 60% { color: green } }").pack();
    let mut paths = Paths::default();
    let mut failures = Vec::new();
    for seed in from.parse::<u64>().unwrap()..to.parse().unwrap() {
        let mut ops = write(&pack, seed, most);
        if overlay {
            ops.insert(0, Op::OverlayScrollbars);
        }
        if most == Most::Seams && seed.is_multiple_of(2) {
            ops.insert(0, Op::TextThreads);
        }
        if let Some(failure) = outcome(&pack, &ops, 0, &mut paths) {
            let (ops, failure) = reduce(&pack, ops, failure);
            eprintln!("seed {seed}, {}", report(&ops, &failure));
            failures.push(seed);
        }
    }
    eprintln!("{paths:?}");
    assert!(failures.is_empty(), "seeds {failures:?} differ");
    let Paths {
        frames,
        partial,
        spliced,
        segmented,
        repainted,
        patched,
        kept_bars: _,
        other_bars,
    } = paths;
    // Edits at the top lay out the whole page.
    let mixed = matches!(most, Most::Mixed | Most::Joined | Most::Seams);
    let enough = if mixed { frames / 8 } else { frames / 2 };
    let ran = partial > enough
        && other_bars * 20 < frames
        && (most != Most::Usual || spliced > 0)
        && (most != Most::Tables || segmented > 0)
        && repainted > 5
        && patched > 5;
    assert!(ran || !is_usual, "{paths:?}");
}

#[test]
fn random_edits_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_LAYOUT_SEEDS", "5..9", Most::Usual, false);
}

#[test]
fn mixed_edits_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_MIXED_SEEDS", "5..9", Most::Mixed, false);
}

#[test]
fn float_edits_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_FLOAT_SEEDS", "0..6", Most::Floats, false);
}

#[test]
fn grid_edits_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_GRID_SEEDS", "0..6", Most::Grids, false);
}

#[test]
fn limit_edits_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_LIMIT_SEEDS", "0..6", Most::Limits, false);
}

#[test]
fn first_letter_edits_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_LETTER_SEEDS", "0..6", Most::Letters, false);
}

#[test]
fn list_edits_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_LIST_SEEDS", "0..6", Most::Lists, false);
}

#[test]
fn anchor_edits_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_ANCHOR_SEEDS", "0..6", Most::Anchors, false);
}

#[test]
fn table_edits_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_TABLE_SEEDS", "0..12", Most::Tables, false);
}

#[test]
fn edits_of_many_boxes_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_MANY_SEEDS", "0..4", Most::Many, false);
}

#[test]
fn text_edits_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_TEXT_SEEDS", "0..6", Most::Texts, false);
}

/// The viewport contains the boxes of the top layer, wherever they are.
#[test]
fn top_layer_edits_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_TOP_LAYER_SEEDS", "0..8", Most::TopLayer, false);
}

#[test]
fn line_edits_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_LINE_SEEDS", "0..6", Most::Lines, false);
}

/// The first of these seeds once left a line out. The second had columns of
/// percentages whose sum depended on how it was added up. The third did not paint a
/// letter again whose inline box got another color, and the fourth kept the least
/// width of a box with a ratio when that became the item of a grid.
#[test]
fn edits_that_once_left_another_page_give_what_a_new_document_gives() {
    let pack = Fixture::new("").pack();
    for (seed, most) in [
        (60056, Most::Usual),
        (60062, Most::Usual),
        (92658, Most::Letters),
        (90261, Most::Limits),
    ] {
        let ops = write(&pack, seed, most);
        let failure = outcome(&pack, &ops, 0, &mut Paths::default());
        assert!(failure.is_none(), "seed {seed}");
    }
}

/// Date, color and file inputs, whose parts are in shadow trees of their own.
#[test]
fn control_edits_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_CONTROL_SEEDS", "0..6", Most::Controls, false);
}

/// Animations that go by a scroll, with the names, scopes, scrollers and keyframes
/// that they take.
#[test]
fn timeline_edits_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_TIMELINE_SEEDS", "0..8", Most::Timelines, false);
}

/// Selects with their options, and fields that have suggestions.
#[test]
fn select_edits_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_SELECT_SEEDS", "0..6", Most::Selects, false);
}

/// Floats, clamped lines, containers, tabs, captions, scopes, counters and the
/// rest in one page.
#[test]
fn edits_among_everything_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_JOINED_SEEDS", "0..6", Most::Joined, false);
}

/// Subgrids, anchors, masks, shapes and the top layer among those.
#[test]
fn edits_where_features_meet_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_SEAM_SEEDS", "0..6", Most::Seams, false);
}

/// Writes random pages with some of everything to the file `VELLIUM_PAGES`, one in
/// each line, with the rects that all elements have, for
/// `tests/reftests/src/joined-pages.mjs`. `VELLIUM_JOINED_SEEDS` says which, or
/// `VELLIUM_SEAM_SEEDS` for pages with subgrids, anchors and popovers too.
#[test]
#[ignore = "writes pages to compare with chromium"]
fn writes_pages_with_some_of_everything() {
    let path = std::env::var("VELLIUM_PAGES").expect("VELLIUM_PAGES");
    let (seeds, most) = match std::env::var("VELLIUM_SEAM_SEEDS") {
        Ok(seeds) => (seeds, Most::Seams),
        Err(_) => {
            let seeds = std::env::var("VELLIUM_JOINED_SEEDS").expect("VELLIUM_JOINED_SEEDS");
            (seeds, Most::Joined)
        }
    };
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    // `joined-pages.mjs` has the same rule.
    let pack = Fixture::new(
        "@position-try --x { inset: auto; top: anchor(top); width: 30px }
        html { font: 15px/20px Liberation Sans }",
    )
    .pack();
    let open = ElementState::POPOVER_OPEN;
    let mut lines = String::new();
    for seed in from.parse::<u64>().unwrap()..to.parse().unwrap() {
        let mut model = Model::new();
        let mut side = Side::new(&pack);
        for op in write(&pack, seed, most) {
            // The other page has no pointer, focus or typed values.
            let skipped = match op {
                Op::State(_, _, state) => state != open,
                _ => matches!(op, Op::Focus(..) | Op::Value(..) | Op::Scroll(..)),
            };
            if !skipped {
                model.apply(&op, &mut side);
            }
        }
        model.assign();
        for node in model.nodes.values_mut() {
            // Nothing else can be shown in the top layer.
            if node.attribute("popover").is_none() {
                node.state &= !open.bits();
            }
        }
        let mut side = Side::new(&pack);
        model.build(&mut side);
        side.flush();
        let frame = settle(&mut side, &model.input());
        let nodes: Vec<_> = model
            .all()
            .into_iter()
            .map(|name| {
                let node = &model.nodes[&name];
                let (kind, text) = match &node.kind {
                    Kind::Element(tag) => ("element", *tag),
                    Kind::Text(text) => ("text", text.as_str()),
                    Kind::Shadow(_) => ("shadow", ""),
                };
                let rect = (kind == "element").then(|| {
                    let query = Query::BoundingRect(side.id(name));
                    let QueryValue::Rect(rect) = side.engine.query(&frame, query).unwrap() else {
                        panic!("a rect")
                    };
                    let Rect { origin, size } = rect;
                    [origin.x, origin.y, size.width, size.height]
                });
                let host = match node.kind {
                    Kind::Shadow(host) => Some(host),
                    _ => node.parent,
                };
                serde_json::json!({
                    "name": name, "kind": kind, "text": text, "parent": host, "rect": rect,
                    "attributes": node.attributes, "style": node.style, "adopted": node.adopted,
                    "open": node.state & open.bits() != 0, "invoker": node.invoker,
                })
            })
            .collect();
        let page = serde_json::json!({
            "seed": seed, "size": [model.size.width, model.size.height], "dark": model.dark,
            "sheets": model.sheets, "adopted": model.nodes[&DOCUMENT].adopted, "nodes": nodes,
        });
        writeln!(lines, "{page}").unwrap();
    }
    std::fs::write(path, lines).unwrap();
}

/// Runs edits that a random page was reduced to.
fn check_edits(ops: &[Op]) {
    let pack = Fixture::new("").pack();
    if let Some((failure, _)) = outcome(&pack, ops, 0, &mut Paths::default()) {
        panic!("{}", report(ops, &failure));
    }
}

/// An element with a text in it, put into another.
fn block(name: u32, tag: &'static str, parent: u32, text: &str) -> [Op; 4] {
    [
        Op::Element(name, tag),
        Op::Text(name + 1, text.into()),
        Op::Insert(name, name + 1, 0),
        Op::Insert(parent, name, 0),
    ]
}

/// A box as high as half its width fits beside the scrollbar and not without it,
/// so that stays. It goes once the box would fit, though that keeps its height.
#[test]
fn a_scrollbar_goes_with_what_kept_it_from_going() {
    check_edits(&[
        Op::Element(100, "div"),
        Op::Style(100, "overflow", "auto"),
        Op::Style(100, "width", "200px"),
        Op::Style(100, "height", "95px"),
        Op::Element(101, "div"),
        Op::Style(101, "aspect-ratio", "2"),
        Op::Element(102, "div"),
        Op::Insert(102, 101, 0),
        Op::Insert(100, 102, 0),
        Op::Insert(super::BODY, 100, 0),
        Op::Frame(true, true),
        Op::Style(101, "max-height", "94px"),
        Op::Frame(true, true),
        Op::Style(101, "max-height", ""),
        Op::Frame(true, true),
    ]);
}

/// The parts of the border around a legend have clips of their own.
#[test]
fn the_border_of_a_fieldset_follows_what_is_around_it() {
    let mut ops = vec![
        Op::Element(102, "table"),
        Op::Insert(super::BODY, 102, 0),
        Op::Element(104, "slot"),
        Op::Insert(102, 104, 0),
    ];
    ops.extend(block(108, "div", 102, "a"));
    ops.extend([
        Op::Text(113, "a order".into()),
        Op::Insert(108, 113, 0),
        Op::Element(110, "fieldset"),
        Op::Insert(104, 110, 0),
    ]);
    ops.extend(block(120, "legend", 110, ""));
    ops.extend([
        Op::Frame(true, true),
        Op::SetText(109, String::new()),
        Op::Frame(true, true),
        Op::SetText(121, "legend".into()),
        Op::Frame(true, true),
        Op::Style(110, "border-left", "3px dashed currentcolor"),
        Op::Frame(true, true),
    ]);
    check_edits(&ops);
}

/// The text of a clamped box goes by the size that a float in it gets.
#[test]
fn clamped_text_makes_room_for_a_float_that_grows() {
    let mut ops = vec![
        Op::Element(100, "caption"),
        Op::Insert(super::BODY, 100, 0),
        Op::Element(102, "div"),
        Op::Style(102, "display", "-webkit-box"),
        Op::Style(102, "-webkit-box-orient", "vertical"),
        Op::Style(102, "-webkit-line-clamp", "3"),
    ];
    ops.extend(block(
        104,
        "span",
        102,
        "every continues in every every in continues",
    ));
    ops.extend(block(106, "div", 102, ""));
    ops.push(Op::Style(106, "float", "right"));
    ops.extend(block(108, "div", 102, "layout block a layout layout"));
    ops.extend([
        Op::Insert(100, 102, 0),
        Op::Frame(true, true),
        Op::SetText(107, "a".into()),
        Op::Frame(true, false),
    ]);
    check_edits(&ops);
}

/// On macOS a scrollbar can come and go without a layout.
#[test]
fn edits_with_overlay_scrollbars_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_MIXED_SEEDS", "3..7", Most::Mixed, true);
}

/// The marker of a list item has another text once the rule for its counter
/// style changes.
#[test]
fn a_marker_reads_as_the_new_rule_for_its_counter_style_says() {
    let mut ops = Vec::from(block(100, "li", super::BODY, "a"));
    let rule = |symbols| {
        let name = "@counter-style own".to_owned();
        Op::Rule(0, 0, "", name, vec![("symbols", symbols)])
    };
    ops.extend([
        Op::Style(100, "list-style-type", "own"),
        Op::Frame(true, true),
        rule("x yy"),
        Op::Frame(true, true),
        Op::DropRule(0, 0),
        rule("z"),
        Op::Frame(true, true),
    ]);
    check_edits(&ops);
}

/// What positions an inline element can have a transition of its `display`, which
/// then takes longer to follow.
#[test]
fn an_element_leaves_the_line_before_its_display_follows() {
    let rule = vec![
        ("transition", "display .1s allow-discrete"),
        ("position", "absolute"),
    ];
    check_edits(&[
        Op::Rule(1, 0, "", ".a".into(), rule),
        Op::Element(100, "div"),
        Op::Insert(super::BODY, 100, 0),
        Op::Element(101, "span"),
        Op::Insert(100, 101, 0),
        Op::Frame(false, true),
        Op::Attribute(101, "class", Some("a".into())),
        Op::Frame(true, false),
    ]);
}

/// What was in the end of a scope is in the scope once that does not end there.
#[test]
fn a_scope_that_ends_further_down_reaches_generated_boxes() {
    let has_generated = vec![("content", "'gen '")];
    let mut ops = vec![Op::Rule(
        1,
        0,
        "@scope (.b) to (.c)",
        ":only-child::before".into(),
        has_generated,
    )];
    for (name, parent, class) in [(100, super::BODY, "b"), (101, 100, "c"), (102, 101, "")] {
        ops.extend([
            Op::Element(name, "div"),
            Op::Attribute(name, "class", Some(class.into())),
            Op::Insert(parent, name, 0),
        ]);
    }
    for class in ["c", "", "c"] {
        ops.push(Op::Attribute(101, "class", Some(class.into())));
        ops.push(Op::Frame(true, true));
    }
    check_edits(&ops);
}

/// The order of the text on a line for a screen reader does not go by which node was
/// made first.
#[test]
fn text_from_the_right_is_read_in_the_order_of_the_line() {
    check_edits(&[
        Op::Element(100, "div"),
        Op::Text(101, "while\u{ad}\nevery".into()),
        Op::Insert(100, 101, 0),
        Op::Insert(super::BODY, 100, 0),
        Op::Text(102, "a".into()),
        Op::Insert(100, 102, 101),
        Op::Attribute(100, "dir", Some("rtl".into())),
        Op::Style(100, "white-space", "pre-wrap"),
        Op::Frame(true, true),
    ]);
}

fn clamp(name: u32, lines: &'static str) -> [Op; 3] {
    [
        Op::Style(name, "display", "-webkit-box"),
        Op::Style(name, "-webkit-box-orient", "vertical"),
        Op::Style(name, "-webkit-line-clamp", lines),
    ]
}

/// The ellipsis moves on when the box with it goes away. It goes on no line that is
/// built at the same time and has the id of that box.
#[test]
fn an_ellipsis_leaves_a_box_that_goes_away() {
    let mut ops = clamp(super::BODY, "3").to_vec();
    for (name, parent, tag) in [
        (101, super::BODY, "br"),
        (102, super::BODY, "span"),
        (103, super::BODY, "div"),
        (104, super::BODY, "div"),
        (109, 103, "div"),
        (111, 109, "div"),
        (114, 103, "div"),
        (119, 104, "div"),
        (120, 119, "div"),
        (126, 111, "div"),
        (127, 126, "div"),
        (132, 111, "input"),
    ] {
        ops.extend([Op::Element(name, tag), Op::Insert(parent, name, 0)]);
    }
    for (name, parent) in [(105, 102), (121, 120)] {
        ops.extend([Op::Text(name, "a".into()), Op::Insert(parent, name, 0)]);
    }
    ops.extend([
        Op::Frame(true, true),
        Op::Element(133, "details"),
        Op::Element(137, "summary"),
        Op::Insert(133, 137, 0),
        Op::Insert(120, 133, 121),
        Op::Remove(109),
        Op::Frame(true, true),
    ]);
    check_edits(&ops);
}

/// A container that is hidden has no size, also for its own pseudo-elements.
#[test]
fn a_hidden_container_has_no_size_for_its_pseudo_elements() {
    let query = "@container (width < 200px) { p::before { content: 'gen'; display: block } }";
    check_edits(&[
        Op::Element(100, "style"),
        Op::Text(101, query.into()),
        Op::Insert(100, 101, 0),
        Op::Insert(super::BODY, 100, 0),
        Op::Element(102, "p"),
        Op::Style(102, "container-type", "size"),
        Op::Style(102, "width", "100px"),
        Op::Insert(super::BODY, 102, 0),
        Op::Frame(true, true),
        Op::Style(102, "display", "none"),
        Op::Frame(true, true),
        Op::Style(102, "display", ""),
        Op::Frame(true, true),
        Op::Style(102, "display", "contents"),
        Op::Frame(true, true),
    ]);
}

/// An option in a list box says all of its text, also that of elements which show nothing.
#[test]
fn an_option_in_a_list_box_takes_the_text_of_hidden_elements() {
    check_edits(&[
        Op::Element(100, "select"),
        Op::Attribute(100, "multiple", Some(String::new())),
        Op::Element(101, "option"),
        Op::Insert(100, 101, 0),
        Op::Insert(super::BODY, 100, 0),
        Op::Frame(true, true),
        Op::Element(102, "b"),
        Op::Style(102, "display", "none"),
        Op::Text(103, "hidden".into()),
        Op::Insert(102, 103, 0),
        Op::Insert(101, 102, 0),
        Op::Frame(true, true),
        Op::Remove(103),
        Op::Frame(true, true),
    ]);
}

/// What a clamped box shows does not go by whether it was laid out or first measured
/// for its `aspect-ratio`.
#[test]
fn a_clamped_box_with_a_ratio_measures_what_it_shows() {
    let ratio = vec![("aspect-ratio", "3")];
    let mut ops = vec![
        Op::Rule(0, 0, "", "html, body, section".into(), ratio),
        Op::Element(100, "button"),
        Op::Insert(super::BODY, 100, 0),
        Op::Element(101, "div"),
        Op::Insert(100, 101, 0),
        Op::Element(102, "section"),
        Op::Insert(super::BODY, 102, 0),
    ];
    ops.extend(clamp(super::BODY, "1"));
    ops.extend([
        Op::Frame(true, true),
        Op::Attribute(101, "placeholder", Some("hint".into())),
        Op::Style(101, "width", "20px"),
        Op::Frame(true, true),
    ]);
    check_edits(&ops);
}

/// An empty inline box makes a line after the floats beside it, though it comes first.
/// A block between the floats goes after that line.
#[test]
fn a_block_between_floats_goes_after_the_line_there() {
    check_edits(&[
        Op::Rule(0, 0, "", "i".into(), vec![("float", "left")]),
        Op::Element(100, "div"),
        Op::Insert(super::BODY, 100, 0),
        Op::Element(101, "span"),
        Op::Insert(100, 101, 0),
        Op::Element(102, "i"),
        Op::Insert(100, 102, 0),
        Op::Element(103, "i"),
        Op::Insert(100, 103, 0),
        Op::Frame(true, true),
        Op::Element(104, "p"),
        Op::Insert(100, 104, 103),
        Op::Frame(true, true),
    ]);
}

/// A float that ends in the box after its parent is still beside that box after an
/// edit made it as much taller as only the end of its parent shows.
#[test]
fn a_float_that_grows_past_its_parent_is_beside_the_next_box() {
    check_edits(&[
        Op::Rule(0, 1, "", ":has(.b)".into(), vec![("float", "right")]),
        Op::Rule(
            1,
            1,
            "",
            ":not(.a)".into(),
            vec![("white-space", "pre-wrap"), ("width", "70px")],
        ),
        Op::Element(102, "div"),
        Op::Insert(5, 102, 0),
        Op::Element(103, "div"),
        Op::Text(104, " ".into()),
        Op::Insert(103, 104, 0),
        Op::Insert(5, 103, 0),
        Op::Element(107, "div"),
        Op::Attribute(107, "class", Some("b".into())),
        Op::Text(108, "a".into()),
        Op::Insert(107, 108, 0),
        Op::Insert(102, 107, 0),
        Op::Element(109, "span"),
        Op::Insert(103, 109, 0),
        Op::Frame(false, true),
        Op::SetText(108, "layout\nblock\na\nlayout\nlayout".into()),
        Op::Style(109, "display", "-webkit-box"),
        Op::Frame(true, true),
    ]);
}

/// A box is measured anew for a width that it had before an edit, also if the edit
/// changed nothing at the width it had then.
#[test]
fn an_earlier_width_does_not_bring_back_an_earlier_height() {
    let mut ops = Vec::new();
    // A table lays cells on the baseline out to measure them.
    for (name, parent, tag) in [
        (100, super::BODY, "table"),
        (101, 100, "tr"),
        (102, 101, "td"),
        (103, 102, "table"),
        (104, 103, "tr"),
        (105, 104, "div"),
        (106, 105, "div"),
    ] {
        ops.extend([Op::Element(name, tag), Op::Insert(parent, name, 0)]);
    }
    // The table is as wide as this wants to be.
    let long = "keeps every block in order while typing continues again";
    ops.extend(block(107, "div", 106, long));
    ops.extend(block(109, "div", 106, "keeps every block in order"));
    let wide = Op::Resize(260.0, 480.0);
    ops.extend([
        wide.clone(),
        Op::Frame(false, false),
        Op::Resize(190.0, 480.0),
        Op::Frame(false, false),
        // It still has two lines here, and no longer one there.
        Op::SetText(110, "keeps every block in order while".into()),
        Op::Frame(false, false),
        wide,
        Op::Frame(true, true),
    ]);
    check_edits(&ops);
}

/// A transition to `none` ends with that, not with a transform, filter or shadow
/// that does nothing. Those would still hold the fixed boxes in the element.
#[test]
fn a_transition_to_none_leaves_nothing() {
    for (property, value) in [
        ("transform", "scale(1.5)"),
        ("translate", "15px 40px"),
        ("rotate", "20deg"),
        ("scale", "2"),
        ("filter", "blur(2px)"),
        ("backdrop-filter", "blur(2px)"),
        ("box-shadow", "1px 2px 3px black"),
    ] {
        check_edits(&[
            Op::Element(100, "div"),
            Op::Style(100, "transition", "all .1s"),
            Op::Style(100, property, value),
            Op::Insert(super::BODY, 100, 0),
            Op::Frame(true, true),
            Op::Style(100, property, ""),
            Op::Frame(true, true),
        ]);
    }
}

#[test]
fn placeholders_and_backdrops_follow_the_width_of_the_window() {
    let rule = |selector: &str, declaration| Op::Rule(0, 0, "", selector.into(), vec![declaration]);
    check_edits(&[
        rule("::placeholder", ("font-size", "4vw")),
        rule("::backdrop", ("width", "50vw")),
        Op::Element(101, "textarea"),
        Op::Attribute(101, "placeholder", Some("every block".into())),
        Op::Insert(super::BODY, 101, 0),
        Op::Element(102, "div"),
        Op::Insert(super::BODY, 102, 0),
        Op::State(102, true, ElementState::POPOVER_OPEN),
        Op::Frame(true, true),
        Op::Resize(400.0, 480.0),
        Op::Frame(true, true),
    ]);
}

#[test]
fn threads_leave_balanced_lines_with_a_float_to_the_layout() {
    let mut ops = vec![Op::TextThreads];
    let text = "continues every of continues in every ".repeat(4);
    // The layout can be first at some of them.
    for name in (101..601).step_by(10) {
        ops.extend(block(name, "div", super::BODY, &text));
        ops.push(Op::Style(name, "text-wrap", "balance"));
        ops.extend(block(name + 2, "div", name, "in"));
        ops.push(Op::Style(name + 2, "float", "left"));
        ops.extend([
            Op::Text(name + 4, text.clone()),
            Op::Insert(name, name + 4, 0),
        ]);
    }
    ops.push(Op::Frame(true, true));
    check_edits(&ops);
}

/// The box is beside the outer anchor once the inner one is in the top layer.
#[test]
fn an_anchor_that_opens_leaves_its_boxes_to_the_one_around_it() {
    let mut ops = Vec::new();
    let mut put = |parent, name, style: &[Declaration]| {
        ops.extend([Op::Element(name, "div"), Op::Insert(parent, name, 0)]);
        let style = style.iter();
        ops.extend(style.map(|&(property, value)| Op::Style(name, property, value)));
    };
    put(super::BODY, 101, &[("anchor-name", "--a")]);
    let beside = [
        ("position", "absolute"),
        ("position-anchor", "--a"),
        ("place-self", "anchor-center"),
    ];
    put(super::BODY, 102, &beside);
    put(101, 103, &[]);
    put(103, 104, &[("anchor-name", "--a")]);
    ops.extend([
        Op::Frame(true, false),
        Op::State(103, true, ElementState::POPOVER_OPEN),
        Op::Frame(true, true),
    ]);
    check_edits(&ops);
}

#[test]
fn a_subgrid_with_baselines_keeps_its_lines_through_an_edit_around_it() {
    let mut ops = Vec::new();
    let mut put = |parent, name, style: &[Declaration]| {
        ops.extend([Op::Element(name, "div"), Op::Insert(parent, name, 0)]);
        let style = style.iter();
        ops.extend(style.map(|&(property, value)| Op::Style(name, property, value)));
    };
    put(super::BODY, 101, &[]);
    put(101, 102, &[]);
    put(102, 129, &[]);
    put(129, 131, &[]);
    put(129, 133, &[("position", "fixed")]);
    put(131, 138, &[("display", "grid")]);
    let rows = [("display", "grid"), ("grid-template-rows", "subgrid")];
    put(138, 139, &rows);
    put(139, 140, &[]);
    put(139, 142, &[]);
    put(138, 144, &[]);
    put(144, 145, &[("overflow", "hidden")]);
    let baseline = vec![("align-items", "baseline")];
    let rule = Op::Rule(0, 0, "", ":nth-last-child(2)".into(), baseline);
    ops.insert(0, rule);
    ops.extend([
        Op::Text(141, "a".into()),
        Op::Insert(140, 141, 0),
        Op::Frame(true, true),
        Op::Element(151, "div"),
        Op::Insert(101, 151, 0),
        Op::Frame(true, true),
    ]);
    check_edits(&ops);
}

/// As in Chromium, only a layout of the box itself takes the scrollbar away.
#[test]
fn a_box_that_is_moved_keeps_a_scrollbar_with_nothing_to_scroll() {
    let mut ops = block(101, "div", super::BODY, "").to_vec();
    ops.extend(block(103, "div", super::BODY, "a"));
    ops.extend([
        Op::Style(103, "position", "relative"),
        Op::Style(103, "overflow", "auto"),
        Op::Element(105, "div"),
        Op::Style(105, "position", "absolute"),
        Op::Style(105, "height", "200px"),
        // It is only wide where there is no scrollbar beside it.
        Op::Style(105, "width", "calc(max(0px, 100% - 620px) * 1000 + 10px)"),
        Op::Insert(103, 105, 0),
        Op::Frame(true, true),
        Op::SetText(102, "a".into()),
        Op::Frame(true, true),
    ]);
    check_edits(&ops);
}

/// A table in a line reaches as far as what is in its cells without their transforms.
#[test]
fn transforms_that_go_leave_no_reach_around_a_table_in_a_line() {
    let turned = vec![("transform", "rotate(9deg)")];
    let mut ops = vec![Op::Rule(1, 1, "", "div".into(), turned)];
    for (name, parent, tag) in [
        (102, super::BODY, "span"),
        (105, 102, "tr"),
        (106, 105, "div"),
    ] {
        ops.extend([Op::Element(name, tag), Op::Insert(parent, name, 0)]);
    }
    ops.extend(block(111, "div", 106, "a"));
    ops.extend([
        Op::Frame(true, true),
        Op::DropRule(1, 0),
        Op::Frame(true, true),
    ]);
    check_edits(&ops);
}

/// A box knows which of those in it reach further with their transforms, and a new line
/// can be one of them.
#[test]
fn a_line_that_takes_the_place_of_another_reaches_as_far() {
    check_edits(&[
        Op::Rule(1, 1, "", ":nth-child(2n + 1)".into(), vec![("scale", "2")]),
        Op::Element(102, "div"),
        Op::Insert(super::BODY, 102, 0),
        Op::Element(104, "b"),
        Op::Insert(102, 104, 0),
        Op::Element(106, "tbody"),
        Op::Insert(104, 106, 0),
        Op::Frame(true, true),
        Op::Element(111, "div"),
        Op::Text(112, "a".into()),
        Op::Insert(111, 112, 0),
        Op::Insert(106, 111, 0),
        Op::Frame(true, true),
    ]);
}

/// A table with one cell in each row, and the text of each row in the node after it.
fn long_table(rows: u32) -> Vec<Op> {
    let mut ops = Vec::from([
        Op::Element(100, "table"),
        Op::Insert(super::BODY, 100, 0),
        Op::Element(101, "tbody"),
        Op::Insert(100, 101, 0),
    ]);
    for row in 0..rows {
        let name = 200 + row * 4;
        ops.extend([Op::Element(name, "tr"), Op::Insert(101, name, 0)]);
        ops.extend(block(name + 1, "td", name, "a"));
    }
    ops
}

/// The row at the end shows a box further down, which goes with the row as others
/// before it get higher.
#[test]
fn a_transform_in_a_row_moves_with_it() {
    let mut ops = long_table(200);
    let last = 200 + 199 * 4;
    ops.extend(block(150, "div", last + 1, "b"));
    ops.extend([
        Op::Style(150, "transform", "translate(7px, 60px)"),
        Op::Style(100, "width", "300px"),
        Op::Frame(true, true),
        Op::Style(last - 7, "font-size", "40px"),
        Op::Frame(true, true),
        Op::Remove(last - 12),
        Op::Frame(true, true),
    ]);
    check_edits(&ops);
}

/// Boxes with a marker, a legend, a mask, an anchor or a place in the top layer are not
/// filled again in place, also in the rows that stay.
#[test]
fn boxes_with_more_to_them_follow_edits_in_a_long_table() {
    let mut ops = long_table(200);
    let cell = |row: u32| 201 + row * 4;
    ops.push(Op::Style(100, "width", "400px"));
    let boxes: [(&'static str, &[Declaration]); 8] = [
        ("li", &[]),
        (
            "li",
            &[
                ("list-style-type", "decimal"),
                ("display", "flow-root list-item"),
            ],
        ),
        ("fieldset", &[]),
        (
            "div",
            &[("mask-image", "linear-gradient(black, transparent)")],
        ),
        ("div", &[("anchor-name", "--a")]),
        ("div", &[("min-height", "max-content"), ("height", "3px")]),
        (
            "div",
            &[("-webkit-line-clamp", "1"), ("display", "-webkit-box")],
        ),
        (
            "div",
            &[("display", "grid"), ("grid-template-rows", "subgrid")],
        ),
    ];
    let mut names = Vec::new();
    for (row, (tag, styles)) in (0..).zip(boxes) {
        let name = 2000 + row * 10;
        ops.extend(block(name, tag, cell(row * 20 + 3), "one two three"));
        let styles = styles.iter();
        ops.extend(styles.map(|&(property, value)| Op::Style(name, property, value)));
        if tag == "fieldset" {
            ops.extend(block(name + 2, "legend", name, "legend"));
        }
        names.push(name);
    }
    let beside = 3000;
    ops.extend(block(beside, "div", cell(83), "beside"));
    ops.extend([
        Op::Style(beside, "position", "absolute"),
        Op::Style(beside, "position-anchor", "--a"),
        Op::Style(beside, "position-area", "bottom"),
        Op::Frame(true, true),
    ]);
    let long = "words ".repeat(30);
    for &name in &names {
        for text in [long.as_str(), "", "short"] {
            ops.extend([Op::SetText(name + 1, text.into()), Op::Frame(true, true)]);
        }
        ops.extend(block(name + 6, "p", name, "more"));
        ops.push(Op::Frame(true, true));
        ops.extend([Op::Remove(name + 1), Op::Frame(true, true)]);
    }
    let fieldset = names[2];
    ops.extend([
        Op::SetText(fieldset + 3, long.clone()),
        Op::Frame(true, true),
        Op::Remove(fieldset + 2),
        Op::Frame(true, true),
        Op::Remove(200),
        Op::Insert(101, 200, 0),
        Op::Frame(true, true),
    ]);
    check_edits(&ops);
}

/// The cell moves its text down as another one in the row gets higher.
#[test]
fn a_box_stays_beside_an_anchor_that_its_cell_moves() {
    for rows in [3, 200] {
        let mut ops = long_table(rows);
        ops.extend(block(150, "td", 200, "b"));
        ops.extend(block(160, "div", 201, "anchor"));
        ops.extend(block(170, "div", super::BODY, "beside"));
        ops.extend([
            Op::Style(160, "anchor-name", "--a"),
            Op::Style(170, "position", "absolute"),
            Op::Style(170, "position-anchor", "--a"),
            Op::Style(170, "top", "anchor(bottom)"),
            Op::Frame(true, true),
        ]);
        for height in ["90px", "190px", "", "60px"] {
            ops.extend([Op::Style(150, "height", height), Op::Frame(true, true)]);
        }
        check_edits(&ops);
    }
}

/// A row whose cell has a box in the top layer stands apart from the others.
#[test]
fn a_popover_in_a_long_table_leaves_the_other_rows() {
    let mut ops = long_table(200);
    ops.extend(block(150, "div", 201 + 90 * 4, "popover"));
    ops.extend([
        Op::Attribute(150, "popover", Some(String::new())),
        Op::Frame(true, true),
    ]);
    for open in [true, false, true] {
        ops.extend([
            Op::State(150, open, ElementState::POPOVER_OPEN),
            Op::Frame(true, true),
            Op::SetText(202 + 80 * 4, "a b c".into()),
            Op::SetText(151, "other".into()),
            Op::Frame(true, true),
            Op::Remove(200 + 70 * 4),
            Op::Frame(true, true),
            Op::Insert(101, 200 + 70 * 4, 200 + 90 * 4),
            Op::Frame(true, true),
        ]);
    }
    check_edits(&ops);
}

/// What is in the middle of a cell is at the same place whatever heights the row had.
#[test]
fn a_cell_that_centers_again_rounds_as_a_new_one() {
    let mut ops = Vec::from([
        Op::Element(100, "table"),
        Op::Insert(super::BODY, 100, 0),
        Op::Element(101, "tr"),
        Op::Insert(100, 101, 0),
    ]);
    ops.extend(block(110, "td", 101, "a"));
    ops.extend(block(120, "td", 101, "b"));
    ops.extend(block(130, "h2", 120, "c"));
    ops.push(Op::Style(130, "margin", "7.3px 0 0.1px"));
    for height in ["100.3px", "333.7px", "71.9px", "1207.1px", "90.6px"] {
        ops.push(Op::Style(110, "height", height));
        ops.push(Op::Frame(true, true));
    }
    check_edits(&ops);
}

/// The table has its height from the cells once it gets one of its own, which leaves
/// room in them.
#[test]
fn a_cell_that_grows_in_a_table_with_a_height_makes_it_higher() {
    let mut ops = long_table(2);
    // All there is of it is its margin, which adds nothing to what the cell scrolls.
    ops.extend([
        Op::Frame(true, true),
        Op::Style(100, "height", "100px"),
        Op::Frame(true, true),
        Op::Element(150, "div"),
        Op::Style(150, "margin-top", "20px"),
        Op::Insert(201, 150, 0),
        Op::Frame(true, true),
        Op::Style(150, "margin-top", "70px"),
        Op::Frame(true, true),
        Op::Remove(150),
        Op::Frame(true, true),
    ]);
    check_edits(&ops);
}

/// The table is not built again for them.
#[test]
fn children_of_a_box_among_the_rows_are_no_rows() {
    let mut ops = long_table(3);
    ops.extend([
        Op::Element(150, "div"),
        Op::Insert(100, 150, 0),
        Op::Frame(true, true),
    ]);
    for name in (300..700).step_by(4) {
        ops.extend(block(name, "div", 150, "b"));
    }
    ops.push(Op::Frame(true, true));
    check_edits(&ops);
}

/// The box around a table without an element of its own is filled again, and the row
/// group keeps its box. The rows from before do not stay behind.
#[test]
fn a_row_group_that_stays_leaves_no_old_rows() {
    let mut ops = long_table(80);
    ops.extend([
        Op::Element(150, "div"),
        Op::Insert(super::BODY, 150, 0),
        Op::Insert(150, 101, 0),
        Op::Style(101, "opacity", "0.5"),
        Op::Frame(true, true),
        Op::Style(241, "height", "90px"),
        Op::Frame(true, true),
        Op::Remove(240),
        Op::Frame(true, true),
    ]);
    check_edits(&ops);
}

/// A legend is not among what the fieldset lays out as its other contents.
#[test]
fn a_legend_reaches_as_far_as_what_moves_in_it() {
    let mut ops = Vec::new();
    for (name, parent, tag) in [
        (102, super::BODY, "fieldset"),
        (112, 102, "legend"),
        (118, 112, "td"),
    ] {
        ops.extend([Op::Element(name, tag), Op::Insert(parent, name, 0)]);
    }
    let turned = "rotateX(-40deg) translateZ(150px)";
    ops.extend([Op::Style(118, "transform", turned), Op::Frame(true, true)]);
    ops.extend([
        Op::Element(124, "div"),
        Op::Insert(118, 124, 0),
        Op::Frame(true, true),
    ]);
    check_edits(&ops);
}

/// The background of the root covers the page, and without one that of the body. An
/// inline box and a row have a box for theirs alone.
#[test]
fn a_background_comes_and_goes() {
    let mut ops = Vec::from(block(100, "div", super::BODY, "a"));
    ops.extend(block(110, "span", 100, "b"));
    ops.extend(block(120, "button", 100, "c"));
    for (name, parent, tag) in [
        (130, super::BODY, "table"),
        (131, 130, "tr"),
        (135, 131, "td"),
    ] {
        ops.extend([Op::Element(name, tag), Op::Insert(parent, name, 0)]);
    }
    ops.extend(block(132, "td", 131, "d"));
    ops.push(Op::Frame(true, true));
    let all = [super::HTML, super::BODY, 100, 110, 120, 130, 131, 132, 135];
    for order in [
        all,
        [135, 132, 131, 130, 120, 110, 100, super::BODY, super::HTML],
    ] {
        for value in ["rgb(0 100 200 / .5)", ""] {
            for name in order {
                ops.extend([
                    Op::Style(name, "background-color", value),
                    Op::Frame(true, true),
                ]);
            }
        }
    }
    check_edits(&ops);
}

/// A new document has no sizes of containers to start from.
#[test]
fn edits_in_containers_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_CONTAINER_SEEDS", "0..8", Most::Containers, false);
}

/// Boxes and text take these styles in place.
#[test]
fn color_edits_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_COLOR_SEEDS", "0..6", Most::Colors, false);
}

#[test]
fn color_edits_with_overlay_scrollbars_give_what_a_new_document_gives() {
    run_seeds("VELLIUM_COLOR_SEEDS", "6..10", Most::Colors, true);
}

/// What is around an anchor can get new boxes that are where the old ones were.
#[test]
fn a_box_follows_its_anchor_in_a_scroller_with_a_new_box() {
    let mut ops = Vec::new();
    let mut put = |parent, name, tag, style: &[Declaration]| {
        ops.extend([Op::Element(name, tag), Op::Insert(parent, name, 0)]);
        let style = style.iter();
        ops.extend(style.map(|&(property, value)| Op::Style(name, property, value)));
    };
    put(super::BODY, 100, "span", &[]);
    let scroller = [("overflow", "auto"), ("width", "50px"), ("height", "50px")];
    put(100, 101, "div", &scroller);
    let beside = [
        ("position", "fixed"),
        ("position-anchor", "--a"),
        ("position-area", "right"),
    ];
    put(101, 102, "div", &beside);
    let anchor = [
        ("anchor-name", "--a"),
        ("width", "80px"),
        ("height", "20px"),
    ];
    put(101, 103, "div", &anchor);
    ops.extend([
        Op::Frame(true, true),
        Op::Style(101, "display", "flow-root"),
        Op::Frame(true, true),
        Op::Scroll(101, 15.0, 0.0),
        Op::Frame(true, true),
    ]);
    check_edits(&ops);
}

/// Rows mostly take a new style without a new layout.
#[test]
fn a_table_row_that_becomes_an_anchor_gets_its_boxes() {
    let mut ops = Vec::new();
    let mut put = |parent, name, tag, style: &[Declaration]| {
        ops.extend([Op::Element(name, tag), Op::Insert(parent, name, 0)]);
        let style = style.iter();
        ops.extend(style.map(|&(property, value)| Op::Style(name, property, value)));
    };
    let beside = [
        ("position", "fixed"),
        ("position-anchor", "--a"),
        ("inset", "auto auto anchor(top) anchor(right)"),
    ];
    put(super::BODY, 102, "div", &beside);
    put(super::BODY, 101, "table", &[]);
    put(101, 103, "tr", &[("position", "relative")]);
    put(103, 104, "td", &[]);
    ops.extend([
        Op::Frame(true, true),
        Op::Style(103, "anchor-name", "--a"),
        Op::Frame(true, true),
        Op::Style(103, "anchor-name", ""),
        Op::Frame(true, true),
    ]);
    check_edits(&ops);
}

/// Its columns and its ratio give it another width than its text does.
#[test]
fn a_limit_by_content_leaves_out_the_tracks_of_a_subgrid() {
    let mut ops = block(101, "div", super::BODY, "").to_vec();
    ops.push(Op::Style(101, "display", "grid"));
    ops.push(Op::Style(101, "grid-template-columns", "auto auto"));
    ops.extend(block(103, "div", 101, ""));
    let subgrid = [
        ("display", "grid"),
        ("aspect-ratio", "2"),
        ("max-width", "max-content"),
        ("grid-template-columns", "subgrid"),
        ("grid-column", "span 2"),
    ];
    let subgrid = subgrid.into_iter();
    ops.extend(subgrid.map(|(property, value)| Op::Style(103, property, value)));
    ops.extend(block(105, "div", 103, &"every block in order ".repeat(6)));
    ops.extend(block(107, "div", 103, "every"));
    ops.extend([
        Op::Frame(true, true),
        Op::SetText(108, "every other".into()),
        Op::Frame(true, true),
    ]);
    check_edits(&ops);
}

/// The box around the anchor takes the place that the one beside it had.
#[test]
fn an_absolute_popover_in_a_line_is_beside_an_anchor_after_it() {
    let beside = [
        ("display", "inline-table"),
        ("position", "absolute"),
        ("position-anchor", "--a"),
        ("position-area", "span-all bottom"),
    ];
    let mut ops = vec![Op::Rule(
        1,
        0,
        "",
        ":nth-child(2n + 1)".into(),
        beside.to_vec(),
    )];
    let mut put = |parent, name, before| {
        ops.extend([Op::Element(name, "div"), Op::Insert(parent, name, before)]);
    };
    put(super::BODY, 101, 0);
    for name in [102, 103, 104] {
        put(101, name, 0);
    }
    put(104, 105, 0);
    ops.extend([
        Op::Style(105, "anchor-name", "--a"),
        Op::State(103, true, ElementState::POPOVER_OPEN),
        Op::Frame(true, true),
        Op::Element(106, "div"),
        Op::Style(106, "position", "relative"),
        Op::Insert(101, 106, 102),
        Op::Frame(true, true),
    ]);
    check_edits(&ops);
}

#[test]
fn a_fieldset_has_its_new_width_when_its_legend_follows_that() {
    let rule = vec![
        ("container-type", "inline-size"),
        ("width", "calc(100cqi - 9px)"),
    ];
    check_edits(&[
        Op::Rule(0, 0, "", ".d".into(), rule),
        Op::Element(102, "fieldset"),
        Op::Attribute(102, "class", Some("d".into())),
        Op::Insert(super::BODY, 102, 0),
        Op::Element(104, "legend"),
        Op::Insert(102, 104, 0),
        Op::Element(118, "div"),
        Op::Insert(104, 118, 0),
        Op::Frame(true, true),
        Op::Style(102, "width", "200px"),
        Op::Attribute(118, "class", Some("d".into())),
        Op::Frame(true, true),
    ]);
}

/// Lines that were kept give a box with hyphens the width that new lines do, also where
/// an indent makes its text narrower than its letters.
#[test]
fn kept_lines_of_hyphenated_text_give_the_same_width() {
    let boxes = vec![("hyphens", "auto"), ("display", "-webkit-box")];
    let mut edits = vec![
        Op::Rule(0, 4, "", ":has(> .c)".into(), vec![("text-indent", "-9px")]),
        Op::Rule(1, 4, "", "p".into(), boxes),
        Op::Element(101, "div"),
        Op::Insert(5, 101, 0),
        Op::Element(104, "p"),
        Op::Attribute(104, "lang", Some("nn".into())),
        Op::Insert(101, 104, 0),
    ];
    edits.extend(block(107, "p", 104, "a"));
    edits.extend([
        Op::Element(112, "div"),
        Op::Attribute(112, "class", Some("c".into())),
        Op::Insert(107, 112, 0),
        Op::Frame(true, true),
    ]);
    edits.extend(block(128, "div", 112, "a\t\t漢rder\t\tkeeps"));
    edits.push(Op::Frame(true, true));
    check_edits(&edits);
}

/// Its scrollbar has the full width where the content of the cell is measured.
#[test]
fn a_scroller_that_is_half_as_wide_as_its_cell_keeps_its_width() {
    check_edits(&[
        Op::Element(101, "table"),
        Op::Insert(super::BODY, 101, 0),
        Op::Element(102, "tr"),
        Op::Insert(101, 102, 0),
        Op::Element(103, "td"),
        Op::Insert(102, 103, 0),
        Op::Element(104, "div"),
        Op::Style(104, "overflow", "scroll"),
        Op::Style(104, "width", "50%"),
        Op::Insert(103, 104, 0),
        Op::Element(105, "div"),
        Op::Style(105, "height", "400px"),
        Op::Insert(super::BODY, 105, 0),
        Op::Frame(true, true),
        Op::Resize(438.0, 300.0),
        Op::Frame(true, true),
    ]);
}

/// It is measured in other ways beside text than after a block.
#[test]
fn a_floated_item_among_text_is_as_wide_as_its_marker() {
    check_edits(&[
        Op::Element(102, "li"),
        Op::Style(102, "float", "left"),
        Op::Insert(super::BODY, 102, 0),
        Op::Element(104, "div"),
        Op::Insert(102, 104, 0),
        Op::Text(103, "a".into()),
        Op::Insert(super::BODY, 103, 0),
        Op::Frame(true, true),
        Op::Element(109, "div"),
        Op::Insert(super::BODY, 109, 103),
        Op::Frame(true, true),
    ]);
}

/// The body is in a line of the root element then.
#[test]
fn the_body_scrolls_the_window_from_the_top_layer_too() {
    check_edits(&[
        Op::Element(102, "div"),
        Op::Insert(super::BODY, 102, 0),
        Op::Element(104, "style"),
        Op::Text(
            105,
            ":hover::before { grid-template-columns: repeat(3, auto); content: ''; }".into(),
        ),
        Op::Insert(104, 105, 0),
        Op::Insert(102, 104, 0),
        Op::Attribute(super::BODY, "popover", Some("manual".into())),
        Op::State(super::BODY, true, ElementState::POPOVER_OPEN),
        Op::Frame(true, true),
        Op::State(2, true, ElementState::HOVER),
        Op::Frame(false, true),
    ]);
}

/// The height of its content is measured at more than one width.
#[test]
fn an_item_as_high_as_its_content_keeps_its_children_wide() {
    check_edits(&[
        Op::Rule(1, 0, "", ":only-child".into(), vec![("height", "150px"), ("max-height", "min-content")]),
        Op::Rule(1, 0, "", ".h".into(), vec![("display", "inline-block")]),
        Op::Element(106, "slot"),
        Op::Insert(super::BODY, 106, 0),
        Op::Element(107, "style"),
        Op::Attribute(107, "class", Some("h".into())),
        Op::Text(108, ":not(:has(.b)) + :has(:hover) { box-sizing: border-box; align-self: flex-end; min-height: 0; }".into()),
        Op::Insert(107, 108, 0),
        Op::Insert(106, 107, 0),
        Op::Element(109, "td"),
        Op::Insert(106, 109, 0),
        Op::Element(110, "li"),
        Op::Insert(109, 110, 0),
        Op::Element(112, "tbody"),
        Op::Insert(106, 112, 0),
        Op::Element(117, "div"),
        Op::Insert(110, 117, 0),
        Op::Text(123, "block layout".into()),
        Op::Insert(112, 123, 0),
        Op::Attribute(106, "class", Some("h".into())),
        Op::Style(109, "vertical-align", "top"),
        Op::Frame(false, true),
        Op::Attribute(107, "class", Some("".into())),
        Op::Frame(false, false),
    ]);
}

/// The boxes between the clamped one and the item are laid out again as well.
#[test]
fn an_ellipsis_stays_when_a_box_comes_after_the_lines_of_an_item() {
    check_edits(&[
        Op::Rule(0, 0, "", "@counter-style own".into(), vec![("symbols", "o i")]),
        Op::Element(103, "div"),
        Op::Insert(super::BODY, 103, 0),
        Op::Element(113, "div"),
        Op::Insert(103, 113, 0),
        Op::Element(130, "div"),
        Op::Insert(113, 130, 0),
        Op::Element(133, "div"),
        Op::Style(133, "display", "grid"),
        Op::Element(134, "div"),
        Op::Insert(133, 134, 0),
        Op::Element(135, "div"),
        Op::Insert(134, 135, 0),
        Op::Element(137, "div"),
        Op::Insert(134, 137, 0),
        Op::Insert(130, 133, 0),
        Op::Style(134, "display", "-webkit-box"),
        Op::Style(134, "-webkit-box-orient", "vertical"),
        Op::Style(134, "-webkit-line-clamp", "2"),
        Op::Resize(442.0, 410.0),
        Op::Shadow(179, 137),
        Op::Adopt(179, vec![0, 2]),
        Op::Element(185, "li"),
        Op::Text(186, "continues every of continues continues of every continues in every every in continues every of continues continues of every".into()),
        Op::Insert(185, 186, 0),
        Op::Insert(135, 185, 0),
        Op::Frame(false, true),
        Op::Resize(551.0, 410.0),
        Op::Frame(true, true),
        Op::Rule(2, 2, "", "slot".into(), vec![("text-transform", "capitalize")]),
        Op::Frame(true, true),
        Op::Element(187, "td"),
        Op::Insert(134, 187, 137),
        Op::Frame(true, false),
    ]);
}

/// A cell in a hidden row stays hidden when it gets another style.
#[test]
fn a_cell_in_a_hidden_row_stays_hidden_after_an_edit() {
    check_edits(&[
        Op::Rule(1, 0, "", ".f".into(), vec![("visibility", "collapse")]),
        Op::Element(101, "div"),
        Op::Attribute(101, "class", Some("f".into())),
        Op::Insert(super::BODY, 101, 0),
        Op::Element(1020, "td"),
        Op::Insert(101, 1020, 0),
        Op::Frame(true, true),
        Op::Style(1020, "text-align", "right"),
        Op::Frame(false, true),
    ]);
}

/// Content that a rule generates in a row is a cell, so the table around it changes.
#[test]
fn a_row_of_a_long_table_gets_generated_content() {
    let mut ops = vec![
        Op::Rule(0, 0, "", ".a::before".into(), vec![("content", "'x'")]),
        Op::Element(101, "table"),
        Op::Insert(super::BODY, 101, 0),
        Op::Element(102, "tbody"),
        Op::Insert(101, 102, 0),
    ];
    for row in 0..80 {
        let (row, cell, text) = (200 + row * 3, 201 + row * 3, 202 + row * 3);
        ops.extend([
            Op::Element(row, "tr"),
            Op::Insert(102, row, 0),
            Op::Element(cell, "td"),
            Op::Insert(row, cell, 0),
            Op::Text(text, "of note".into()),
            Op::Insert(cell, text, 0),
        ]);
    }
    ops.push(Op::Frame(true, true));
    for class in [Some("a".to_owned()), None] {
        ops.push(Op::Attribute(230, "class", class));
        ops.push(Op::Frame(true, true));
    }
    check_edits(&ops);
}

/// The text of generated content is in its place however often its box is laid out.
#[test]
fn generated_text_stays_in_its_box_when_the_control_around_it_grows() {
    check_edits(&[
        Op::Rule(
            1,
            0,
            "",
            ":only-child::before".into(),
            vec![("content", "'x'")],
        ),
        Op::Element(118, "fieldset"),
        Op::Insert(super::BODY, 118, 0),
        Op::Element(135, "input"),
        Op::Attribute(135, "type", Some("date".into())),
        Op::Shadow(136, 135),
        Op::Element(137, "div"),
        Op::Insert(136, 137, 0),
        Op::Text(146, String::new()),
        Op::Insert(137, 146, 0),
        Op::Insert(118, 135, 0),
        Op::Style(135, "line-height", "2"),
        Op::Frame(true, false),
        Op::SetText(146, "every".into()),
        Op::Frame(true, true),
    ]);
}

/// Generated content with nothing in it puts no positioned box on a line.
#[test]
fn a_positioned_box_comes_after_empty_generated_content() {
    check_edits(&[
        Op::Rule(0, 1, "", ".f".into(), vec![("position", "fixed")]),
        Op::Rule(0, 3, "", ".g::before".into(), vec![("content", "''")]),
        Op::Element(108, "div"),
        Op::Attribute(108, "class", Some("g".into())),
        Op::Insert(super::BODY, 108, 0),
        Op::Element(121, "div"),
        Op::Insert(108, 121, 0),
        Op::Frame(true, true),
        Op::Element(119, "div"),
        Op::Attribute(119, "class", Some("f".into())),
        Op::Insert(108, 119, 121),
        Op::Frame(true, true),
    ]);
}

/// A fixed box stays where it is once the box that contained it no longer does, also for
/// assistive technology.
#[test]
fn a_fixed_box_stops_scrolling_when_nothing_contains_it() {
    check_edits(&[
        Op::Rule(
            0,
            0,
            "@media (min-width: 600px)",
            ".g".into(),
            vec![("will-change", "transform")],
        ),
        Op::Style(super::BODY, "width", "1000px"),
        Op::Style(super::BODY, "height", "1000px"),
        Op::Element(102, "div"),
        Op::Attribute(102, "class", Some("g".into())),
        Op::Insert(super::BODY, 102, 0),
        Op::Element(977, "div"),
        Op::Text(978, "a".into()),
        Op::Insert(977, 978, 0),
        Op::Style(977, "position", "fixed"),
        Op::Insert(102, 977, 0),
        Op::Frame(true, true),
        Op::Resize(446.0, 480.0),
        Op::Scroll(2, 22.0, 53.25),
        Op::Frame(true, true),
    ]);
}

/// What is in a box with a ratio is measured without moving, here in a button that
/// centers it.
#[test]
fn text_in_a_box_with_a_ratio_stays_in_the_middle() {
    check_edits(&[
        Op::Rule(
            1,
            0,
            "",
            ":only-child::before".into(),
            vec![("content", "'x'")],
        ),
        Op::Rule(
            1,
            2,
            "",
            ":nth-child(2n + 1)".into(),
            vec![("aspect-ratio", "2")],
        ),
        Op::Element(101, "button"),
        Op::Insert(super::BODY, 101, 0),
        Op::Element(102, "div"),
        Op::Insert(101, 102, 0),
        Op::Text(104, "block layout".into()),
        Op::Insert(101, 104, 0),
        Op::Element(105, "ul"),
        Op::Element(107, "div"),
        Op::Insert(101, 107, 0),
        Op::Element(126, "li"),
        Op::Insert(107, 126, 0),
        Op::Frame(true, false),
        Op::Insert(102, 105, 103),
        Op::Frame(true, true),
    ]);
}

/// The lines that a clamped box cuts are those of the width it has now.
#[test]
fn a_clamped_box_keeps_its_baselines_when_the_window_gets_wider() {
    check_edits(&[
        Op::Rule(0, 0, "", ":not(:has(.b))".into(), vec![("max-height", "min-content")]),
        Op::Element(101, "div"),
        Op::Insert(super::BODY, 101, 0),
        Op::Element(107, "div"),
        Op::Insert(101, 107, 0),
        Op::Element(113, "slot"),
        Op::Insert(107, 113, 0),
        Op::Element(138, "div"),
        Op::Element(153, "div"),
        Op::Insert(138, 153, 0),
        Op::Style(153, "display", "grid"),
        Op::Element(156, "div"),
        Op::Insert(153, 156, 0),
        Op::Style(156, "display", "-webkit-box"),
        Op::Style(156, "-webkit-box-orient", "vertical"),
        Op::Style(156, "-webkit-line-clamp", "2"),
        Op::Text(157, "order a typing order order typing a order keeps a a keeps order a typing order order typing a order keeps a a menneskerettigheter".into()),
        Op::Insert(156, 157, 0),
        Op::Insert(113, 138, 0),
        Op::Element(158, "details"),
        Op::Element(162, "summary"),
        Op::Insert(158, 162, 0),
        Op::Insert(156, 158, 0),
        Op::Frame(true, true),
        Op::Resize(631.0, 480.0),
        Op::Frame(true, true),
    ]);
}

/// A table answers first how wide it is beside the float, and goes by it or not.
#[test]
fn a_table_beside_a_float_gets_the_width_that_it_has_there_anew() {
    check_edits(&[
        Op::Style(super::BODY, "width", "400px"),
        Op::Style(super::BODY, "overflow", "hidden"),
        Op::Element(101, "div"),
        Op::Style(101, "float", "left"),
        Op::Style(101, "width", "300px"),
        Op::Style(101, "height", "30px"),
        Op::Insert(super::BODY, 101, 0),
        Op::Element(102, "table"),
        Op::Insert(super::BODY, 102, 0),
        Op::Element(103, "textarea"),
        Op::Insert(102, 103, 0),
        Op::Frame(true, true),
        Op::Style(103, "width", "50%"),
        Op::Frame(true, true),
    ]);
}

#[test]
fn a_table_that_gets_narrower_goes_beside_a_float() {
    check_edits(&[
        Op::Style(super::BODY, "width", "375px"),
        Op::Element(116, "div"),
        Op::Style(116, "float", "right"),
        Op::Style(116, "width", "287px"),
        Op::Style(116, "height", "30px"),
        Op::Insert(super::BODY, 116, 0),
        Op::Element(130, "table"),
        Op::Element(133, "tr"),
        Op::Insert(130, 133, 0),
        Op::Element(134, "td"),
        Op::Insert(133, 134, 0),
        Op::Text(135, "while note continues while while continues note while every note note every while note continues while while continues note while every note".into()),
        Op::Insert(134, 135, 0),
        Op::Element(136, "td"),
        Op::Insert(133, 136, 0),
        Op::Insert(super::BODY, 130, 0),
        Op::Frame(false, true),
        Op::Remove(136),
        Op::Frame(false, true),
    ]);
}

#[test]
fn a_cell_keeps_its_scrollbars_when_its_row_gets_a_style() {
    check_edits(&[
        Op::Rule(
            1,
            0,
            "",
            ":not(.a)::before".into(),
            vec![("position", "absolute"), ("content", "'x'")],
        ),
        Op::Rule(
            1,
            2,
            "",
            ":nth-child(2n + 1)".into(),
            vec![("position", "sticky")],
        ),
        Op::Element(118, "div"),
        Op::Insert(super::BODY, 118, 0),
        Op::Element(119, "div"),
        Op::Insert(118, 119, 0),
        Op::Element(120, "div"),
        Op::Insert(119, 120, 0),
        Op::Element(123, "tr"),
        Op::Element(124, "div"),
        Op::Insert(123, 124, 0),
        Op::Insert(119, 123, 0),
        Op::Element(126, "tr"),
        Op::Element(127, "td"),
        Op::Insert(126, 127, 0),
        Op::Element(128, "tr"),
        Op::Insert(119, 128, 0),
        Op::Text(145, "".into()),
        Op::Insert(127, 145, 0),
        Op::Element(146, "a"),
        Op::Insert(127, 146, 0),
        Op::Element(156, "div"),
        Op::Attribute(156, "class", Some("b".into())),
        Op::Insert(127, 156, 0),
        Op::Element(158, "textarea"),
        Op::Insert(124, 158, 0),
        Op::Insert(119, 126, 112),
        Op::SetText(145, "in of while in in while".into()),
        Op::Rule(
            0,
            1,
            "",
            ":has(.b)".into(),
            vec![("overflow-y", "auto"), ("max-width", "50px")],
        ),
        Op::Frame(false, true),
        Op::Attribute(127, "class", Some("b".into())),
        Op::Frame(true, true),
    ]);
}

/// The place of a box does not change with the margin after it.
#[test]
fn auto_margins_follow_an_item_that_comes_after() {
    check_edits(&[
        Op::Element(101, "div"),
        Op::Style(101, "display", "flex"),
        Op::Insert(super::BODY, 101, 0),
        Op::Element(102, "div"),
        Op::Style(102, "width", "50px"),
        Op::Style(102, "margin-right", "auto"),
        Op::Insert(101, 102, 0),
        Op::Frame(true, true),
        Op::Element(103, "div"),
        Op::Style(103, "width", "70px"),
        Op::Insert(101, 103, 0),
        Op::Frame(true, true),
    ]);
}

/// The value of a transition takes the place of what the rules say, and that can depend on
/// the window, a container or the parent.
#[test]
fn lengths_follow_what_they_depend_on_after_a_transition() {
    let transition = ("transition", "all .2s");
    let window = [[640.0, 400.0], [640.0, 300.0], [640.0, 200.0]];
    let window = window.map(|[width, height]| Op::Resize(width, height));
    let parent =
        |property, values: [&'static str; 3]| values.map(|value| Op::Style(100, property, value));
    let widths = parent("width", ["400px", "300px", "200px"]);
    let margins = parent("margin-left", ["20px", "30px", "40px"]);
    for (selector, margin, edits) in [
        (".a", "10vh", window.clone()),
        (".a", "10cqb", window.clone()),
        (".a::before", "10vh", window),
        (".a", "10cqi", widths),
        (".a", "inherit", margins),
    ] {
        let style = vec![
            ("content", "'x'"),
            ("display", "block"),
            ("margin-left", margin),
            transition,
        ];
        let mut ops = vec![
            Op::Rule(0, 0, "", selector.into(), style),
            Op::Element(100, "div"),
            Op::Insert(super::BODY, 100, 0),
            Op::Element(101, "div"),
            Op::Attribute(101, "class", Some("a".into())),
            Op::Insert(100, 101, 0),
        ];
        if margin == "10cqi" {
            ops.push(Op::Style(100, "container-type", "inline-size"));
        }
        ops.push(Op::Frame(true, true));
        for edit in edits {
            ops.extend([edit, Op::Frame(true, true)]);
        }
        check_edits(&ops);
    }
}

/// An element that has no such pseudo-element yet still asks the question.
#[test]
fn pseudo_elements_come_when_a_container_query_goes_by_the_window() {
    for (selector, declaration) in [
        (".a::before", ("content", "'x'")),
        (".a::first-letter", ("padding", "3px")),
    ] {
        let mut ops = vec![
            Op::Rule(
                0,
                0,
                "@container (width > 30vw)",
                selector.into(),
                vec![declaration],
            ),
            Op::Element(100, "div"),
            Op::Style(100, "container-type", "inline-size"),
            Op::Style(100, "width", "150px"),
            Op::Insert(super::BODY, 100, 0),
        ];
        ops.extend(block(101, "div", 100, "text"));
        ops.extend([
            Op::Attribute(101, "class", Some("a".into())),
            Op::Frame(true, true),
            Op::Resize(300.0, 400.0),
            Op::Frame(true, true),
        ]);
        check_edits(&ops);
    }
}
