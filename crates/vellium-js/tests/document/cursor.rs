// SPDX-License-Identifier: MIT
//! What the window hears of `cursor: auto` as the mouse moves over a page.
use std::sync::{Arc, mpsc::Receiver};

use vellium_paint::{HitSnapshot, hit_test};
use vellium_types::{
    fragment::Cursor,
    host::{Input, InputTask, PointerKind, PointerType},
};

use super::{frames_tests::real_frame_runner, input_tests::pointer, *};

struct Mouse<'pack> {
    runner: DocumentRunner<'pack>,
    mailbox: Arc<vellium_compositor::FrameMailbox>,
    shown: HitSnapshot,
    told: Rc<RefCell<Vec<Cursor>>>,
    tick: FrameTick,
    _updates: Receiver<vellium_types::render::ResourceMessage>,
}

impl<'pack> Mouse<'pack> {
    fn over(pack: &'pack Pack, page: &str) -> Self {
        let origin = Instant::now();
        let (mut runner, mailbox, _updates) = real_frame_runner(pack, origin);
        let told = Rc::<RefCell<Vec<_>>>::default();
        let all = told.clone();
        runner.set_cursor_sink(move |cursor| all.borrow_mut().push(cursor));
        runner.eval(page).unwrap();
        let mut tick = tick(origin, 1, 16);
        (tick.viewport.css, tick.viewport.epoch) = (
            Size {
                width: 800.,
                height: 600.,
            },
            2,
        );
        runner.frame(tick).unwrap();
        let shown = HitSnapshot::new(&mailbox.take_latest().unwrap());
        Self {
            runner,
            mailbox,
            shown,
            told,
            tick,
            _updates,
        }
    }

    fn task(&self, x: f32, y: f32) -> InputTask {
        let mut task = pointer(self.tick.vsync, NodeId::NONE, PointerKind::Move, 1);
        let mut at = Point { x, y };
        if let Some(hit) = hit_test(&self.shown, at) {
            (task.document, task.target, at) = (hit.document, hit.target, hit.local);
        }
        if let Input::Pointer { css, .. } = &mut task.input {
            *css = at;
        }
        task
    }

    fn frame(&mut self) {
        self.tick.sequence += 1;
        self.runner.frame(self.tick).unwrap();
        if let Some(frame) = self.mailbox.take_latest() {
            self.shown = HitSnapshot::new(&frame);
        }
    }

    fn go(&mut self, x: f32, y: f32) {
        self.runner.input(&self.task(x, y)).unwrap();
        self.frame();
    }

    /// Moves the mouse, and gives the cursor that the window shows then.
    fn at(&mut self, x: f32, y: f32) -> Cursor {
        self.go(x, y);
        match hit_test(&self.shown, Point { x, y }).map(|hit| hit.cursor) {
            Some(Cursor::Auto) => self.told.borrow().last().copied().unwrap(),
            Some(cursor) => cursor,
            None => Cursor::Default,
        }
    }
}

/// Boxes of 100 by 40 px below each other, and an iframe beside the first.
const PAGE: &str = r#"
    document.body.innerHTML = `<style>
        body { margin: 0; font: 20px/40px sans-serif } p { margin: 0; width: 100px; height: 40px }
        iframe { position: absolute; left: 200px; top: 0; width: 100px; height: 40px; border: 0 }
        </style>
        <p>some text</p>
        <p></p>
        <p style="cursor: pointer">some text</p>
        <div style="width: 100px; height: 80px; overflow: scroll">some text that goes on and on</div>
        <svg width=100 height=40 style="display: block"><text x=5 y=25>some text</text><rect x=90 width=10 height=40 /></svg>
        <p draggable=true>card</p>
        <iframe></iframe>`;
    const child = document.querySelector("iframe").contentDocument;
    child.body.style.cssText = "margin: 0; font: 20px/40px sans-serif";
    child.body.textContent = "some";
    0
"#;

#[test]
fn the_window_shows_the_cursor_of_text_only_over_text() {
    let pack = domparser_tests::open_basic_pack();
    let mut mouse = Mouse::over(&pack, PAGE);
    for (x, y, cursor) in [
        (20., 20., Cursor::Text),
        (20., 60., Cursor::Default),
        (20., 100., Cursor::Pointer),
        (20., 140., Cursor::Text),
        (95., 140., Cursor::Default),
        (20., 222., Cursor::Text),
        (95., 222., Cursor::Default),
        (220., 20., Cursor::Text),
        (295., 20., Cursor::Default),
        (700., 500., Cursor::Default),
    ] {
        assert_eq!(mouse.at(x, y), cursor, "at {x}, {y}");
    }
}

