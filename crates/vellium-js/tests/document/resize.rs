// SPDX-License-Identifier: MIT
//! Dragging the grip of the CSS `resize` property. The styles are what
//! Chromium writes for the same drags.
use vellium_types::host::{Input, InputTask, Modifiers, PointerKind, PointerType};

use super::{
    editing_tests::{fixture_pack, get_node, real_runner},
    *,
};

/// Presses at the first point, goes through the others and lets go. Returns
/// the inline `width` and `height` after each move.
fn drag(runner: &mut DocumentRunner<'_>, origin: Instant, pack: &Pack, points: &[[f32; 2]]) {
    runner.eval("b.offsetWidth").unwrap();
    let target = get_node(runner, pack, "b");
    let mut send = |kind, [x, y]: [f32; 2], request: u32| {
        let button = if kind == PointerKind::Move { -1 } else { 0 };
        let task = InputTask {
            document: vellium_types::DocumentId::ROOT,
            request,
            target,
            find_target: false,
            related: NodeId::NONE,
            time: origin + Duration::from_millis(u64::from(request)),
            modifiers: Modifiers::default(),
            input: Input::Pointer {
                kind,
                boundary_update: false,
                scrollbar: false,
                click_count: None,
                id: 1,
                device: PointerType::Mouse,
                primary: true,
                css: Point { x, y },
                pressure: 0.,
                button,
                buttons: u16::from(kind != PointerKind::Up),
                samples: Box::new([]),
            },
        };
        runner.input(&task).unwrap();
        runner
            .eval("steps.push([b.style.width, b.style.height].join(' '))")
            .unwrap();
    };
    send(PointerKind::Down, points[0], 1);
    for (request, &point) in (2..).zip(&points[1..]) {
        send(PointerKind::Move, point, request);
    }
    send(PointerKind::Up, points[points.len() - 1], 90);
}

#[test]
fn dragging_the_grip_writes_the_size_that_chromium_writes() {
    let pack = fixture_pack();
    let origin = Instant::now();
    let (mut runner, _resources) = real_runner(&pack, None, origin);
    // The style, the points relative to the bottom right corner and the sizes.
    // Every box is 100 by 80 at (20, 20) but for what its style says.
    type Case<'a> = (&'a str, &'a str, &'a [[f32; 2]], &'a [&'a str]);
    let cases: &[Case<'_>] = &[
        (
            "",
            "ltr",
            &[[-6., -6.], [4., 4.], [34., 24.], [-6., -6.]],
            &["110px 90px", "140px 110px", "100px 80px"],
        ),
        (
            "padding: 10px; border: 5px solid; box-sizing: border-box",
            "ltr",
            &[[-6., -6.], [4., 4.], [-200., -200.]],
            &["110px 90px", "15px 15px"],
        ),
        (
            "padding: 10px; border: 5px solid",
            "ltr",
            &[[-6., -6.], [4., 4.], [-85., -76.]],
            &["110px 90px", "21px 10px"],
        ),
        (
            "resize: horizontal",
            "ltr",
            &[[-6., -6.], [34., 24.]],
            &["140px 80px"],
        ),
        (
            "resize: vertical",
            "ltr",
            &[[-6., -6.], [34., 24.]],
            &["100px 110px"],
        ),
        // The limits hold the box, and not what is written.
        (
            "max-width: 120px; min-height: 70px",
            "ltr",
            &[[-6., -6.], [34., -46.]],
            &["140px 40px"],
        ),
        // The grip is on the left, which grows to the left.
        (
            "",
            "rtl",
            &[[-94., -6.], [-104., 4.], [-84., -6.]],
            &["110px 90px", "90px 80px"],
        ),
        (
            "transform: scale(2); transform-origin: 0 0",
            "ltr",
            &[[94., 74.], [114., 89.], [134., 104.]],
            &["110px 88px", "120px 95px"],
        ),
        (
            "transform: scale(1.3); transform-origin: 0 0",
            "ltr",
            &[[24., 18.], [34., 28.], [64., 48.], [67., 51.]],
            &["108px 88px", "131px 103px", "133px 106px"],
        ),
        (
            "transform: rotate(90deg)",
            "ltr",
            &[[-84., 4.], [-114., 24.]],
            &["120px 110px"],
        ),
        // Not on the grip, and no grip.
        ("", "ltr", &[[-20., -20.], [34., 24.]], &["100px 80px"]),
        (
            "resize: none",
            "ltr",
            &[[-6., -6.], [34., 24.]],
            &["100px 80px"],
        ),
        (
            "overflow: visible",
            "ltr",
            &[[-6., -6.], [34., 24.]],
            &["100px 80px"],
        ),
    ];
    for (style, direction, points, expected) in cases {
        runner
            .eval(&format!(
                "document.body.replaceChildren(); document.body.style.cssText = 'margin: 0; direction: ltr';
                 globalThis.steps = []; globalThis.b = document.body.appendChild(document.createElement('div'));
                 b.id = 'b'; b.textContent = 'text';
                 b.style.cssText = 'position: absolute; left: 20px; top: 20px; width: 100px; height: 80px; overflow: auto; resize: both; direction: {direction}; {style}'"
            ))
            .unwrap();
        let padded = if style.starts_with("padding") && !style.contains("border-box") {
            30.
        } else {
            0.
        };
        let points: Vec<_> = points
            .iter()
            .map(|[x, y]| [120. + padded + x, 100. + padded + y])
            .collect();
        drag(&mut runner, origin, &pack, &points);
        let expected: Vec<_> = std::iter::once("100px 80px")
            .chain(expected.iter().copied())
            .chain(expected.last().copied())
            .collect();
        let steps = runner.eval("steps").unwrap();
        assert_eq!(
            serde_json::from_str::<Vec<String>>(&steps).unwrap(),
            expected,
            "{style} {direction}"
        );
    }
}

#[test]
fn a_press_on_the_grip_leaves_the_focus_and_can_be_prevented() {
    let pack = fixture_pack();
    let origin = Instant::now();
    let (mut runner, _resources) = real_runner(&pack, None, origin);
    let mut resized = |setup: &str| {
        runner
            .eval(&format!(
                "document.body.replaceChildren(); document.body.style.margin = 0;
                 globalThis.steps = []; globalThis.b = document.body.appendChild(document.createElement('textarea'));
                 b.id = 'b'; b.value = 'text'; b.style.cssText = 'position: absolute; left: 0; top: 0; box-sizing: border-box; width: 100px; height: 80px'; {setup}"
            ))
            .unwrap();
        drag(&mut runner, origin, &pack, &[[94., 74.], [104., 84.]]);
        let script = "[steps.at(-1), document.activeElement === document.body]";
        runner.eval(script).unwrap()
    };
    assert_eq!(resized(""), r#"["110px 90px",true]"#);
    // A disabled field gets no mousedown.
    assert_eq!(resized("b.disabled = true"), r#"["110px 90px",true]"#);
    assert_eq!(
        resized("b.onmousedown = event => event.preventDefault()"),
        r#"["100px 80px",true]"#
    );
}
