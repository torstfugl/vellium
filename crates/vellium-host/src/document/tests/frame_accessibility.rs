// SPDX-License-Identifier: MIT
//! Where the accessibility tree puts what is in iframes. The page works the
//! window bounds out from client rects, and by hand under a transform.
use std::collections::{BTreeMap, HashMap, HashSet};

use accesskit_consumer::{FilterResult, NodeRef, Tree, TreeChangeHandler, common_filter};
use vellium_js::document::MenuDocument;
use vellium_types::a11y::{A11yRequest, A11yUpdate, accesskit as ax};

use super::*;
use crate::parallel;

const PAGE: &str = r#"
    document.body.style.cssText = 'margin: 0; height: 2000px';
    document.body.innerHTML = `
        <style>
            iframe { box-sizing: border-box; width: 104px; height: 64px; border: 2px solid; margin: 0 }
            .marked { border-color: red }
            .panel { position: fixed; top: 20px }
            #hidden, #scrolling { overflow: hidden } #scrolling { overflow: auto }
            #sticky { position: sticky; display: block; top: 5px; margin-top: 60px }
            #turned, #deep { position: absolute; left: 150px }
            #turned { top: 150px; transform: rotate(45deg) }
            #deep { top: 250px; transform: perspective(200px) rotateY(20deg) }
        </style>
        <p>text</p>
        <button>page</button>
        <div class="panel" style="left: 10px"><iframe id="fixed"></iframe></div>
        <div class="panel" style="left: 120px"><iframe id="hidden"></iframe></div>
        <div class="panel" style="left: 230px"><iframe id="outer"></iframe></div>
        <iframe id="sticky"></iframe>
        <iframe id="scrolling"></iframe>
        <iframe id="turned"></iframe>
        <iframe id="deep"></iframe>`;
    const text = document.querySelector('p').firstChild;
    const fill = (id, doc) => {
        doc.body.style.margin = 0;
        doc.body.innerHTML = '<style>button{display:block;box-sizing:border-box;width:60px;height:15px}</style>'
            + Array.from({ length: 20 }, (_, i) => `<button>${id} ${i}</button>`).join('');
        return doc.defaultView;
    };
    const frames = {};
    for (const frame of document.querySelectorAll('iframe'))
        frames[frame.id] = fill(frame.id, frame.contentDocument);
    const inner = frames.outer.document.createElement('iframe');
    inner.style.cssText = 'position: fixed; left: 5px; top: 7px; width: 80px; height: 40px; border: 2px solid';
    frames.outer.document.body.append(inner);
    frames.inner = fill('inner', inner.contentDocument);

    const about = (left, top, map) => (x, y) => {
        const [dx, dy] = map(x - 52, y - 32);
        return [left - scrollX + 52 + dx, top - scrollY + 32 + dy];
    };
    const [sin, cos] = [Math.sin(Math.PI / 9), Math.cos(Math.PI / 9)];
    const planes = {
        turned: about(150, 150, (x, y) => [(x - y) * Math.SQRT1_2, (x + y) * Math.SQRT1_2]),
        deep: about(150, 250, (x, y) => {
            const w = 1 + x * sin / 200;
            return [x * cos / w, y / w];
        }),
    };
    const place = button => {
        const r = button.getBoundingClientRect();
        let points = [[r.left, r.top], [r.right, r.top], [r.right, r.bottom], [r.left, r.bottom]];
        for (let view = button.ownerDocument.defaultView; view !== window; view = view.parent) {
            const frame = view.frameElement, at = frame.getBoundingClientRect();
            const plane = planes[frame.id] ?? ((x, y) => [at.left + x, at.top + y]);
            points = points.map(([x, y]) => plane(x + 2, y + 2));
        }
        const [x, y] = [0, 1].map(i => points.map(point => point[i]));
        return [Math.min(...x), Math.min(...y), Math.max(...x), Math.max(...y)];
    };
    const buttons = () => Object.fromEntries([window, ...Object.values(frames)]
        .flatMap(view => [...view.document.querySelectorAll('button')])
        .map(button => [button.textContent, place(button)]));
    0;
"#;

