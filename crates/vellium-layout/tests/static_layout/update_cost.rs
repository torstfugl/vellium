// SPDX-License-Identifier: MIT
//! What it costs to change many rows at once, and one among many. Run the timings with
//! `cargo test --release -p vellium-layout --test static_layout update_cost -- --ignored --nocapture`.
use std::{sync::mpsc, time::Instant};

use vellium_layout::{LayoutCounts, StaticDocument};
use vellium_paint::ProjectionCache;
use vellium_types::{
    engine::DocumentEngine,
    journal::{ElementState, Opcode},
    render::{PaintError, ResourceMessage, resource_channel},
};

use super::{
    BODY, Fixture,
    editor::{Edits, sentence},
    query_tests::input,
    rebuild_tests::try_paint,
};

const CSS: &str = r#"
    body { margin: 0; font: 14px/1.4 "Liberation Sans"; color: #222 }
    #scroll { height: 480px; overflow: auto } main { padding: 16px; max-width: 900px }
    table { border-spacing: 0; width: 100% }
    .row { background: #fff } .row:hover { background: #eef }
    .row.selected { background: #def; color: #024 } .row.selected .name { font-weight: bold }
    .cell { padding: 4px 8px; border-bottom: 1px solid #ddd; text-align: left }
    .state { color: #666 }
    .flex .row { display: flex } .flex .cell { flex: 1 1 0; min-width: 0 }
    .flex .name { flex-grow: 3 }
    .block .row { border-bottom: 1px solid #ddd; padding: 4px 8px }
    .block .cell { border: 0; padding: 0 8px 0 0 }"#;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Table,
    Flex,
    Block,
}

struct Row {
    node: u32,
    /// The text in each cell.
    texts: [u32; 4],
}

struct Page<'a> {
    engine: StaticDocument<'a>,
    edits: Edits,
    cache: ProjectionCache,
    kind: Kind,
    list: u32,
    rows: Vec<Row>,
    updates: mpsc::Receiver<ResourceMessage>,
}

impl<'a> Page<'a> {
    fn new(pack: &'a vellium_assets::Pack, kind: Kind, count: usize) -> Self {
        let (send, updates) = resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let engine = StaticDocument::from_pack(pack, url, send)
            .unwrap()
            .with_late_fragments(true);
        let mut edits = Edits::new();
        let scroll = edits.element(BODY, "div", &[("id", "scroll")]);
        let class = ["table", "flex", "block"][kind as usize];
        let main = edits.element(scroll, "main", &[("class", class)]);
        let list = if kind == Kind::Table {
            let table = edits.element(main, "table", &[]);
            edits.element(table, "tbody", &[])
        } else {
            edits.element(main, "div", &[])
        };
        let mut page = Self {
            engine,
            edits,
            cache: ProjectionCache::default(),
            kind,
            list,
            rows: Vec::new(),
            updates,
        };
        page.append(count);
        page.update();
        page
    }

    fn append(&mut self, count: usize) {
        let (row, cell) = match self.kind {
            Kind::Table => ("tr", "td"),
            Kind::Flex => ("div", "div"),
            Kind::Block => ("div", "span"),
        };
        for _ in 0..count {
            let seed = self.rows.len();
            let node = self.edits.create(row);
            self.edits.attribute(node, "class", "row");
            let texts = [
                seed.to_string(),
                sentence(seed, 3),
                (seed * 7919 % 1000).to_string(),
                "ready".into(),
            ];
            let names = ["cell id", "cell name", "cell count", "cell state"];
            let texts = std::array::from_fn(|index| {
                let inside = self.edits.element(node, cell, &[("class", names[index])]);
                self.edits.text(inside, &texts[index])
            });
            self.edits.insert(self.list, node, 0);
            self.rows.push(Row { node, texts });
        }
    }

    /// Lays the page out and paints it. Returns the milliseconds that each took, without
    /// what the engine leaves for later.
    fn update(&mut self) -> [f64; 2] {
        let start = Instant::now();
        self.edits.flush(&mut [&mut self.engine]);
        self.engine.update_layout(&input()).unwrap();
        let laid_out = start.elapsed();
        while let Err(error) = try_paint(&self.engine, &mut self.cache) {
            let PaintError::Late(groups) = error else {
                panic!("{error}");
            };
            self.engine.make_late_fragments(Some(&groups)).unwrap();
        }
        let painted = start.elapsed();
        while self.updates.try_recv().is_ok() {}
        while self.engine.do_idle_work().unwrap() {}
        [laid_out, painted - laid_out].map(|time| time.as_secs_f64() * 1000.0)
    }

    /// Lays the page out and leaves the rest.
    fn lay_out(&mut self) -> LayoutCounts {
        self.edits.flush(&mut [&mut self.engine]);
        self.engine.update_layout(&input()).unwrap();
        self.engine.layout_counts()
    }

    fn counts(&mut self) -> LayoutCounts {
        self.update();
        self.engine.layout_counts()
    }
}

/// A change and its name. The number says how often it was made before.
type Step = (&'static str, fn(&mut Page<'_>, usize));

const STEPS: [Step; 10] = [
    ("text of one row", |page, round| {
        let row = &page.rows[page.rows.len() / 2];
        page.edits
            .set_text(row.texts[2], &(500 + round).to_string());
    }),
    ("text in each row", |page, round| {
        for (index, row) in page.rows.iter().enumerate() {
            let text = ((index * 31 + round * 77) % 1000).to_string();
            page.edits.set_text(row.texts[2], &text);
        }
    }),
    ("longer text in each row", |page, round| {
        for (index, row) in page.rows.iter().enumerate() {
            let text = sentence(index + round, 2 + round % 3);
            page.edits.set_text(row.texts[1], &text);
        }
    }),
    ("class on one row", |page, round| {
        let node = page.rows[page.rows.len() / 2].node;
        let class = ["row selected", "row"][round % 2];
        page.edits.attribute(node, "class", class);
    }),
    ("class on each row", |page, round| {
        for row in &page.rows {
            let class = ["row selected", "row"][round % 2];
            page.edits.attribute(row.node, "class", class);
        }
    }),
    ("sort", |page, round| {
        let count = page.rows.len();
        let key = |row: &Row| (row.node as usize * (31 + round * 2)) % count;
        page.rows.sort_by_key(key);
        for row in &page.rows {
            page.edits.remove(page.list, row.node);
            page.edits.insert(page.list, row.node, 0);
        }
    }),
    ("swap two rows", |page, _| {
        let last = page.rows.len() - 2;
        let [a, b] = [1, last].map(|index| page.rows[index].node);
        let [after_a, after_b] = [2, last + 1].map(|index| page.rows[index].node);
        for (node, before) in [(b, after_a), (a, after_b)] {
            page.edits.remove(page.list, node);
            page.edits.insert(page.list, node, before);
        }
        page.rows.swap(1, last);
    }),
    ("remove every tenth", |page, _| {
        let mut index = 0;
        page.rows.retain(|row| {
            index += 1;
            if index % 10 == 0 {
                page.edits.remove(page.list, row.node);
            }
            index % 10 != 0
        });
    }),
    ("append a tenth", |page, _| {
        let count = page.rows.len() / 10;
        page.append(count);
    }),
    ("replace all", |page, _| {
        let count = page.rows.len();
        for row in std::mem::take(&mut page.rows) {
            page.edits.remove(page.list, row.node);
            page.edits.release(row.node);
        }
        page.append(count);
    }),
];

#[test]
#[ignore = "prints timings"]
fn update_cost() {
    let pack = Fixture::new(CSS).pack();
    let only = std::env::var("VELLIUM_UPDATE").unwrap_or_default();
    let kinds = std::env::var("VELLIUM_KIND").unwrap_or_default();
    let count = std::env::var("VELLIUM_ROWS").map_or(1000, |rows| rows.parse().unwrap());
    let rounds = std::env::var("VELLIUM_ROUNDS").map_or(15, |rounds| rounds.parse().unwrap());
    for (kind, name) in [
        (Kind::Table, "table"),
        (Kind::Flex, "flex"),
        (Kind::Block, "block"),
    ] {
        if !name.contains(&kinds) {
            continue;
        }
        println!("{count} rows, {name}: layout, paint, ms");
        for (step, change) in STEPS {
            if !step.contains(&only) {
                continue;
            }
            let mut page = Page::new(&pack, kind, count);
            let mut times: [Vec<f64>; 2] = Default::default();
            for round in 0..rounds {
                change(&mut page, round);
                let took = page.update();
                times
                    .iter_mut()
                    .zip(took)
                    .for_each(|(all, ms)| all.push(ms));
            }
            let [layout, paint] = times.map(|mut all| {
                all.sort_by(f64::total_cmp);
                all[all.len() / 2]
            });
            println!("{step:<26} {layout:>8.2} {paint:>8.2}");
        }
    }
}

/// A change in one row does the same work however many others there are.
#[test]
fn a_row_of_a_long_table_changes_alone() {
    let pack = Fixture::new(CSS).pack();
    let mut before = None;
    for count in [400, 1600] {
        let mut page = Page::new(&pack, Kind::Table, count);
        let mut visited = Vec::new();
        for name in ["text of one row", "class on one row", "swap two rows"] {
            let (_, change) = STEPS.iter().find(|step| step.0 == name).unwrap();
            change(&mut page, 0);
            let counts = page.counts();
            assert!(counts.boxes_visited < 400, "{name}: {counts}");
            assert!(counts.layouts_recomputed < 20, "{name}: {counts}");
            assert!(counts.fragments_changed < 150, "{name}: {counts}");
            visited.push(counts.layouts_recomputed);
        }
        assert_eq!(*before.get_or_insert(visited.clone()), visited);
    }
}

/// The boxes of the rows stay when all of them get other colors.
#[test]
fn colors_on_each_row_lay_out_nothing() {
    let pack = Fixture::new(CSS).pack();
    for kind in [Kind::Table, Kind::Flex, Kind::Block] {
        let mut page = Page::new(&pack, kind, 200);
        for property in ["background-color", "color"] {
            for color in ["#def", "#123"] {
                for row in &page.rows {
                    page.edits.inline_style(row.node, property, color);
                }
                let counts = page.lay_out();
                assert_eq!(counts.layouts_recomputed, 0, "{property}: {counts}");
                // Fragments that only get another color stay where they are.
                assert!(property != "color" || counts.groups_closed == 0, "{counts}");
            }
        }
    }
}

/// When each row changes, the rows far from the screen wait for their fragments again,
/// and what the change leaves behind waits until there is time for it.
#[test]
fn a_change_of_each_row_leaves_work_for_later() {
    let pack = Fixture::new(CSS).pack();
    for kind in [Kind::Table, Kind::Flex, Kind::Block] {
        for name in ["class on each row", "replace all"] {
            let (_, change) = STEPS.iter().find(|step| step.0 == name).unwrap();
            let mut page = Page::new(&pack, kind, 1000);
            page.update();
            assert!(!page.engine.has_idle_work());
            change(&mut page, 0);
            let counts = page.lay_out();
            assert!(page.engine.has_late_fragments(), "{name}: {counts}");
            assert!(
                name == "replace all" || counts.groups_closed > 30,
                "{name}: {counts}"
            );
            let mut parts = 0;
            while page.engine.do_idle_work().unwrap() {
                parts += 1;
            }
            assert!((60..2000).contains(&parts), "{name}: {parts}");
            assert!(!page.engine.has_idle_work());
        }
    }
}

/// A popover in a cell opens and closes with its row, and leaves the others.
#[test]
fn a_popover_in_a_long_table_opens_alone() {
    let pack = Fixture::new(CSS).pack();
    let mut page = Page::new(&pack, Kind::Table, 1000);
    let row = page.rows[500].node;
    let cell = page.edits.element(row, "td", &[]);
    let popover = page.edits.element(cell, "div", &[("popover", "")]);
    page.edits.text(popover, "popover");
    page.update();
    let bit = ElementState::POPOVER_OPEN.bits();
    for state in [bit, 0] {
        page.edits.record(Opcode::SetState, popover, state, bit);
        let counts = page.counts();
        assert!(counts.boxes_visited < 400, "{counts}");
        assert!(counts.layouts_recomputed < 20, "{counts}");
        assert!(counts.fragments_changed < 400, "{counts}");
    }
}
