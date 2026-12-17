// SPDX-License-Identifier: MIT

use super::{
    domparser_tests::{open_basic_pack, real_engine_runner},
    *,
};

#[test]
fn visibility_checks_follow_the_flat_tree_and_options() {
    let pack = open_basic_pack();
    let (mut runner, _mailbox, _updates, origin) = real_engine_runner(&pack, "");
    runner.frame(tick(origin, 1, 16)).unwrap();
    let result = runner
        .eval(
            r#"
        const outer = document.body.appendChild(document.createElement("div"));
        const inner = outer.appendChild(document.createElement("span"));
        const check = (style, options) => {
          outer.style.cssText = style;
          return inner.checkVisibility(options);
        };
        const host = document.body.appendChild(document.createElement("div"));
        const unslotted = host.appendChild(document.createElement("b"));
        const before = unslotted.checkVisibility();
        host.attachShadow({ mode: "open" });
        [check(""), check("display: none"), check("display: contents"), outer.checkVisibility(),
         check("visibility: hidden"), check("visibility: hidden", { visibilityProperty: true }),
         check("opacity: 0"), check("opacity: 0", { checkOpacity: true }),
         document.createElement("p").checkVisibility(), before, unslotted.checkVisibility()]"#,
        )
        .unwrap();
    assert_eq!(
        result,
        "[true,false,true,false,true,false,true,false,false,true,false]"
    );
}

#[test]
fn scroll_by_moves_from_the_clamped_offset() {
    let pack = open_basic_pack();
    let (mut runner, _mailbox, _updates, origin) = real_engine_runner(&pack, "");
    runner.frame(tick(origin, 1, 16)).unwrap();
    let result = runner
        .eval(
            r#"
        const pane = document.body.appendChild(document.createElement("div"));
        pane.style.cssText = "width: 100px; height: 100px; overflow: auto";
        pane.appendChild(document.createElement("div")).style.height = "400px";
        pane.scrollTo(0, 1000);
        pane.scrollBy(0, -50);
        const first = pane.scrollTop;
        pane.scrollBy({ top: 20 });
        const second = pane.scrollTop;
        pane.scroll({ top: 10 });
        [first, second, pane.scrollTop, typeof scrollBy, typeof scroll]"#,
        )
        .unwrap();
    assert_eq!(result, r#"[250,270,10,"function","function"]"#);
}
