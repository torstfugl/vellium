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
        // Queries walk a small document and look nothing up.
        document.body.prepend(...Array.from({ length: 100 }, () => document.createElement("b")));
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

#[test]
fn class_and_mixed_queries_follow_class_and_tree_changes() {
    let pack = open_basic_pack();
    let (mut runner, _mailbox, _updates, origin) = real_engine_runner(&pack, "");
    runner.frame(tick(origin, 1, 16)).unwrap();
    let result = runner
        .eval(
            r#"
        const filler = () => Array.from({ length: 100 }, () => document.createElement("b"));
        const ids = (selector, scope = document) =>
          [...scope.querySelectorAll(selector)].map(e => e.id).join(" ") + "|" + (scope.querySelector(selector)?.id ?? "");
        const make = (parent, id, name) => {
          const e = document.createElement("div");
          e.id = id;
          if (name) e.className = name;
          return parent.appendChild(e);
        };
        document.body.prepend(...filler());
        const list = make(document.body, "list");
        const a = make(list, "a", "x y"), b = make(list, "b"), c = make(list, "c", "y");
        b.setAttribute("data-k", "1");
        const out = [];
        const all = (scope) => out.push(ids(".x", scope), ids(".y, [data-k]", scope), ids("[data-k], .x, .y", scope));
        all();
        // Insert, change and move.
        list.insertBefore(make(list, "d", "x"), a);
        c.classList.add("x");
        a.className = "z";
        all();
        list.append(a);
        a.setAttribute("data-k", "2");
        a.className = "x y";
        all();
        // A subtree changes while it is detached.
        const inner = make(b, "i", "x");
        all();
        b.remove();
        all();
        all(b);
        inner.className = "y";
        make(b, "j", "x");
        b.removeAttribute("data-k");
        list.prepend(b);
        all();
        all(b);
        // A shadow tree is only searched from inside.
        const shadow = make(list, "host", "y").attachShadow({ mode: "open" });
        shadow.append(...filler());
        const wrap = make(shadow, "w", "x");
        make(wrap, "v", "y");
        all();
        all(shadow);
        all(wrap);
        // Class names ignore case in quirks mode.
        const quirks = new DOMParser().parseFromString("<b></b>".repeat(100) + "<p id=q class=X></p><p id=r data-k></p>", "text/html");
        out.push(quirks.compatMode, ids(".x", quirks), ids("[data-k], .x", quirks), ids(".X"));
        out"#,
        )
        .unwrap();
    assert_eq!(
        result,
        r#"["a|a","a b c|a","a b c|a","d c|d","b c|b","d b c|d","d c a|d","b c a|b","d b c a|d","d i c a|d","b c a|b","d b i c a|d","d c a|d","c a|c","d c a|d","i|i","|","i|i","j d c a|j","i c a|i","i j d c a|i","j|j","i|i","i j|i","j d c a|j","i c a host|i","i j d c a host|i","w|w","v|v","w v|w","|","v|v","v|v","BackCompat","q|q","q r|q","|"]"#
    );
}

/// Wraps the engine bindings so a script can count detached documents built and dropped.
const COUNT_BUILDS: &str = r#"(() => {
  globalThis.builds = 0;
  globalThis.drops = 0;
  const build = __vellium.buildDetached;
  const drop = __vellium.dropDetached;
  __vellium.buildDetached = (...args) => { globalThis.builds++; return build(...args); };
  __vellium.dropDetached = (...args) => { globalThis.drops++; return drop(...args); };
})()"#;

