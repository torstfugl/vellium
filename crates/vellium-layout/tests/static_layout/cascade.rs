// SPDX-License-Identifier: MIT
//! Style edits that Stylo cascades only in part give each element the style
//! that it has in a document styled from nothing.
//!
//! `VELLIUM_LAYOUT_SEEDS=100..200` runs other seeds than the usual few.
use std::{collections::BTreeMap, fmt::Write};

use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId,
    engine::{DocumentEngine, Pseudo, Query},
    journal::{ElementState as State, Opcode},
    render::resource_channel,
};

use super::{
    BODY, Fixture, HTML,
    editor::Edits,
    incremental::{Random, dump_resolved},
    query_tests::input,
    stack_tests::within,
};

/// What a child can take from its parent: reset and inherited properties, and
/// values that depend on the display, font or colors around.
const DECLARATIONS: &[(&str, &[&str])] = &[
    (
        "display",
        &[
            "block",
            "inline",
            "flex",
            "grid",
            "contents",
            "none",
            "inline-flex",
            "inherit",
            "table",
            "list-item",
        ],
    ),
    ("position", &["static", "relative", "absolute", "inherit"]),
    ("float", &["left", "none", "inherit"]),
    (
        "width",
        &[
            "auto",
            "32px",
            "50%",
            "5em",
            "3rem",
            "inherit",
            "var(--w, 41px)",
        ],
    ),
    ("height", &["auto", "2lh", "40px", "inherit"]),
    ("min-width", &["inherit", "2ch", "0"]),
    ("margin-left", &["0", "1em", "3px", "inherit"]),
    ("padding-left", &["0", "0.5em", "4px", "inherit"]),
    ("border-left-width", &["0", "2px", "inherit"]),
    ("border-left-style", &["none", "solid", "inherit"]),
    ("border-left-color", &["currentcolor", "red", "inherit"]),
    (
        "background-color",
        &["transparent", "currentcolor", "var(--c)", "inherit"],
    ),
    ("overflow-x", &["visible", "hidden", "clip", "inherit"]),
    ("overflow-y", &["visible", "hidden", "inherit"]),
    ("opacity", &["1", "0", "0.5", "inherit"]),
    (
        "transform",
        &["none", "translateX(1em)", "scale(0.5)", "inherit"],
    ),
    ("z-index", &["auto", "2", "inherit"]),
    ("order", &["0", "3", "inherit"]),
    ("flex-grow", &["0", "2", "inherit"]),
    ("align-items", &["normal", "center", "inherit"]),
    ("align-self", &["auto", "end", "inherit"]),
    (
        "justify-items",
        &["normal", "legacy center", "legacy", "inherit"],
    ),
    ("vertical-align", &["baseline", "top", "0.3em", "inherit"]),
    ("text-decoration-line", &["none", "underline", "inherit"]),
    (
        "text-decoration-color",
        &["currentcolor", "green", "inherit"],
    ),
    (
        "color",
        &["blue", "var(--c, teal)", "currentcolor", "inherit", "unset"],
    ),
    ("font-size", &["11px", "1.5em", "larger", "2rem", "inherit"]),
    ("font-weight", &["bold", "bolder", "inherit"]),
    ("font-family", &["monospace", "sans-serif", "inherit"]),
    ("line-height", &["2", "150%", "30px", "inherit"]),
    ("letter-spacing", &["1px", "0.1em", "inherit"]),
    (
        "text-align",
        &["center", "right", "match-parent", "inherit"],
    ),
    ("text-indent", &["1em", "10%", "inherit"]),
    ("white-space-collapse", &["collapse", "preserve"]),
    ("direction", &["ltr", "rtl", "inherit"]),
    ("cursor", &["pointer", "auto", "inherit"]),
    ("pointer-events", &["none", "auto", "inherit"]),
    ("color-scheme", &["light", "dark", "inherit"]),
    (
        "outline-color",
        &["light-dark(red, blue)", "currentcolor", "inherit"],
    ),
    ("visibility", &["visible", "hidden", "inherit"]),
    ("list-style-type", &["disc", "decimal", "inherit"]),
    ("list-style-position", &["inside", "outside"]),
    ("--c", &["purple", "orange", "inherit", "initial"]),
    ("--w", &["17px", "2em", "inherit", "initial"]),
    ("--own", &["12px", "3em", "inherit", "initial"]),
    ("--away", &["1", "2"]),
    ("row-gap", &["var(--own)", "normal", "inherit"]),
    ("content", &["'x'", "none", "inherit"]),
    ("all", &["unset", "inherit", "initial"]),
];

