// SPDX-License-Identifier: MIT
//! `@starting-style` and discrete transitions, the top layer while something
//! leaves it, `@import`, and the markers of `@counter-style`.

use std::time::Duration;

use vellium_layout::StaticDocument;
use vellium_types::{
    engine::{
        AnimationEventType as Event, DecodedBatch, DocumentEngine, FrameInput, Pseudo, Query,
        QueryValue,
    },
    fragment::FragmentKind,
    journal::{AtomKind, ElementState, Opcode, Record},
    render::resource_channel,
};

use super::{BODY, Fixture, NodeId, query_tests::input};

const CLASS: u32 = 1000;
const DIV: u32 = 1001;
const MADE: u32 = 500;

struct Page<'a> {
    engine: StaticDocument<'a>,
    first: FrameInput<'static>,
}

fn record(op: Opcode, a: u32, b: u32, c: u32) -> Record {
    Record {
        op,
        flags: 0,
        a,
        b,
        c,
    }
}

impl Page<'_> {
    fn at(&self, ms: u64) -> FrameInput<'static> {
        let mut frame = self.first.clone();
        frame.tick.vsync += Duration::from_millis(ms);
        frame
    }

    fn flush(&mut self, records: &[Record], strings: &[&str]) {
        let strings: Vec<Vec<u16>> = strings
            .iter()
            .map(|text| text.encode_utf16().collect())
            .collect();
        self.engine
            .flush(DecodedBatch {
                records,
                strings: &strings.iter().map(Vec::as_slice).collect::<Vec<_>>(),
                staged_bytes: &[],
            })
            .unwrap();
    }

    fn set_class(&mut self, node: u32, class: &str) {
        self.flush(&[record(Opcode::SetAttr, node, CLASS, 0)], &[class]);
    }

    fn set_state(&mut self, node: u32, state: ElementState, on: bool) {
        let bits = state.bits();
        let value = if on { bits } else { 0 };
        self.flush(&[record(Opcode::SetState, node, value, bits)], &[]);
    }

    fn styled(&mut self, ms: u64, node: u32, pseudo: Option<Pseudo>, property: &str) -> String {
        let query = Query::ComputedStyle {
            node: NodeId::from_raw(node),
            pseudo,
            property,
        };
        match self.engine.query(&self.at(ms), query).unwrap() {
            QueryValue::String(value) => value,
            value => panic!("expected a computed value, got {value:?}"),
        }
    }

    fn style(&mut self, ms: u64, node: u32, property: &str) -> String {
        self.styled(ms, node, None, property)
    }

    /// The names of the events since the last call, in the order they fire.
    fn events(&mut self, kind: Event) -> Vec<String> {
        let events = self.engine.take_animation_events().into_iter();
        events
            .filter(|event| event.kind == kind)
            .map(|event| event.name)
            .collect()
    }

    /// Whether the element has a `::before` with a box.
    fn generates(&mut self, ms: u64, node: u32) -> bool {
        self.engine.update_layout(&self.at(ms)).unwrap();
        let (tree, _) = self.engine.snapshot();
        let mut fragments = tree.nodes.values();
        fragments
            .any(|fragment| fragment.owner.raw() == node && fragment.kind == FragmentKind::Before)
    }

    /// Whether the element has a box, and its place in the top layer.
    fn placed(&mut self, ms: u64, node: u32) -> (bool, Option<u32>) {
        self.engine.update_layout(&self.at(ms)).unwrap();
        let (tree, _) = self.engine.snapshot();
        let mut found = tree
            .nodes
            .values()
            .filter(|fragment| fragment.owner.raw() == node && fragment.kind == FragmentKind::Box);
        let fragment = found.next();
        (
            fragment.is_some(),
            fragment.and_then(|fragment| fragment.style.stacking.top_layer_order),
        )
    }
}