#[test]
fn selector_calls_on_a_detached_tree_reuse_one_engine_document() {
    let pack = open_basic_pack();
    let (mut runner, _mailbox, _updates, origin) = real_engine_runner(&pack, "");
    runner.frame(tick(origin, 1, 16)).unwrap();
    runner.eval(COUNT_BUILDS).unwrap();
    assert_eq!(
        runner
            .eval(
                r#"(() => {
                  const inert = document.implementation.createHTMLDocument("t");
                  let html = "";
                  for (let i = 0; i < 700; i++) html += "<p class=c" + (i % 3) + "><b>x</b><i>y</i></p>";
                  inert.body.innerHTML = html;
                  let matched = 0;
                  for (const element of inert.body.querySelectorAll("*")) {
                    if (element.matches("p.c1, b")) matched++;
                  }
                  return [inert.body.querySelectorAll("*").length, matched, globalThis.builds];
                })()"#
            )
            .unwrap(),
        "[2100,933,1]"
    );
}

#[test]
fn stale_detached_builds_are_dropped_when_the_next_one_is_built() {
    let pack = open_basic_pack();
    let (mut runner, _mailbox, _updates, origin) = real_engine_runner(&pack, "");
    runner.frame(tick(origin, 1, 16)).unwrap();
    runner.eval(COUNT_BUILDS).unwrap();
    assert_eq!(
        runner
            .eval(
                r#"(() => {
                  const log = [];
                  const roots = [];
                  for (let i = 0; i < 3; i++) {
                    const root = document.implementation.createHTMLDocument("t").body;
                    root.innerHTML = "<p></p>";
                    root.querySelector("p");
                    roots.push(root);
                    log.push(globalThis.builds, globalThis.drops);
                  }
                  // Each root's build went stale when the next root changed.
                  roots[2].querySelector("p");
                  log.push(globalThis.builds, globalThis.drops);
                  roots[2].append("x");
                  roots[2].querySelector("p");
                  log.push(globalThis.builds, globalThis.drops);
                  return log;
                })()"#
            )
            .unwrap(),
        "[1,0,2,1,3,2,3,2,4,3]"
    );
}

#[test]
fn detached_selector_results_follow_mutations_between_calls() {
    let pack = open_basic_pack();
    let (mut runner, _mailbox, _updates, origin) = real_engine_runner(&pack, "");
    runner.frame(tick(origin, 1, 16)).unwrap();
    runner.eval(COUNT_BUILDS).unwrap();
    assert_eq!(
        runner
            .eval(
                r##"(() => {
                  const inert = document.implementation.createHTMLDocument("t");
                  inert.body.innerHTML = "<div id=a class=x><p>1</p></div><p>2</p>";
                  const a = inert.getElementById("a");
                  const log = [];
                  const count = selector => inert.body.querySelectorAll(selector).length;
                  log.push(count("p"), count(".x"), a.matches(".y"), a.matches("#a:empty"));
                  a.className = "y";
                  log.push(count(".x"), a.matches(".y"));
                  a.id = "b";
                  log.push(a.matches("#a"), a.matches("#b"), inert.body.querySelector("#b") === a);
                  const extra = inert.createElement("p");
                  a.append(extra);
                  log.push(count("p"), extra.closest("#b") === a, a.querySelector(":scope > p + p") === extra);
                  extra.remove();
                  log.push(count("p"));
                  a.replaceChildren();
                  log.push(a.matches(":empty"), count("p"));
                  a.append("text");
                  log.push(a.matches(":empty"));
                  a.firstChild.data = "";
                  log.push(a.matches(":empty"));
                  a.setAttribute("data-k", "v");
                  log.push(a.matches("[data-k=v]"));
                  a.removeAttribute("data-k");
                  log.push(a.matches("[data-k]"));
                  return log;
                })()"##
            )
            .unwrap(),
        "[2,1,false,false,0,true,false,true,true,3,true,true,2,true,1,false,true,true,false]"
    );
}