/// More of what elements that are alike have of their own.
const MORE: &[(&str, &[&str])] = &[
    ("top", &["3px", "var(--w)", "2em"]),
    ("width", &["40px", "3em", "var(--away)", "10vw"]),
    ("position", &["absolute", "relative"]),
    ("float", &["left", "none"]),
    ("overflow-x", &["scroll", "visible"]),
    ("text-align", &["-webkit-center", "start"]),
    ("--away", &["1", "2", "3"]),
    ("--w", &["4px", "5px"]),
];

const CSS: &str = "
    @property --own { syntax: '<length>'; inherits: false; initial-value: 5px }
    body { margin: 0; font: 15px/1.5 sans-serif }
    .p::before { content: 'b'; width: inherit; display: inherit; opacity: inherit }
    .p::after { content: 'a'; border-left: inherit; margin-left: 1em }
    .a { width: inherit; border-left: inherit } .b { display: flex; opacity: 0.4 }
    .c { all: inherit } .d { transform: translateX(3px); height: inherit }";

const CLASSES: [&str; 5] = ["a", "b", "c", "d", "p"];

const TAGS: [&str; 7] = ["div", "div", "span", "p", "li", "button", "table"];

#[derive(Default)]
struct Element {
    parent: usize,
    tag: &'static str,
    class: String,
    has_states: bool,
    style: BTreeMap<&'static str, &'static str>,
}

struct Page<'a> {
    engine: StaticDocument<'a>,
    edits: Edits,
    ids: Vec<u32>,
    _updates: std::sync::mpsc::Receiver<vellium_types::render::ResourceMessage>,
}

/// Sets all inline styles, with an `all` first, as it resets what is before it.
fn inline(edits: &mut Edits, id: u32, element: &Element) {
    let all = element.style.get_key_value("all");
    let others = element.style.iter().filter(|(name, _)| **name != "all");
    for (property, value) in all.into_iter().chain(others) {
        edits.inline_style(id, property, value);
    }
}

/// Sets the classes. Those that start with a colon are states instead:
/// `:good` and `:bad` for the validity of a custom element in a form, and any
/// other name for its CustomStateSet.
fn classes(edits: &mut Edits, id: u32, element: &Element) {
    let (states, classes): (Vec<_>, Vec<_>) = element
        .class
        .split_whitespace()
        .partition(|name| name.starts_with(':'));
    edits.attribute(id, "class", &classes.join(" "));
    if element.has_states {
        let bad = states.contains(&":bad");
        let mut value = 0;
        if bad || states.contains(&":good") {
            value |= State::FORM_ASSOCIATED.bits();
        }
        if bad {
            value |= State::INVALID.bits();
        }
        let mask = State::FORM_ASSOCIATED.bits() | State::INVALID.bits();
        edits.record(Opcode::SetState, id, value, mask);
        let names: Vec<_> = states.iter().map(|name| &name[1..]).collect();
        match names.is_empty() {
            true => edits.remove_attribute(id, "-vellium-states"),
            false => edits.attribute(id, "-vellium-states", &names.join(" ")),
        }
    }
}

/// Ids only depend on the elements, so they are the same in each page.
fn open<'a>(pack: &'a vellium_assets::Pack, elements: &[Element]) -> Page<'a> {
    let (send, updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let engine = StaticDocument::from_pack(pack, url, send).unwrap();
    let mut edits = Edits::new();
    let mut ids = vec![HTML, BODY];
    for element in &elements[2..] {
        let id = edits.element(ids[element.parent], element.tag, &[]);
        ids.push(id);
        edits.text(id, "wo rd");
    }
    for (element, &id) in elements.iter().zip(&ids) {
        classes(&mut edits, id, element);
        inline(&mut edits, id, element);
    }
    Page {
        engine,
        edits,
        ids,
        _updates: updates,
    }
}

impl Page<'_> {
    fn styles(&mut self) -> Vec<String> {
        let frame = input();
        self.edits.flush(&mut [&mut self.engine]);
        self.engine.update_layout(&frame).unwrap();
        let mut lines = Vec::new();
        for &id in &self.ids {
            for pseudo in [
                None,
                Some(Pseudo::Before),
                Some(Pseudo::After),
                Some(Pseudo::Marker),
            ] {
                let mut line = format!("{id} {pseudo:?}");
                for (property, _) in DECLARATIONS {
                    if *property == "all" {
                        continue;
                    }
                    let query = Query::ComputedStyle {
                        node: NodeId::from_raw(id),
                        pseudo,
                        property,
                    };
                    let value = self.engine.query(&frame, query).unwrap();
                    write!(line, "\n    {property}: {value:?}").unwrap();
                }
                lines.push(line);
            }
        }
        lines.extend(
            dump_resolved(self.engine.snapshot().0)
                .lines()
                .map(str::to_owned),
        );
        lines
    }
}