/// Runs `check` on a page with one element of the given name and attributes.
fn open(
    css: &str,
    (tag, attrs): (&str, &[(&str, &str)]),
    files: &[(&str, &str)],
    check: impl FnOnce(&mut Page<'_>, u32),
) {
    let mut fixture = Fixture::new(css);
    let node = fixture.element(BODY, tag, attrs);
    fixture.text(node, "text");
    let files: Vec<_> = files
        .iter()
        .map(|&(path, text)| (path, 3, text.as_bytes()))
        .collect();
    let pack = fixture.pack_with_assets(&files);
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut page = Page {
        engine: StaticDocument::from_pack(&pack, url, send).unwrap(),
        first: input(),
    };
    page.engine.set_time_origin(page.first.tick.vsync);
    let atoms = [
        record(Opcode::DefineAtom, CLASS, 0, AtomKind::Attribute as u32),
        record(Opcode::DefineAtom, DIV, 1, AtomKind::Tag as u32),
    ];
    page.flush(&atoms, &["class", "div"]);
    page.engine.update_layout(&page.at(0)).unwrap();
    check(&mut page, node);
}

const FADE: &str = "
    .fade { opacity: 1; transition: opacity 1s linear, display 1s allow-discrete }
    @starting-style { .fade { opacity: 0 } }
    .fade.gone { display: none; opacity: 0 }
    .plain { transition: opacity 1s linear } .plain.gone { display: none; opacity: 0 }
    .fade::before { content: 'x'; color: rgb(100, 0, 0); transition: color 1s linear }
    @starting-style { .fade::before { color: rgb(0, 0, 0) } }
";

#[test]
fn an_element_transitions_from_its_starting_style_each_time_it_is_rendered() {
    open(FADE, ("div", &[("class", "fade")]), &[], |page, node| {
        assert_eq!(page.style(0, node, "opacity"), "0");
        assert_eq!(page.style(500, node, "opacity"), "0.5");
        let before = page.styled(500, node, Some(Pseudo::Before), "color");
        assert_eq!(before, "rgb(50, 0, 0)");
        assert_eq!(page.style(1000, node, "opacity"), "1");
        assert_eq!(page.events(Event::TransitionEnd), ["opacity", "color"]);

        // A new rule or class is no new start.
        page.set_class(node, "fade more");
        assert_eq!(page.style(1100, node, "opacity"), "1");

        page.set_class(node, "fade gone");
        assert_eq!(page.style(2000, node, "display"), "block");
        // What is generated stays with the element until it is gone.
        assert!(page.generates(2100, node));
        assert_eq!(page.style(2250, node, "opacity"), "0.75");
        assert_eq!(page.style(2999, node, "display"), "block");
        assert_eq!(page.style(3000, node, "display"), "none");
        assert_eq!(page.events(Event::TransitionEnd), ["display", "opacity"]);
        assert!(page.events(Event::TransitionCancel).is_empty());

        page.set_class(node, "fade");
        assert_eq!(page.style(3000, node, "opacity"), "0");
        assert_eq!(page.style(3500, node, "opacity"), "0.5");
        // Going back on the way out starts from where it is.
        page.set_class(node, "fade gone");
        assert_eq!(page.style(3500, node, "opacity"), "0.5");
        page.set_class(node, "fade");
        assert_eq!(page.style(3500, node, "opacity"), "0.5");
        let cancelled = page.events(Event::TransitionCancel);
        assert_eq!(cancelled, ["display", "opacity", "opacity"]);
        assert_eq!(page.style(9000, node, "opacity"), "1");
    });
}

#[test]
fn an_element_without_a_transition_of_display_goes_at_once() {
    open(FADE, ("div", &[("class", "plain")]), &[], |page, node| {
        assert_eq!(page.style(0, node, "opacity"), "1");
        page.set_class(node, "plain gone");
        assert_eq!(page.style(0, node, "display"), "none");
        assert!(!page.engine.has_running_animations());
        // Without a starting style there is nothing to come from.
        page.set_class(node, "plain");
        assert_eq!(page.style(0, node, "opacity"), "1");
        assert!(!page.engine.has_running_animations());
    });
}

#[test]
fn an_inserted_element_starts_and_a_new_style_sheet_restarts_nothing() {
    open(FADE, ("div", &[]), &[], |page, _| {
        let made = [
            record(Opcode::CreateElement, MADE, DIV, 1),
            record(Opcode::SetAttr, MADE, CLASS, 0),
            record(Opcode::Insert, BODY, MADE, 0),
        ];
        // The namespace of the fixture is its first atom.
        page.flush(&made, &["fade"]);
        assert_eq!(page.style(0, MADE, "opacity"), "0");
        assert_eq!(page.style(1000, MADE, "opacity"), "1");
        let sheet = [
            record(Opcode::CreateSheet, 900, u32::MAX, 0),
            record(Opcode::SheetInsert, 900, 0, 0),
            record(Opcode::AdoptSheet, 1, 900, 0),
        ];
        page.flush(&sheet, &["@media all { .fade { color: red } }"]);
        assert_eq!(page.style(1000, MADE, "color"), "rgb(255, 0, 0)");
        assert_eq!(page.style(1000, MADE, "opacity"), "1");
        assert!(!page.engine.has_running_animations());
    });
}

#[test]
fn keyframes_that_hide_their_element_go_on() {
    let css = "
        .out { animation: out 1s linear forwards } .loop { animation: again 1s linear infinite }
        .loop.hidden { display: none }
        @keyframes out { to { display: none; opacity: 0 } }
        @keyframes again { 50% { display: none } }
    ";
    open(css, ("div", &[("class", "out")]), &[], |page, node| {
        assert_eq!(page.style(500, node, "opacity"), "0.5");
        assert_eq!(page.style(999, node, "display"), "block");
        for time in [1000, 1500, 3000] {
            assert_eq!(page.style(time, node, "display"), "none");
        }
        assert_eq!(page.events(Event::AnimationEnd), ["out"]);
        page.set_class(node, "loop");
        for (time, display) in [(3000, "block"), (3500, "none"), (4400, "block")] {
            assert_eq!(page.style(time, node, "display"), display, "{time}");
        }
        // The page's own `display: none` ends it.
        page.set_class(node, "loop hidden");
        assert_eq!(page.events(Event::AnimationCancel), Vec::<String>::new());
        assert_eq!(page.style(4400, node, "display"), "none");
        assert_eq!(page.events(Event::AnimationCancel), ["again"]);
        assert!(!page.engine.has_running_animations());
    });
}

#[test]
fn an_animation_that_holds_its_end_ends_once_and_goes_with_its_name() {
    let css = "
        .out { animation: out 1s linear forwards } .back { animation-direction: reverse }
        .run { animation: out 1s linear }
        @keyframes out { to { opacity: 0 } }
    ";
    open(css, ("div", &[("class", "out")]), &[], |page, node| {
        assert_eq!(page.style(500, node, "opacity"), "0.5");
        page.set_class(node, "run");
        assert_eq!(page.style(600, node, "opacity"), "0.4");
        page.set_class(node, "out");
        assert_eq!(page.style(2000, node, "opacity"), "0");
        assert_eq!(page.events(Event::AnimationStart), ["out"]);
        page.set_class(node, "out back");
        assert_eq!(page.style(2100, node, "opacity"), "1");
        page.set_class(node, "out");
        assert_eq!(page.style(2200, node, "opacity"), "0");
        assert!(page.engine.take_animation_events().is_empty());
        page.set_class(node, "");
        assert_eq!(page.style(2200, node, "opacity"), "1");
        assert!(page.engine.take_animation_events().is_empty());
        page.set_class(node, "run");
        assert_eq!(page.style(2300, node, "opacity"), "1");
        assert_eq!(page.style(3400, node, "opacity"), "1");
        page.set_class(node, "");
        assert_eq!(page.style(3400, node, "opacity"), "1");
        assert_eq!(page.events(Event::AnimationCancel), Vec::<String>::new());
        page.set_class(node, "run");
        assert_eq!(page.style(3500, node, "opacity"), "1");
        page.set_class(node, "");
        assert_eq!(page.style(3700, node, "opacity"), "1");
        assert_eq!(page.events(Event::AnimationCancel), ["out"]);
    });
}

const LEAVING: &str = "
    body { margin: 0 }
    [popover], dialog { width: 100px; height: 40px; border: 0; padding: 0;
        opacity: 0; transition: opacity 1s linear, overlay 1s allow-discrete, display 1s allow-discrete }
    :popover-open, dialog[open] { opacity: 1 }
    @starting-style { :popover-open, dialog[open] { opacity: 0 } }
    .page { overlay: auto !important }
";

#[test]
fn a_popover_stays_in_the_top_layer_until_its_transitions_end() {
    let popover = ("div", &[("popover", "manual"), ("class", "page")][..]);
    open(LEAVING, popover, &[], |page, node| {
        assert_eq!(page.placed(0, node), (false, None));
        assert_eq!(page.style(0, node, "overlay"), "none");
        page.set_state(node, ElementState::POPOVER_OPEN, true);
        assert_eq!(page.placed(0, node), (true, Some(0)));
        assert_eq!(page.style(500, node, "opacity"), "0.5");
        assert_eq!(page.style(1000, node, "overlay"), "auto");
        page.set_state(node, ElementState::POPOVER_OPEN, false);
        assert_eq!(page.placed(1000, node), (true, Some(0)));
        assert_eq!(page.style(1900, node, "overlay"), "auto");
        assert_eq!(page.placed(1999, node), (true, Some(0)));
        assert_eq!(page.placed(2000, node), (false, None));
        page.engine.take_animation_events();
        // Shown again on its way out, it comes on top anew.
        page.set_state(node, ElementState::POPOVER_OPEN, true);
        page.placed(3000, node);
        page.set_state(node, ElementState::POPOVER_OPEN, false);
        page.placed(3100, node);
        page.set_state(node, ElementState::POPOVER_OPEN, true);
        assert_eq!(page.placed(3200, node), (true, Some(2)));
    });
}

#[test]
fn a_modal_dialog_keeps_its_place_while_it_leaves() {
    open(LEAVING, ("dialog", &[]), &[], |page, node| {
        let open = 1002;
        page.flush(
            &[record(
                Opcode::DefineAtom,
                open,
                0,
                AtomKind::Attribute as u32,
            )],
            &["open"],
        );
        page.flush(&[record(Opcode::SetAttr, node, open, 0)], &[""]);
        page.set_state(node, ElementState::MODAL, true);
        assert_eq!(page.style(0, node, "position"), "fixed");
        assert_eq!(page.style(1000, node, "opacity"), "1");
        page.flush(&[record(Opcode::RemoveAttr, node, open, 0)], &[]);
        page.set_state(node, ElementState::MODAL, false);
        assert_eq!(page.style(1000, node, "position"), "fixed");
        assert_eq!(page.style(1500, node, "position"), "fixed");
        assert_eq!(page.placed(1999, node), (true, Some(0)));
        assert_eq!(page.placed(2000, node), (false, None));
        // One that is only shown is not in the top layer.
        page.flush(&[record(Opcode::SetAttr, node, open, 0)], &[""]);
        assert_eq!(page.placed(2000, node), (true, None));
        assert_eq!(page.style(2000, node, "position"), "absolute");
    });
}

/// A dialog that stays displayed has its own style back once it is closed.
#[test]
fn a_closed_dialog_that_stays_displayed_leaves_the_top_layer() {
    let css = "dialog { display: block !important }";
    open(css, ("dialog", &[]), &[], |page, node| {
        page.set_state(node, ElementState::MODAL, true);
        assert_eq!(page.placed(0, node), (true, Some(0)));
        assert_eq!(page.style(0, node, "position"), "fixed");
        page.set_state(node, ElementState::MODAL, false);
        assert_eq!(page.placed(0, node), (true, None));
        assert_eq!(page.style(0, node, "position"), "absolute");
    });
}

#[test]
fn imports_apply_in_order_with_their_conditions() {
    let css = "@layer low, high;
        @import 'css/one.css' layer(high);
        @import 'css/two.css' layer(low);
        @import 'css/three.css' print;
        @import 'css/four.css' supports(display: nonsense);
        @import 'css/five.css' supports(display: grid) screen;
        @import 'missing.css';
        div { height: 7px }";
    let files = [
        ("/css/one.css", "div { width: 1px }"),
        ("/css/two.css", "div { width: 2px; min-height: 2px }"),
        ("/css/three.css", "div { width: 3px !important }"),
        ("/css/four.css", "div { width: 4px !important }"),
        // Each address is relative to the sheet it is in, and no sheet loads
        // one that is around it.
        (
            "/css/five.css",
            "@import 'deep/six.css'; div { height: 5px }",
        ),
        (
            "/css/deep/six.css",
            "@import '../five.css'; div { max-width: 60px; background-image: url(a.png) }",
        ),
    ];
    open(css, ("div", &[]), &files, |page, node| {
        assert_eq!(page.style(0, node, "width"), "1px");
        assert_eq!(page.style(0, node, "min-height"), "2px");
        assert_eq!(page.style(0, node, "height"), "7px");
        assert_eq!(page.style(0, node, "max-width"), "60px");
        assert_eq!(
            page.style(0, node, "background-image"),
            "url(\"https://app.test/css/deep/a.png\")"
        );
    });
}

#[test]
fn markers_follow_the_rules_of_their_counter_style() {
    let width = |page: &mut Page<'_>| {
        page.engine.update_layout(&page.at(0)).unwrap();
        let (tree, _) = page.engine.snapshot();
        let mut markers = tree.nodes.values();
        let marker = markers.find(|fragment| fragment.kind == FragmentKind::Marker);
        marker.unwrap().border_box.size.width
    };
    let css = "li { list-style-type: lower-alpha }";
    open(css, ("li", &[("value", "2")]), &[], |page, _| {
        let letter = width(page);
        let sheet = [
            record(Opcode::CreateSheet, 900, u32::MAX, 0),
            record(Opcode::SheetInsert, 900, 0, 0),
            record(Opcode::AdoptSheet, 1, 900, 0),
        ];
        let rule = "@counter-style lower-alpha { system: cyclic; symbols: x; prefix: 'wwww' }";
        page.flush(&sheet, &[rule]);
        assert!(width(page) > letter + 20.0);
        page.flush(&[record(Opcode::SheetDelete, 900, 0, 0)], &[]);
        assert_eq!(width(page), letter);
    });
}