#[test]
fn the_window_hears_only_of_changes() {
    let pack = domparser_tests::open_basic_pack();
    let mut mouse = Mouse::over(&pack, PAGE);
    let told = |mouse: &Mouse<'_>| mouse.told.borrow_mut().drain(..).collect::<Vec<_>>();
    mouse.frame();
    assert_eq!(told(&mouse), []);
    // The frame after a move tells, when its layout is there.
    let over_text = mouse.task(20., 20.);
    mouse.runner.input(&over_text).unwrap();
    assert_eq!(told(&mouse), []);
    mouse.frame();
    assert_eq!(told(&mouse), [Cursor::Text]);
    mouse.go(30., 20.);
    mouse.frame();
    assert_eq!(told(&mouse), []);
    mouse.go(20., 60.);
    assert_eq!(told(&mouse), [Cursor::Default]);
    // Another box came under a mouse that is still, and no frame has to follow.
    let mut still = over_text.clone();
    if let Input::Pointer {
        boundary_update, ..
    } = &mut still.input
    {
        *boundary_update = true;
    }
    mouse.runner.input(&still).unwrap();
    assert_eq!(told(&mouse), [Cursor::Text]);
    // A finger has no cursor, and the thumb of a scrollbar keeps the arrow.
    let mut touch = mouse.task(20., 60.);
    if let Input::Pointer { device, id, .. } = &mut touch.input {
        (*device, *id) = (PointerType::Touch, 2);
    }
    mouse.runner.input(&touch).unwrap();
    mouse.frame();
    assert_eq!(told(&mouse), []);
    let mut dragged = over_text;
    if let Input::Pointer { scrollbar, .. } = &mut dragged.input {
        *scrollbar = true;
    }
    mouse.runner.input(&dragged).unwrap();
    mouse.frame();
    assert_eq!(told(&mouse), [Cursor::Default]);
}

#[test]
fn text_under_a_card_that_is_dragged_does_not_count() {
    let pack = domparser_tests::open_basic_pack();
    let mut mouse = Mouse::over(&pack, PAGE);
    for (kind, held, x, y, cursor) in [
        (PointerKind::Move, 0, 20., 20., Cursor::Text),
        (PointerKind::Down, 1, 20., 260., Cursor::Default),
        (PointerKind::Move, 1, 20., 240., Cursor::Default),
        (PointerKind::Move, 1, 20., 20., Cursor::Default),
        (PointerKind::Up, 0, 20., 20., Cursor::Text),
    ] {
        let mut task = mouse.task(x, y);
        if let Input::Pointer {
            kind: change,
            button,
            buttons,
            ..
        } = &mut task.input
        {
            *change = kind;
            *button = if kind == PointerKind::Move { -1 } else { 0 };
            *buttons = held;
        }
        mouse.runner.input(&task).unwrap();
        mouse.frame();
        let told = mouse.told.borrow().last().copied();
        assert_eq!(told, Some(cursor), "{kind:?} at {x}, {y}");
    }
}

#[test]
fn the_place_in_an_iframe_is_that_of_its_own_document() {
    let pack = domparser_tests::open_basic_pack();
    let mut mouse = Mouse::over(&pack, PAGE);
    let mut task = mouse.task(220., 20.);
    if let Input::Pointer { css, .. } = &mut task.input {
        assert_eq!(*css, Point { x: 20., y: 20. });
        *css = Point { x: 220., y: 20. };
    }
    let (send, tasks) = std::sync::mpsc::channel();
    let input = DocumentTask::Input {
        task,
        coordinates: Some(Arc::new(mouse.shown)),
        reply: None,
    };
    mouse.tick.sequence += 1;
    send.send(input).unwrap();
    send.send(DocumentTask::Frame(mouse.tick)).unwrap();
    let done = move |_| send.send(DocumentTask::Shutdown).unwrap();
    mouse.runner.run(tasks, done).unwrap();
    assert_eq!(*mouse.told.borrow(), [Cursor::Text]);
}