/// What changes, and the most nodes that may take.
const STEPS: [(&str, usize); 26] = [
    ("text.data = 'other'", 4),
    ("text.data = 'text'", 4),
    ("document.getElementById('hidden').className = 'marked'", 4),
    ("scrollTo(0, 100)", usize::MAX),
    ("text.data = 'other'", 4),
    ("scrollTo(0, 190)", usize::MAX),
    ("frames.fixed.scrollTo(0, 40)", 12),
    ("frames.hidden.scrollTo(0, 40)", 12),
    ("frames.sticky.scrollTo(0, 40)", 12),
    ("frames.scrolling.scrollTo(0, 40)", 12),
    ("frames.inner.scrollTo(0, 40)", 12),
    ("frames.outer.scrollTo(0, 40)", usize::MAX),
    ("scrollTo(0, 60)", usize::MAX),
    ("frames.turned.scrollTo(0, 5)", 12),
    ("frames.turned.scrollTo(0, 25)", 12),
    ("frames.turned.scrollTo(0, 45)", 12),
    ("frames.turned.scrollTo(0, 85)", 12),
    ("frames.turned.scrollTo(0, 145)", 12),
    ("frames.turned.scrollTo(0, 0)", 20),
    ("frames.deep.scrollTo(0, 40)", usize::MAX),
    ("text.data = 'more '.repeat(200)", usize::MAX),
    ("scrollTo(0, 0)", usize::MAX),
    // Iframes that change in the same frame as text.
    (
        "document.getElementById('hidden').style.width = '80px'; text.data = 'text'",
        usize::MAX,
    ),
    (
        "document.getElementById('hidden').style.display = 'none'; delete frames.hidden; text.data = 'other'",
        usize::MAX,
    ),
    (
        "document.getElementById('sticky').remove(); delete frames.sticky; text.data = 'text'",
        usize::MAX,
    ),
    (
        "document.body.append(Object.assign(document.createElement('iframe'), { id: 'added' })); \
         frames.added = fill('added', document.getElementById('added').contentDocument); text.data = 'other'",
        usize::MAX,
    ),
];

/// The same with one iframe, so that a scroll moves no other.
const ALONE: [(&str, usize); 7] = [
    ("scrollTo(0, 100)", usize::MAX),
    ("text.data = 'other'", 4),
    ("scrollTo(0, 190)", usize::MAX),
    ("scrollTo(0, 250)", usize::MAX),
    ("scrollTo(0, 40)", usize::MAX),
    ("text.data = 'more '.repeat(200)", usize::MAX),
    ("scrollTo(0, 0)", usize::MAX),
];

/// Elements that come, go and move around the iframes and in them.
const STRUCTURE: [(&str, usize); 12] = [
    (
        "const late = document.createElement('p'); late.id = 'late'; late.textContent = 'late'",
        0,
    ),
    (
        "for (const id of ['fixed', 'hidden']) document.getElementById(id).setAttribute('aria-labelledby', 'late')",
        usize::MAX,
    ),
    // This names the iframes, whose nodes hold their documents.
    ("document.body.append(late)", usize::MAX),
    ("document.body.lastChild.append('more')", 10),
    (
        "const button = frames.fixed.document.createElement('button'); button.textContent = 'fixed new'; \
         frames.fixed.document.body.append(button)",
        12,
    ),
    ("frames.fixed.document.body.prepend(button)", usize::MAX),
    (
        "text.parentNode.before(document.createElement('p'), 'loose')",
        usize::MAX,
    ),
    ("late.remove()", usize::MAX),
    (
        "const { hidden } = frames; delete frames.hidden; document.getElementById('hidden').parentNode.style.display = 'none'",
        usize::MAX,
    ),
    (
        "frames.hidden = hidden; document.getElementById('hidden').parentNode.style.display = ''",
        usize::MAX,
    ),
    (
        "document.getElementById('hidden').after('beside')",
        usize::MAX,
    ),
    (
        "document.getElementById('fixed').parentNode.remove(); delete frames.fixed",
        usize::MAX,
    ),
];

/// A window with a document thread behind it, seen from the main thread.
struct Window {
    tasks: mpsc::Sender<DocumentTask>,
    frames: mpsc::Receiver<()>,
    updates: mpsc::Receiver<A11yUpdate>,
    tick: FrameTick,
}

