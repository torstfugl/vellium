// SPDX-License-Identifier: MIT
// The options of a select, and which of them is selected.

import assert from "node:assert/strict";
import test from "node:test";
import { installDOM } from "@vellium/dom";

/** `!` disables an option, `/` starts a group and ends it, and `-` is a rule. A label comes after `=`. */
function setup(options, attributes = {}) {
  const document = installDOM({}, undefined, { url: "https://app.test/" });
  const make = (name, attributes, text = "") => {
    const element = document.createElement(name);
    for (const [key, value] of Object.entries(attributes)) element.setAttribute(key, value);
    element.append(text);
    return element;
  };
  const select = document.body.appendChild(make("select", attributes));
  let parent = select;
  for (const each of options) {
    const [text, label] = each.replace("!", "").split("=");
    const own = { ...each.startsWith("!") && { disabled: "" }, ...label !== undefined && { label } };
    if (text === "-") parent.append(make("hr", {}));
    else if (text === "/") parent = parent === select ? select.appendChild(make("optgroup", own)) : select;
    else parent.append(make("option", own, text));
  }
  return { document, select };
}

test("the options are those in the tree, and the selected one stays while others come and go", () => {
  const { document, select } = setup(["a", "b", "c"]);
  const { options } = select;
  const texts = () => [...options].map(option => option.text).join("");
  const option = text => Object.assign(document.createElement("option"), { textContent: text });
  select.selectedIndex = 1;
  select.insertBefore(option("0"), select.firstChild);
  assert.deepEqual([texts(), select.selectedIndex], ["0abc", 2]);
  const group = select.appendChild(document.createElement("optgroup"));
  group.append(option("d"), option("e"));
  options[0].remove();
  assert.deepEqual([texts(), select.selectedIndex], ["abcde", 1]);
  group.insertBefore(options[1], group.firstChild);
  assert.deepEqual([texts(), select.value], ["acbde", "b"]);
  const chosen = option("f");
  chosen.selected = true;
  select.append(chosen);
  assert.deepEqual([texts(), select.value], ["acbdef", "f"]);
  chosen.remove();
  assert.equal(select.selectedIndex, 0);
});