#[test]
fn detached_selector_results_follow_every_kind_of_change() {
    let pack = open_basic_pack();
    let (mut runner, _mailbox, _updates, origin) = real_engine_runner(&pack, "");
    runner.frame(tick(origin, 1, 16)).unwrap();
    assert_eq!(
        runner
            .eval(
                r##"(() => {
                  const inert = document.implementation.createHTMLDocument("t");
                  inert.body.innerHTML = "<input type=checkbox id=c><select id=s><option value=a>A<option value=b id=ob>B</select>" +
                    "<span id=e></span><template id=t></template><div id=h></div>";
                  const byId = id => inert.getElementById(id);
                  const log = [];
                  const input = byId("c");
                  log.push(input.matches(":checked"));
                  input.checked = true;
                  log.push(input.matches(":checked"));
                  input.checked = false;
                  log.push(input.matches(":checked"));
                  const select = byId("s");
                  log.push(byId("ob").matches(":checked"));
                  select.value = "b";
                  log.push(byId("ob").matches(":checked"));
                  byId("ob").selected = false;
                  log.push(byId("ob").matches(":checked"));
                  const e = byId("e");
                  e.classList.add("k");
                  log.push(e.matches(".k"));
                  e.dataset.d = "1";
                  log.push(e.matches("[data-d='1']"));
                  e.style.color = "red";
                  log.push(e.matches("[style*=red]"));
                  e.setAttribute("title", "one");
                  e.getAttributeNode("title").value = "two";
                  log.push(e.matches("[title=one]"), e.matches("[title=two]"));
                  // Shadow and template content are not matched from the host's tree, but the build must still take them.
                  const host = byId("h");
                  log.push(host.matches(":empty"));
                  host.attachShadow({ mode: "open" }).innerHTML = "<u></u>";
                  log.push(host.matches(":empty"), inert.body.querySelector("#h") === host);
                  const template = byId("t");
                  template.content.append(inert.createElement("b"));
                  log.push(template.matches(":empty"), inert.body.querySelector("#t b"));
                  return log;
                })()"##
            )
            .unwrap(),
        "[false,true,false,false,true,false,true,true,true,false,true,true,true,true,true,null]"
    );
}

#[test]
fn adopting_a_detached_tree_follows_the_new_documents_quirks_mode() {
    let pack = open_basic_pack();
    let (mut runner, _mailbox, _updates, origin) = real_engine_runner(&pack, "");
    runner.frame(tick(origin, 1, 16)).unwrap();
    assert_eq!(
        runner
            .eval(
                r#"(() => {
                  const quirks = new DOMParser().parseFromString("<div><span class=Foo></span></div>", "text/html");
                  const div = quirks.querySelector("div");
                  div.remove();
                  const log = [quirks.compatMode, div.querySelector(".foo") !== null];
                  const standards = document.implementation.createHTMLDocument("t");
                  standards.adoptNode(div);
                  log.push(standards.compatMode, div.querySelector(".foo") !== null, div.querySelector(".Foo") !== null);
                  return log;
                })()"#
            )
            .unwrap(),
        r#"["BackCompat",true,"CSS1Compat",false,true]"#
    );
}

#[test]
fn a_record_names_the_sibling_before_a_script_that_changes_the_list() {
    let pack = open_basic_pack();
    let (mut runner, _mailbox, _updates, origin) = real_engine_runner(&pack, "");
    runner.frame(tick(origin, 1, 16)).unwrap();
    let result = runner
        .eval(
            r#"
        ["replaceChild", "insertBefore"].flatMap(method => ["prev.before(x)", "prev.remove()"].map(change => {
          const parent = document.body.appendChild(document.createElement("div"));
          globalThis.prev = parent.appendChild(document.createElement("i"));
          globalThis.x = document.createElement("b");
          const old = parent.appendChild(document.createElement("u"));
          const observer = new MutationObserver(() => {});
          observer.observe(parent, { childList: true });
          const script = document.createElement("script");
          script.textContent = change;
          parent[method](script, old);
          return observer.takeRecords().find(({ addedNodes }) => addedNodes[0] === script).previousSibling === prev;
        }))"#,
        )
        .unwrap();
    assert_eq!(result, "[true,true,true,true]");
}