impl Window {
    fn eval(&self, script: &str) -> serde_json::Value {
        let (reply, result) = mpsc::channel();
        let script = script.into();
        self.tasks
            .send(DocumentTask::Eval { script, reply })
            .unwrap();
        serde_json::from_str(&result.recv().unwrap().unwrap()).unwrap_or_default()
    }

    fn activate(&self, epoch: u64) {
        self.tasks
            .send(DocumentTask::Accessibility(A11yRequest::Activate { epoch }))
            .unwrap();
    }

    /// Lets the document draw, and takes the accessibility updates.
    fn frame(&mut self) -> Vec<A11yUpdate> {
        self.tick.sequence += 1;
        self.tasks.send(DocumentTask::Frame(self.tick)).unwrap();
        self.frames.recv().unwrap();
        self.eval("0");
        self.updates.try_iter().collect()
    }
}

/// Runs `drive` on a window of 400 by 300 px with a menu bar 24 px high.
fn with_menu_bar(drive: impl FnOnce(Window) + Send) {
    // A menu document borrows its pack for good.
    let pack: &'static Arc<Pack> = Box::leak(Box::new(fixture_pack()));
    let (resources, uploads) = resource_channel();
    let channel = (resources.clone(), uploads);
    let (_services, mut runner, _, tick) = test_runner_on(pack, FrameDemand::default(), channel);
    runner.enable_window_menu(
        move || {
            let url = Url::parse("https://menu.test/index.html").unwrap();
            let sender = resources.child_document().unwrap();
            Ok(MenuDocument {
                url: url.to_string(),
                packed: pack.document_bytes().unwrap(),
                sources: ScriptSources::new(
                    |_| {
                        let script = "document.body.textContent = ''; globalThis.__velliumWindowMenu = \
                            op => op === 'update' ? '24' : '[]'";
                        Some(("text/javascript".into(), script.into()))
                    },
                    |path| dom_module(path).map(str::to_owned),
                ),
                engine: Box::new(StaticDocument::from_pack(pack, url, sender.clone()).unwrap()),
                painter: Box::new(Painter::new(Arc::default(), sender)),
            })
        },
        |_, _| {},
    );
    let (send, updates) = mpsc::channel();
    runner.set_accessibility_sink(move |update| send.send(update).unwrap());
    let (tasks, receiver) = mpsc::channel();
    let (committed, frames) = mpsc::channel();
    let window = Window {
        tasks,
        frames,
        updates,
        tick: FrameTick {
            viewport: Viewport {
                css: Size {
                    width: 400.0,
                    height: 300.0,
                },
                device: [600, 450],
                scale: 1.5,
                epoch: 2,
            },
            ..tick
        },
    };
    std::thread::scope(|scope| {
        scope.spawn(move || {
            let menu = serde_json::json!({ "generation": "1" });
            window.tasks.send(DocumentTask::WindowMenu(menu)).unwrap();
            drive(window);
        });
        runner
            .run(receiver, move |_| {
                let _ = committed.send(());
            })
            .unwrap();
    });
}

#[derive(Default)]
struct Told(HashSet<ax::NodeId>);

impl TreeChangeHandler for Told {
    fn node_added(&mut self, node: &NodeRef) {
        self.0.insert(node.locate().0);
    }
    fn node_updated(&mut self, _: &NodeRef, node: &NodeRef) {
        self.0.insert(node.locate().0);
    }
    fn focus_moved(&mut self, _: Option<&NodeRef>, _: Option<&NodeRef>) {}
    fn node_removed(&mut self, _: &NodeRef) {}
}

fn walk<'a>(tree: &'a Tree, visit: &mut dyn FnMut(NodeRef<'a>)) {
    let mut pending = vec![tree.state().root()];
    while let Some(node) = pending.pop() {
        pending.extend(node.children().rev());
        visit(node);
    }
}

fn exposed(tree: &Tree) -> HashMap<ax::NodeId, FilterResult> {
    let mut results = HashMap::new();
    walk(tree, &mut |node| {
        results.insert(node.locate().0, common_filter(&node));
    });
    results
}

