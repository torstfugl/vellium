// SPDX-License-Identifier: MIT
//! Build the document's AccessKit subtree from the mirror and finalized layout.

mod cache;
mod collections;
mod index;
mod structure;
pub use cache::{Edited, ProjectionCache};
pub use structure::Made;
/// Accessible alternative for a generated CSS box in the finalized layout.
pub fn generated_text(doc: &Document, id: NodeId, before: bool) -> String {
    use style::selector_parser::PseudoElement;
    names::pseudo_text(
        doc,
        id,
        if before {
            PseudoElement::Before
        } else {
            PseudoElement::After
        },
    )
}
mod names;
mod popover;
mod properties;
mod roles;
use index::Index;
use names::Names;

use vellium_mirror::{Document, InputKind};
use vellium_types::{
    DocumentId, NodeId,
    a11y::{
        A11yNode, A11yNodeIds, AccessibleDocument,
        accesskit::{self as ax, Action, Node, Role, Toggled},
        set_name,
    },
    engine::EngineError,
    journal::ElementState,
};

fn attr_true(doc: &Document, id: NodeId, name: &str) -> bool {
    doc.attribute_str(id, name)
        .is_some_and(|v| v.eq_ignore_ascii_case("true"))
}

fn excluded(doc: &Document, id: NodeId) -> bool {
    matches!(
        doc.html_element(id),
        Some("head" | "script" | "style" | "template")
    ) || matches!(doc.svg_element(id), Some("title" | "desc"))
        || doc.attribute_str(id, "inert").is_some()
        || (attr_true(doc, id, "aria-hidden")
            && !doc.focused().is_some_and(|focused| {
                std::iter::successors(Some(focused), |&n| doc.flat_parent(n)).any(|n| n == id)
            }))
        || doc
            .computed_style(id)
            .is_some_and(|css| css.get_display().is_none())
        || doc.html_element(id) == Some("input")
            && doc
                .attribute_str(id, "type")
                .is_some_and(|v| v.eq_ignore_ascii_case("hidden"))
}