fn differs(edited: &[String], built: &[String]) -> Option<String> {
    let lines = |all: &[String]| {
        all.iter()
            .flat_map(|l| l.lines())
            .map(str::to_owned)
            .collect()
    };
    let (a, b): (Vec<String>, Vec<String>) = (lines(edited), lines(built));
    let mut owner = String::new();
    for (a, b) in a.iter().zip(&b) {
        if !a.starts_with(' ') {
            owner.clone_from(a);
        }
        if a != b && !within(a, b, 0.02) {
            let owner: String = owner.chars().take(80).collect();
            return Some(format!("{owner}\n  edited {a}\n  built  {b}"));
        }
    }
    (a.len() != b.len()).then(|| format!("{} lines, not {}", a.len(), b.len()))
}

/// Runs a seed, and gives the edits up to the first frame that differs. With
/// `repeated`, what is in the body is there several times, and most edits are to
/// the page or to the inline style of one of them.
fn run(
    pack: &vellium_assets::Pack,
    classes: &[&str],
    repeated: bool,
    seed: u64,
) -> (usize, Option<String>) {
    let mut random = Random(seed);
    let mut elements = vec![
        Element {
            tag: "html",
            ..Default::default()
        },
        Element {
            tag: "body",
            ..Default::default()
        },
    ];
    for index in 2..random.below(12) + 5 {
        let parent = (index - 1).saturating_sub(random.below(3)).max(1);
        elements.push(Element {
            parent,
            tag: random.pick(&TAGS),
            ..Default::default()
        });
    }
    let change = |random: &mut Random, elements: &mut [Element]| {
        let mut at = random.below(elements.len());
        if repeated && elements.len() > 40 && random.below(2) == 0 {
            at = random.below(2);
        }
        let element = &mut elements[at];
        if random.below(4) == 0 {
            element.class = random.pick(classes).to_owned();
            element.has_states = classes.iter().any(|name| name.starts_with(':'));
            if random.below(2) == 0 {
                element.class += " ";
                element.class += random.pick(classes);
            }
            return (at, None);
        }
        let (property, values) = if repeated && random.below(4) == 0 {
            random.pick(MORE)
        } else {
            random.pick(DECLARATIONS)
        };
        // An `all` or a `display` of the page itself leaves little to compare.
        if property == "all" && random.below(3) > 0 || property == "display" && at < 2 {
            return (at, None);
        }
        let value = if random.below(4) == 0 {
            ""
        } else {
            random.pick(values)
        };
        if value.is_empty() {
            if element.style.contains_key("all") {
                return (at, None);
            }
            element.style.remove(property);
        } else {
            element.style.insert(property, value);
        }
        (at, Some((property, value)))
    };
    for _ in 0..random.below(30) {
        change(&mut random, &mut elements);
    }
    if repeated {
        let part = elements.len() - 2;
        for _ in 0..40_usize.div_ceil(part) {
            let start = elements.len() - part;
            for index in start..start + part {
                let of = &elements[index];
                let parent = if of.parent < 2 {
                    of.parent
                } else {
                    of.parent + part
                };
                elements.push(Element {
                    parent,
                    tag: of.tag,
                    class: of.class.clone(),
                    has_states: of.has_states,
                    style: of.style.clone(),
                });
            }
        }
        for _ in 0..random.below(20) {
            change(&mut random, &mut elements);
        }
    }
    let mut page = open(pack, &elements);
    page.styles();
    let mut log = String::new();
    for frame in 1..=6 {
        for _ in 0..random.below(3) + 1 {
            let (at, edit) = change(&mut random, &mut elements);
            let id = page.ids[at];
            self::classes(&mut page.edits, id, &elements[at]);
            if let Some((property, value)) = edit {
                if property == "all" {
                    page.edits.remove_attribute(id, "style");
                    inline(&mut page.edits, id, &elements[at]);
                } else {
                    page.edits.inline_style(id, property, value);
                }
            }
            writeln!(
                log,
                "frame {frame}: {id} {edit:?} class {}",
                elements[at].class
            )
            .unwrap();
        }
        let edited = page.styles();
        let built = open(pack, &elements).styles();
        if let Some(text) = differs(&edited, &built) {
            let mut tree = String::new();
            for (element, id) in elements.iter().zip(&page.ids) {
                writeln!(
                    tree,
                    "{id} <{}> in {} class '{}' {:?}",
                    element.tag, page.ids[element.parent], element.class, element.style
                )
                .unwrap();
            }
            return (frame, Some(format!("seed {seed}\n{tree}{log}{text}")));
        }
    }
    (6, None)
}