/// Applies an update as an adapter does. It has to hear of every node that
/// comes in or out of view.
fn apply(tree: &mut Tree, update: ax::TreeUpdate, step: &str) {
    let before = exposed(tree);
    let mut told = Told::default();
    tree.update_and_process_changes(update, &mut told);
    let after = exposed(tree);
    let changed = |id| before.get(&id).is_some_and(|old| *old != after[&id]);
    walk(tree, &mut |node| {
        let id = node.locate().0;
        let above = node.parent().is_some_and(|node| changed(node.locate().0));
        assert!(
            !changed(id) || above || told.0.contains(&id),
            "{step}: {:?} came in or out of view unnoticed",
            node.label()
        );
    });
}

fn check(window: &Window, tree: &Tree, step: &str) {
    let expected = window.eval("buttons()");
    let mut buttons = BTreeMap::new();
    walk(tree, &mut |node| {
        if node.role() == ax::Role::Button {
            buttons.insert(node.label().unwrap(), node.bounding_box().unwrap());
        }
    });
    let expected = expected.as_object().unwrap();
    for (name, rect) in expected {
        let bounds = buttons
            .remove(name.as_str())
            .unwrap_or_else(|| panic!("{step}: no {name}"));
        let edge = |i: usize| rect[i].as_f64().unwrap();
        let rect = [edge(0), edge(1) + 24.0, edge(2), edge(3) + 24.0];
        let bounds = [bounds.x0, bounds.y0, bounds.x1, bounds.y1].map(|edge| edge / 1.5);
        assert!(
            rect.iter().zip(bounds).all(|(a, b)| (a - b).abs() < 0.05),
            "{step}: {name} is at {bounds:?}, not {rect:?}"
        );
    }
    assert!(buttons.is_empty(), "{step}: {buttons:?}");
}

#[test]
fn frames_are_where_the_page_shows_them() {
    let all = [&STEPS[..], &STRUCTURE].map(|steps| ("Object.keys(frames)", steps));
    let alone = [
        "['fixed']",
        "['hidden']",
        "['sticky']",
        "['scrolling']",
        "['turned']",
        "['deep']",
        "['outer', 'inner']",
    ];
    let alone = alone.map(|shown| (shown, &ALONE[..]));
    let pages = all.into_iter().chain(alone);
    parallel::map(pages, parallel::threads(1), |(shown, steps)| {
        follow(shown, steps);
    });
}

/// Follows the steps on a page with some of its iframes.
fn follow(shown: &str, steps: &[(&str, usize)]) {
    // Every step from a new projection, and from the updates before it.
    parallel::map([true, false], 2, |fresh| {
        with_menu_bar(|mut window| {
            window.eval(PAGE);
            window.eval(&format!(
                "for (const id of Object.keys(frames).filter(id => !{shown}.includes(id))) {{
                    document.getElementById(id)?.remove();
                    delete frames[id];
                }}"
            ));
            window.frame();
            window.activate(1);
            let first = window.frame().pop().unwrap().update;
            let mut tree = Tree::new(first, false);
            check(&window, &tree, "first");
            for (index, &(step, most)) in steps.iter().enumerate() {
                window.eval(&format!("{step}; 0"));
                if fresh {
                    window.activate(index as u64 + 2);
                }
                for update in window.frame() {
                    let update = update.update;
                    if fresh {
                        tree = Tree::new(update, false);
                    } else {
                        let sent = update.nodes.len();
                        assert!(sent <= most, "{step}: {sent} nodes");
                        apply(&mut tree, update, step);
                    }
                }
                check(&window, &tree, step);
            }
        });
    });
}

/// Script can put nodes where an element shows none of its children.
#[test]
fn what_goes_where_nothing_shows_it_has_no_node() {
    let page = "const [field, host, light, a, b] = ['input', 'div', 'div', 'p', 'p']
            .map(tag => document.createElement(tag));
        host.append(light);
        host.attachShadow({ mode: 'open' }).innerHTML = '<b>in the shadow tree</b>';
        a.textContent = b.textContent = 'new';
        document.body.append(field, host)";
    let steps = [page, "field.append(a)", "light.append(b)"];
    follow("Object.keys(frames)", &steps.map(|step| (step, usize::MAX)));
}
