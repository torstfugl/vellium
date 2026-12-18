// SPDX-License-Identifier: MIT

use super::{
    domparser_tests::{open_basic_pack, real_engine_runner},
    *,
};

#[test]
fn attribute_queries_follow_attribute_and_tree_changes() {
    let pack = open_basic_pack();
    let (mut runner, _mailbox, _updates, origin) = real_engine_runner(&pack, "");
    runner.frame(tick(origin, 1, 16)).unwrap();
    let result = runner
        .eval(
            r#"
        const ids = (selector, scope = document) =>
          [...scope.querySelectorAll(selector)].map(e => e.id).join(" ") + "|" + (scope.querySelector(selector)?.id ?? "");
        const list = document.body.appendChild(document.createElement("section"));
        list.id = "list";
        const make = (id, state) => {
          const e = document.createElement("div");
          e.id = id;
          if (state) e.setAttribute("data-state", state);
          return list.appendChild(e);
        };
        const a = make("a", "open"), b = make("b"), c = make("c", "closed");
        const out = [ids("[data-state]"), ids('[DATA-STATE="open"]')];
        b.setAttribute("data-state", "open");
        out.push(ids('[data-state="open"]'));
        a.removeAttribute("data-state");
        out.push(ids("[data-state]"));
        const d = make("d", "open");
        list.insertBefore(d, b);
        out.push(ids("[data-state]"), ids("[data-state]", list));
        c.remove();
        out.push(ids("[data-state]"));
        const nested = b.appendChild(document.createElement("i"));
        nested.id = "n";
        nested.setAttribute("data-state", "x");
        out.push(ids("[data-state]"), ids("[data-state]", b));
        const host = document.body.appendChild(document.createElement("div"));
        const shadow = host.attachShadow({ mode: "open" });
        const inside = shadow.appendChild(document.createElement("p"));
        inside.id = "s";
        inside.setAttribute("data-state", "open");
        out.push(ids("[data-state]"), ids("[data-state]", shadow));
        b.appendChild(c);
        out.push(ids("[data-state]"));
        b.remove();
        out.push(ids("[data-state]"), ids("[data-state]", b), ids("[DATA-STATE|=x]"));
        list.append(b);
        const svg = document.body.appendChild(document.createElementNS("http://www.w3.org/2000/svg", "svg"));
        const gradient = svg.appendChild(document.createElementNS("http://www.w3.org/2000/svg", "linearGradient"));
        gradient.id = "g";
        gradient.setAttribute("viewBox", "0 0 1 1");
        out.push(ids("[viewBox]", svg), ids("[viewbox]", svg), ids("linearGradient"), ids("lineargradient"));
        out"#,
        )
        .unwrap();
    assert_eq!(
        result,
        r#"["a c|a","a|a","a b|a","b c|b","d b c|d","d b c|d","d b|d","d b n|d","n|n","d b n|d","s|s","d b n c|d","d|d","n c|n","|","g|g","|","g|g","|"]"#
    );
}