/// Runs a range of seeds, and those in `more` unless the environment has others.
fn compare(css: &str, classes: &[&str], seeds: &str, more: &[u64]) {
    compare_pages(css, classes, false, seeds, more);
}

fn compare_pages(css: &str, classes: &[&str], repeated: bool, seeds: &str, more: &[u64]) {
    let pack = Fixture::new(css).pack();
    let others = std::env::var("VELLIUM_LAYOUT_SEEDS").ok();
    let more = if others.is_some() { &[] } else { more };
    let seeds = others.unwrap_or_else(|| seeds.into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    let mut frames = 0;
    let mut failures = Vec::new();
    for seed in (from.parse::<u64>().unwrap()..to.parse().unwrap()).chain(more.iter().copied()) {
        let (ran, failure) = run(&pack, classes, repeated, seed);
        frames += ran;
        failures.extend(failure);
    }
    let count = failures.len();
    assert!(
        count == 0,
        "{count} in {frames} frames\n{}",
        failures.join("\n\n")
    );
}

#[test]
fn style_edits_match_a_document_styled_from_nothing() {
    // The last two differed once.
    compare(CSS, &CLASSES, "0..40", &[341, 425]);
}

fn variables() -> String {
    format!(
        "{CSS}
        .u {{ width: var(--w, 9px); color: var(--c, teal); opacity: var(--own) }}
        .u {{ margin-inline: var(--w, 3px) 2px; border-inline-start: var(--own) solid var(--c, red) }}
        .v {{ background: linear-gradient(var(--c, blue), color-mix(in oklch, var(--c, red) 12%, white)) }}
        .v {{ font-size: calc(var(--away, 1) * 11px); height: calc(var(--w, 1em) + 1lh); --c: olive }}
        .w {{ width: attr(class, var(--w)); min-width: var(--none, var(--w)); display: var(--none) }}
        .w {{ padding-left: var(--away); --w: var(--own) }}
        .u::before, .v::before {{ content: 'v'; width: var(--w, 3em); color: var(--c) }}"
    )
}

/// Rules with variables, for elements that share a parent or have variables of
/// their own. A debug build compares each kept value with a new one.
#[test]
fn style_edits_match_with_variables_in_rules() {
    let css = variables();
    compare(
        &css,
        &["a", "c", "p", "u", "u", "v", "v", "w"],
        "0..40",
        &[],
    );
}

/// Elements that are alike but for an inline style on some of them or around
/// them. They share styles and parts of them, which a debug build compares with
/// what the cascade gives.
#[test]
fn style_edits_match_where_elements_repeat() {
    compare_pages(
        &variables(),
        &["a", "b", "c", "d", "p", "u", "u", "v", "v", "w"],
        true,
        "0..30",
        &[],
    );
}

/// Rules that match by the states and the validity of custom elements, of the
/// element itself and of those around it.
#[test]
fn style_edits_match_with_custom_states() {
    let css = format!(
        "{CSS}
        :state(on) {{ width: 23px; color: teal }}
        :state(on)::before {{ content: 's'; opacity: 0.3 }}
        :state(on) + * {{ min-width: 13px; display: flex }}
        :state(on):not(:state(in)) .a, :not(:state(on)) > .c {{ font-size: 19px }}
        :has(> :state(in)) {{ height: 77px }}
        .b:has(~ :state(on)) {{ margin-left: 9px }}
        :state(in) ~ :nth-child(even of :state(on)) {{ letter-spacing: 2px }}
        :invalid {{ border-left: 3px solid red }}
        :valid + * {{ padding-left: 6px }}
        :has(:invalid) > .d {{ text-indent: 8px }}"
    );
    compare(
        &css,
        &[
            "a", "b", "c", "d", "p", ":on", ":on", ":in", ":good", ":bad",
        ],
        "0..40",
        &[],
    );
}