fn properties(
    doc: &Document,
    id: NodeId,
    role: Role,
    base: &url::Url,
    inherited_disabled: bool,
) -> Node {
    let attr = |name| doc.attribute_str(id, name);
    let tag = doc.html_element(id);
    let state = doc.control_state(id);
    let has = |bit: ElementState| state.bits() & bit.bits() != 0;
    let mut node = Node::new(role);
    if let Some(value) = attr("id") {
        node.set_author_id(value);
    }
    if let Some(value) = attr("placeholder") {
        node.set_placeholder(value);
    }
    let disabled = has(ElementState::DISABLED)
        || attr_true(doc, id, "aria-disabled")
        || inherited_disabled && roles::focusable(doc, id);
    if disabled {
        node.set_disabled();
    }
    if !disabled && roles::focusable(doc, id) {
        node.add_action(Action::Focus);
        if doc.focused() == Some(id) {
            node.add_action(Action::Blur);
        }
    }
    if !disabled
        && matches!(
            role,
            Role::Button
                | Role::Link
                | Role::CheckBox
                | Role::RadioButton
                | Role::Switch
                | Role::ListBoxOption
                | Role::MenuItem
                | Role::MenuItemCheckBox
                | Role::MenuItemRadio
                | Role::DisclosureTriangle
                | Role::Tab
                | Role::ColorWell
        )
    {
        node.add_action(Action::Click);
    }
    if matches!(
        role,
        Role::CheckBox
            | Role::RadioButton
            | Role::Switch
            | Role::MenuItemCheckBox
            | Role::MenuItemRadio
    ) {
        node.set_toggled(match attr("aria-checked") {
            Some("mixed") => Toggled::Mixed,
            Some("true") => Toggled::True,
            Some("false") => Toggled::False,
            _ if has(ElementState::INDETERMINATE) => Toggled::Mixed,
            _ => has(ElementState::CHECKED).into(),
        });
    }
    if role == Role::Button
        && let Some(v) = attr("aria-pressed")
    {
        node.set_toggled(match v {
            "mixed" => Toggled::Mixed,
            "true" => Toggled::True,
            _ => Toggled::False,
        });
    }
    if matches!(attr("aria-selected"), Some("true" | "false")) || tag == Some("option") {
        node.set_selected(
            attr("aria-selected").map_or(has(ElementState::SELECTED), |v| v == "true"),
        );
    }
    if let Some(v @ ("true" | "false")) = attr("aria-expanded") {
        node.set_expanded(v == "true");
    }
    if tag == Some("select") && role == Role::ComboBox
        || tag == Some("input") && attr("list").is_some() && roles::is_text_input(role)
    {
        node.set_expanded(has(ElementState::OPEN));
    }
    if matches!(role, Role::Dialog | Role::AlertDialog)
        && (attr_true(doc, id, "aria-modal") || has(ElementState::MODAL))
    {
        node.set_modal();
    }
    if attr("required").is_some() || attr_true(doc, id, "aria-required") {
        node.set_required();
    }
    let readonly = has(ElementState::READ_ONLY) || attr_true(doc, id, "aria-readonly");
    if readonly {
        node.set_read_only();
    }
    if role == Role::Heading {
        let level = attr("aria-level")
            .filter(|v| !v.is_empty())
            .map(|v| v.trim().parse::<i32>().unwrap_or(0).max(1) as usize)
            .filter(|n| *n <= 9)
            .or(match tag {
                Some("h1") => Some(1),
                Some("h2") => Some(2),
                Some("h3") => Some(3),
                Some("h4") => Some(4),
                Some("h5") => Some(5),
                Some("h6") => Some(6),
                _ => None,
            })
            .unwrap_or(2);
        node.set_level(level - 1);
    }
    if role == Role::Link
        && let Some(url) = attr("href").and_then(|href| base.join(href).ok())
    {
        node.set_url(url.as_str());
    }
    if roles::is_text_input(role) {
        if matches!(tag, Some("input" | "textarea")) {
            node.set_value(names::control_value(doc, id));
        }
        if !disabled && !readonly && matches!(tag, Some("input" | "textarea")) {
            node.add_action(Action::SetValue);
        }
    }
    if tag == Some("input") && roles::is_picked(role) {
        let value = names::control_value(doc, id);
        if !value.is_empty() {
            node.set_value(value);
        }
        if !disabled && !readonly {
            node.add_action(Action::SetValue);
        }
    }
    if doc.input_kind(id) == Some(InputKind::File)
        && let Some(text) = names::file_text(doc, id)
    {
        node.set_value(text);
    }
    if !disabled
        && !readonly
        && has(ElementState::EDITABLE)
        && !doc
            .flat_parent(id)
            .is_some_and(|p| doc.control_state(p).bits() & ElementState::EDITABLE.bits() != 0)
    {
        node.add_action(Action::ReplaceSelectedText);
    }
    if tag == Some("summary")
        && let Some(parent) = doc.flat_parent(id)
        && doc.html_element(parent) == Some("details")
        && doc
            .flat_children(parent)
            .iter()
            .copied()
            .find(|&n| doc.html_element(n) == Some("summary"))
            == Some(id)
    {
        node.set_expanded(doc.attribute_str(parent, "open").is_some());
    }
    if !disabled && let Some(expanded) = node.is_expanded() {
        node.add_action(if expanded {
            Action::Collapse
        } else {
            Action::Expand
        });
    }
    if !disabled && tag.is_some() {
        node.add_action(Action::ShowContextMenu);
    }
    properties::apply(doc, id, &mut node);
    node
}

/// Whether an element around a node has `display: none`.
fn is_in_hidden(doc: &Document, id: NodeId) -> bool {
    std::iter::successors(doc.flat_parent(id), |&n| doc.flat_parent(n)).any(|n| {
        doc.computed_style(n)
            .is_some_and(|s| s.get_display().is_none())
    })
}