/// The nodes of a random page, the first of which is in the body.
const NODES: std::ops::Range<u32> = 600..612;

/// Shows, hides, moves and closes elements at random times, with transitions
/// under way. When all have ended, the page is as a new one is.
/// `VELLIUM_LAYOUT_SEEDS=100..200` runs other seeds than the usual few.
#[test]
fn random_transitions_end_where_a_new_page_does() {
    const CSS: &str = "
        body { margin: 0; color: black }
        [popover] { inset: auto; width: 30px; height: 20px }
        div { opacity: .9; min-height: 1px;
            transition: opacity .2s, color .3s, display .1s allow-discrete, overlay .15s allow-discrete }
        .a { opacity: .5; color: red } .b { display: none } .c { transition: opacity .1s; opacity: .2 }
        .b.a { opacity: 0 } .a .c { color: blue } :popover-open { opacity: 1; display: block }
        .d { transition: none } .a::before { content: 'x'; transition: opacity .2s; opacity: .7 }
        @starting-style { div { opacity: 0; color: green } .a::before { opacity: 0 } .c { display: none } }
    ";
    const CLASSES: [&str; 8] = ["", "a", "b", "a b", "c", "a c", "d", "b d"];
    let seeds = std::env::var("VELLIUM_LAYOUT_SEEDS").unwrap_or_else(|_| "0..12".into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    for seed in from.parse::<u32>().unwrap()..to.parse().unwrap() {
        let mut state = (seed + 1).wrapping_mul(0x9e37_79b9) | 1;
        let mut random = move |below: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state % below
        };
        // Each node with its parent, its class and whether it is an open popover.
        let mut nodes: Vec<(u32, u32, usize, bool)> = Vec::new();
        for node in NODES {
            let parent = match node - NODES.start {
                0 => BODY,
                index => NODES.start + random(index),
            };
            nodes.push((node, parent, random(8) as usize, false));
        }
        let popover = 1002;
        // The nodes in tree order, with the children in the order of the list.
        let made = |nodes: &[(u32, u32, usize, bool)]| {
            let mut records = vec![record(
                Opcode::DefineAtom,
                popover,
                8,
                AtomKind::Attribute as u32,
            )];
            for &(node, _, class, open) in nodes {
                records.push(record(Opcode::CreateElement, node, DIV, 1));
                records.push(record(Opcode::SetAttr, node, CLASS, class as u32));
                if node % 3 == 0 {
                    records.push(record(Opcode::SetAttr, node, popover, 9));
                }
                let bits = ElementState::POPOVER_OPEN.bits();
                if open {
                    records.push(record(Opcode::SetState, node, bits, bits));
                }
            }
            for &(node, parent, ..) in nodes {
                records.push(record(Opcode::Insert, parent, node, 0));
            }
            records
        };
        let strings = [&CLASSES[..], &["popover", "manual"]].concat();
        let settled = |page: &mut Page<'_>, now: u64| {
            // An inherited color goes on to the next element once it has arrived.
            for step in 0..=NODES.len() as u64 {
                page.engine
                    .update_layout(&page.at(now + step * 1000))
                    .unwrap();
            }
            let now = now + 1000 * NODES.len() as u64;
            assert!(!page.engine.has_running_animations(), "seed {seed}");
            NODES
                .map(|node| {
                    let names = ["opacity", "color", "display", "overlay"];
                    let values = names.map(|name| page.style(now, node, name));
                    (node, values, page.placed(now, node).0)
                })
                .collect::<Vec<_>>()
        };
        let mut edited = Vec::new();
        open(CSS, ("p", &[]), &[], |page, _| {
            page.flush(&made(&nodes), &strings);
            let mut now = 0;
            for _ in 0..30 {
                for _ in 0..=random(2) {
                    let at = random(nodes.len() as u32) as usize;
                    let (node, parent, class, open) = nodes[at];
                    match random(4) {
                        0 | 1 => {
                            nodes[at].2 = random(8) as usize;
                            page.set_class(node, CLASSES[nodes[at].2]);
                        }
                        2 if node % 3 == 0 => {
                            nodes[at].3 = !open;
                            page.set_state(node, ElementState::POPOVER_OPEN, !open);
                        }
                        // Goes to the end of its parent or of another.
                        _ if parent != BODY => {
                            let target = NODES.start + random(node - NODES.start);
                            let entry = (node, target, class, open);
                            nodes.remove(at);
                            nodes.push(entry);
                            let records = [
                                record(Opcode::Remove, parent, node, 0),
                                record(Opcode::Insert, target, node, 0),
                            ];
                            page.flush(&records, &[]);
                        }
                        _ => {}
                    }
                }
                if random(3) > 0 {
                    now += u64::from(random(180));
                    page.engine.update_layout(&page.at(now)).unwrap();
                }
            }
            edited = settled(page, now);
        });
        let mut fresh = Vec::new();
        open(CSS, ("p", &[]), &[], |page, _| {
            page.flush(&made(&nodes), &strings);
            fresh = settled(page, 0);
        });
        assert_eq!(edited, fresh, "seed {seed}");
    }
}