/// Whether an element shows its value and none of its children.
fn is_field(doc: &Document, id: NodeId) -> bool {
    match doc.html_element(id) {
        Some("textarea") => true,
        // The fields and the picker of these are there on their own.
        Some("input") => !matches!(
            doc.input_kind(id),
            Some(InputKind::Temporal | InputKind::Color)
        ),
        _ => false,
    }
}

/// The node with the focus, which inside of a date or time input is one of its
/// fields.
fn focused(doc: &Document) -> Option<NodeId> {
    let id = doc.focused()?;
    if doc.input_kind(id) != Some(InputKind::Temporal) {
        return Some(id);
    }
    let mut pending: Vec<_> = doc.shadow_root(id).into_iter().collect();
    while let Some(part) = pending.pop() {
        if doc.control_state(part).bits() & ElementState::FOCUS.bits() != 0 {
            return Some(part);
        }
        pending.extend(doc.children(part).unwrap_or_default());
    }
    Some(id)
}

/// Whether a node has `visibility: visible`, if it has a style.
fn visible(doc: &Document, id: NodeId) -> Option<bool> {
    doc.computed_style(id)
        .map(|css| *css.get_visibility() == style::computed_values::visibility::T::Visible)
}

fn aria_disabled(doc: &Document, id: NodeId) -> Option<bool> {
    match doc.attribute_str(id, "aria-disabled") {
        Some(v) if v.eq_ignore_ascii_case("true") => Some(true),
        Some(v) if v.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}

fn web_area(title: &str) -> Node {
    let mut web = Node::new(Role::RootWebArea);
    if !title.is_empty() {
        web.set_label(title);
    }
    web
}

/// The node of a Text node, unless it is blank.
pub fn text(doc: &Document, id: NodeId) -> Option<Node> {
    let value = String::from_utf16_lossy(doc.text(id).unwrap_or_default());
    (!value.trim().is_empty()).then(|| {
        let mut node = Node::new(Role::Label);
        node.set_value(value);
        node
    })
}

/// Links an element's node to the nodes that its attributes and labels name.
fn relate(
    doc: &Document,
    names: &Names,
    id: NodeId,
    node: &mut Node,
    resolve: impl Fn(NodeId) -> Option<ax::NodeId>,
    hint_content: &mut std::collections::BTreeMap<NodeId, bool>,
) {
    let targets = |attr| {
        names
            .targets(id, attr)
            .into_iter()
            .filter_map(&resolve)
            .collect::<Vec<_>>()
    };
    let labels = if doc.attribute_str(id, "aria-labelledby").is_some() {
        targets("aria-labelledby")
    } else {
        names
            .labels(id)
            .iter()
            .copied()
            .filter_map(&resolve)
            .collect()
    };
    if !labels.is_empty() {
        node.set_labelled_by(labels);
    }
    let described = targets("aria-describedby");
    if !described.is_empty() {
        node.set_described_by(described);
    }
    let mut details = targets("aria-details");
    if let Some(target) = popover::target(doc, names, id) {
        let open = doc.control_state(target).bits() & ElementState::POPOVER_OPEN.bits() != 0;
        node.set_expanded(open);
        node.remove_action(Action::Expand);
        node.remove_action(Action::Collapse);
        let action = doc
            .attribute_str(id, "popovertargetaction")
            .unwrap_or_default();
        if !node.is_disabled() && !action.eq_ignore_ascii_case(if open { "show" } else { "hide" }) {
            node.add_action(if open {
                Action::Collapse
            } else {
                Action::Expand
            });
        }
        if open
            && doc.attribute_str(id, "aria-details").is_none()
            && let Some(ax) = resolve(target)
            && popover::needs_details(doc, id, target, hint_content)
        {
            details.push(ax);
        }
    }
    if !details.is_empty() {
        node.set_details(details);
    }
    let controls = targets("aria-controls");
    if !controls.is_empty() {
        node.set_controls(controls);
    }
    if let Some(target) = targets("aria-activedescendant").first() {
        node.set_active_descendant(*target);
    }
    let has_marked = node.role() == Role::ListBox && doc.html_element(id) == Some("select")
        || doc.control_state(id).bits() & ElementState::OPEN.bits() != 0;
    if has_marked && let Some(target) = marked(doc, id).and_then(&resolve) {
        node.set_active_descendant(target);
    }
}

/// The option that the keys of a list box go on from, or that is marked in the
/// open list of a select or of an input, which is in the tree over the page.
fn marked(doc: &Document, control: NodeId) -> Option<NodeId> {
    let list = if doc.html_element(control) == Some("select") {
        control
    } else {
        let page = doc.children(doc.root())?.iter();
        let page = page.rev().find(|&&id| doc.html_element(id).is_some())?;
        let host = doc.children(*page)?.last()?;
        doc.shadow_root(*host)?
    };
    let mut pending = vec![list];
    while let Some(id) = pending.pop() {
        if id != control && doc.control_state(id).bits() & ElementState::OPEN.bits() != 0 {
            return Some(id);
        }
        pending.extend(doc.children(id).unwrap_or_default());
    }
    None
}

/// The option that a closed select shows, from its options in tree order.
fn chosen<'a>(
    doc: &Document,
    select: NodeId,
    options: impl DoubleEndedIterator<Item = (NodeId, &'a Node)> + Clone,
) -> Option<NodeId> {
    let selected = options
        .clone()
        .rfind(|(_, node)| node.is_selected() == Some(true));
    let first = || {
        doc.live_value(select)
            .is_none()
            .then(|| options.clone().find(|(_, node)| !node.is_disabled()))
            .flatten()
    };
    selected.or_else(first).map(|(id, _)| id)
}

fn select_of(doc: &Document, option: NodeId) -> Option<NodeId> {
    std::iter::successors(doc.flat_parent(option), |&n| doc.flat_parent(n))
        .find(|&n| doc.html_element(n) == Some("select"))
}

/// Whether an element has a role from its `role` attribute that counts only
/// below some others.
fn needs_context(doc: &Document, id: NodeId, role: Role) -> bool {
    matches!(role, Role::ListItem | Role::ListBoxOption | Role::TreeItem)
        && doc.attribute_str(id, "role").is_some()
        && !matches!(
            (doc.html_element(id), role),
            (Some("li"), Role::ListItem) | (Some("option"), Role::ListBoxOption)
        )
}

/// Whether such an element is in the right place, by the roles of the nodes
/// above it.
fn in_context(
    doc: &Document,
    id: NodeId,
    role: Role,
    mut above: impl Iterator<Item = Role>,
) -> bool {
    let context = above.find(|&r| r != Role::GenericContainer);
    let native_list = role == Role::ListItem
        && std::iter::successors(doc.flat_parent(id), |&n| doc.flat_parent(n))
            .take_while(|&p| matches!(roles::role(doc, p), Role::GenericContainer | Role::Unknown))
            .any(|p| matches!(doc.html_element(p), Some("ul" | "ol" | "menu")));
    native_list
        || matches!(
            (role, context),
            (_, Some(Role::Group))
                | (Role::ListItem, Some(Role::List))
                | (Role::ListBoxOption, Some(Role::ListBox))
                | (Role::TreeItem, Some(Role::Tree))
        )
}

/// Makes such an element that is not in the right place a plain container.
fn drop_role(names: &Names, id: NodeId, node: &mut Node) {
    node.set_role(Role::GenericContainer);
    node.remove_action(Action::Click);
    let (label, _) = names.name(id, Role::GenericContainer);
    if label.is_empty() {
        node.clear_label();
    } else {
        node.set_label(label);
    }
}

/// Compute a full snapshot in composed-tree order, without bounds. Keeping the traversal
/// iterative also handles deeply nested generated application markup.
pub fn build(
    doc: &Document,
    document: DocumentId,
    ids: &mut A11yNodeIds,
    base: &url::Url,
    mut cache: Option<&mut ProjectionCache>,
) -> Result<AccessibleDocument, EngineError> {
    let mut allocate = |node| {
        ids.id_for(A11yNode::Dom(document.node(node)))
            .ok_or_else(|| EngineError::Resource("accessibility node IDs exhausted".into()))
    };
    let root = allocate(doc.root())?;
    let scan_start = cache
        .as_ref()
        .is_some_and(|c| c.measure_timings)
        .then(std::time::Instant::now);
    let initial = cache
        .as_deref_mut()
        .is_some_and(|cache| cache.refresh_styles(doc));
    let sparse = cache.is_some() && !initial;
    let mut index = Index::of(doc, sparse, |id| {
        if initial && let Some(cache) = cache.as_deref_mut() {
            cache.sample_style(doc, id);
        }
    });
    if let Some(cache) = cache.as_deref_mut() {
        cache.invalidate(doc);
    }
    if let Some(start) = scan_start {
        eprintln!(
            "vellium-accessibility index_and_invalidation_us={}",
            start.elapsed().as_micros()
        );
    }
    let effective_base = index.base_href(doc).and_then(|href| base.join(href).ok());
    let base = effective_base.as_ref().unwrap_or(base);
    let modal = index.modal(doc);
    let title = index.title(doc);
    let mut nodes = vec![(root, web_area(&title))];
    let mut exposed = std::collections::BTreeMap::new();
    let roots = match modal {
        Some(id) if is_in_hidden(doc, id) => vec![],
        Some(id) => vec![id],
        None => doc.flat_children(doc.root()).into_owned(),
    };
    let modal_disabled = modal
        .and_then(|id| {
            std::iter::successors(doc.flat_parent(id), |&p| doc.flat_parent(p))
                .find_map(|id| aria_disabled(doc, id))
        })
        .unwrap_or(false);
    let mut stack: Vec<_> = roots
        .iter()
        .rev()
        .map(|&id| {
            (
                id,
                0,
                true,
                modal_disabled,
                properties::LiveContext::default(),
            )
        })
        .collect();
    let mut name_updates = Vec::new();
    let mut focus = None;
    let focused = focused(doc);
    let mut live_relevant = std::collections::BTreeMap::new();
    while let Some((id, parent, parent_visible, inherited_disabled, live)) = stack.pop() {
        if excluded(doc, id) {
            continue;
        }
        let visible = visible(doc, id).unwrap_or(parent_visible);
        let disabled = aria_disabled(doc, id).unwrap_or(inherited_disabled);
        let mut children_parent = parent;
        let role = roles::role(doc, id);
        let live = live.child(doc, id, role);
        let node = if !visible || role == Role::Unknown {
            None
        } else if doc.is_text(id) {
            text(doc, id)
        } else if doc.html_element(id).is_some() || doc.is_svg_root(id) {
            Some(if let Some(cache) = cache.as_deref_mut() {
                if cache
                    .properties
                    .get(&id)
                    .is_some_and(|node| node.role() != role)
                {
                    cache.properties.remove(&id);
                }
                cache
                    .properties
                    .entry(id)
                    .or_insert_with(|| {
                        name_updates.push((nodes.len(), id));
                        properties(doc, id, role, base, disabled)
                    })
                    .clone()
            } else {
                name_updates.push((nodes.len(), id));
                properties(doc, id, role, base, disabled)
            })
        } else {
            None
        };
        if let Some(node) = node {
            let ax = allocate(id)?;
            if let Some(v) = live.relevant() {
                live_relevant.insert(ax, v.to_owned());
            }
            if focused == Some(id) {
                focus = Some(ax);
            }
            nodes[parent].1.push_child(ax);
            children_parent = nodes.len();
            exposed.insert(id, (ax, children_parent));
            nodes.push((ax, node));
        }
        if !is_field(doc, id) {
            stack.extend(
                doc.flat_children(id)
                    .iter()
                    .rev()
                    .map(|&c| (c, children_parent, visible, disabled, live)),
            );
        }
    }
    let mut parents: std::collections::BTreeMap<_, _> = nodes
        .iter()
        .enumerate()
        .flat_map(|(index, (_, node))| node.children().iter().map(move |&child| (child, index)))
        .collect();
    if let Some(cache) = cache.as_deref() {
        // What a modal dialog hides keeps its name, and reads the same.
        index.note_all_reads(doc, cache.properties.keys().copied());
    }
    let mut names = Names::new(doc, &index, Default::default());
    let mut claimed = std::collections::BTreeSet::new();
    let mut appended = std::collections::BTreeMap::<usize, Vec<ax::NodeId>>::new();
    let mut order: Vec<_> = exposed
        .iter()
        .map(|(&id, &(_, index))| (index, id))
        .collect();
    order.sort_unstable();
    let mut hint_content = std::collections::BTreeMap::new();
    for &(index, id) in &order {
        let resolve = |target: NodeId| exposed.get(&target).map(|&(ax, _)| ax);
        relate(
            doc,
            &names,
            id,
            &mut nodes[index].1,
            resolve,
            &mut hint_content,
        );
        // Native text fields own only their editor runs, even when empty.
        if doc.is_text_control(id) {
            continue;
        }
        for target in names.targets(id, "aria-owns") {
            let Some(owned) = resolve(target) else {
                continue;
            };
            let Some(&old_parent) = parents.get(&owned) else {
                continue;
            };
            if claimed.contains(&owned)
                || std::iter::successors(Some(index), |&p| parents.get(&nodes[p].0).copied())
                    .any(|p| nodes[p].0 == owned)
            {
                continue;
            }
            claimed.insert(owned);
            let moved = names.owned.to_mut();
            moved.children.entry(id).or_default().push(target);
            moved.transferred.insert(target);
            appended.entry(old_parent).or_default();
            appended.entry(index).or_default().push(owned);
            parents.insert(owned, index);
        }
    }
    // Validate against the current parent graph above, then rewrite each original
    // sibling list once. Listed native children follow all unlisted children.
    for (index, tail) in appended {
        let parent = &mut nodes[index].1;
        #[cfg(test)]
        tests::SIBLING_VISITS.set(tests::SIBLING_VISITS.get() + parent.children().len());
        let children = parent
            .children()
            .iter()
            .filter(|id| !claimed.contains(id))
            .copied()
            .chain(tail)
            .collect::<Vec<_>>();
        parent.set_children(children);
    }
    if let Some(cache) = cache.as_deref()
        && cache.owned != *names.owned
    {
        // Any name can have the text of what was moved in it.
        let kept = |(_, id): &(_, NodeId)| cache.properties.contains_key(id);
        name_updates = order.iter().copied().filter(kept).collect();
    }
    for (index, id) in name_updates {
        let node = &mut nodes[index].1;
        let (name, used_title) = names.name(id, node.role());
        let description = names.description(id, used_title);
        set_name(node, &name, &description);
        if let Some(cache) = cache.as_deref_mut() {
            let cached = cache.properties.get_mut(&id).expect("a kept element");
            set_name(cached, &name, &description);
        }
    }
    // Native selects expose their displayed option label, including the
    // initial default selection before the first live form-state journal.
    let mut options = std::collections::BTreeMap::<_, Vec<_>>::new();
    for &(index, id) in &order {
        if doc.html_element(id) == Some("option")
            && let Some(select) = select_of(doc, id)
        {
            options.entry(select).or_default().push((id, index));
        }
    }
    for (select, options) in options {
        let Some(&(_, index)) = exposed.get(&select) else {
            continue;
        };
        if nodes[index].1.role() != Role::ComboBox {
            continue;
        }
        let chosen = chosen(
            doc,
            select,
            options.iter().map(|&(id, i)| (id, &nodes[i].1)),
        );
        let mut value = String::new();
        for (id, i) in options {
            let option = &mut nodes[i].1;
            if chosen == Some(id) {
                value = option.label().unwrap_or_default().to_owned();
            }
            option.set_selected(chosen == Some(id));
        }
        nodes[index].1.set_value(value);
    }
    // Resolve required ARIA contexts after ownership has established the
    // accessible parent. Generic wrappers are transparent to this lookup.
    for (&id, &(ax_id, index)) in &exposed {
        let role = nodes[index].1.role();
        if !needs_context(doc, id, role) {
            continue;
        }
        let above = std::iter::successors(parents.get(&ax_id).copied(), |&p| {
            parents.get(&nodes[p].0).copied()
        })
        .map(|p| nodes[p].1.role());
        if !in_context(doc, id, role, above) {
            drop_role(&names, id, &mut nodes[index].1);
        }
    }
    let places = collections::apply(&mut nodes, |ax_id| {
        let A11yNode::Dom(item) = ids.resolve(ax::TreeId::ROOT, ax_id)? else {
            return None;
        };
        doc.attribute_str(item.node, "aria-setsize")?
            .trim()
            .parse()
            .ok()
    });
    if let Some(cache) = cache {
        cache.owned = names.owned.into_owned();
        let dom = |index: usize| match index {
            0 => doc.root(),
            index => order[index - 1].1,
        };
        let kept = nodes.iter().enumerate().map(|(index, (ax, node))| {
            let parent = parents.get(ax).map_or(doc.root(), |&parent| dom(parent));
            (dom(index), *ax, parent, node.role())
        });
        cache.keep(
            doc,
            kept,
            places.into_iter().map(|(i, place)| (dom(i), place)),
            index,
        );
    }
    Ok(AccessibleDocument {
        root,
        focus,
        nodes,
        live_relevant,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    thread_local! {
        pub(super) static SIBLING_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn wide_ownership_visits_each_original_sibling_once() {
        use vellium_journal::{BatchDecoder, BatchWriter};
        use vellium_types::journal::{AtomKind, Opcode};
        const COUNT: u32 = 512;
        let root = NodeId::from_raw(1);
        let mut doc = Document::new(root, style::context::QuirksMode::NoQuirks).unwrap();
        let mut writer = BatchWriter::new();
        let mut atom = |kind, text: &str| {
            writer
                .intern(kind, &text.encode_utf16().collect::<Vec<_>>())
                .unwrap()
        };
        let ns = atom(AtomKind::Namespace, "http://www.w3.org/1999/xhtml");
        let tag = atom(AtomKind::Tag, "div");
        let id = atom(AtomKind::Attribute, "id");
        let owns = atom(AtomKind::Attribute, "aria-owns");
        writer.record(Opcode::CreateElement, 0, 2, tag, ns).unwrap();
        writer.record(Opcode::Insert, 0, 1, 2, 0).unwrap();
        let mut claims = Vec::new();
        for child in 3..COUNT + 3 {
            let name = format!("child{child}");
            writer
                .record(Opcode::CreateElement, 0, child, tag, ns)
                .unwrap();
            writer
                .record(Opcode::SetAttr, 0, child, id, name.as_str())
                .unwrap();
            writer.record(Opcode::Insert, 0, 2, child, 0).unwrap();
            claims.push(name);
        }
        claims.reverse();
        writer
            .record(Opcode::SetAttr, 0, 2, owns, claims.join(" ").as_str())
            .unwrap();
        let mut decoder = BatchDecoder::new(root).unwrap();
        for batch in writer.finish() {
            doc.apply_journal(&mut decoder, &batch).unwrap();
        }
        SIBLING_VISITS.set(0);
        let mut ids = A11yNodeIds::default();
        let tree = build(
            &doc,
            DocumentId::ROOT,
            &mut ids,
            &"https://app.test/".parse().unwrap(),
            None,
        )
        .unwrap();
        let children = tree.nodes[1].1.children();
        let expected: Vec<_> = (3..COUNT + 3)
            .rev()
            .map(|id| {
                ids.id_for(A11yNode::Dom(DocumentId::ROOT.node(NodeId::from_raw(id))))
                    .unwrap()
            })
            .collect();
        assert_eq!(children, expected);
        assert_eq!(SIBLING_VISITS.get(), COUNT as usize);
    }

    #[test]
    fn interactive_and_heading_names_can_come_from_content() {
        for role in [Role::Button, Role::Heading, Role::Link] {
            assert!(roles::name_from_content(role));
        }
        for role in [Role::TextInput, Role::PasswordInput] {
            assert!(!roles::name_from_content(role));
        }
    }
}
