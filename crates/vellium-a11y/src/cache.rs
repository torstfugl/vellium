// SPDX-License-Identifier: MIT
//! Active-document semantic cache. Layout can move an element without changing
//! its name or state. Reuse those properties while sampling fresh geometry.

use std::collections::{BTreeMap, BTreeSet};

use style::{selector_parser::PseudoElement, values::specified::box_::Display};
use vellium_mirror::Document;
use vellium_types::{
    NodeId,
    a11y::{
        accesskit::{Node, Role},
        set_name,
    },
};

use crate::{
    index::Index,
    names::{Names, control_value, pseudo_text},
    roles,
};

#[derive(Debug, Default)]
pub struct ProjectionCache {
    pub(crate) properties: BTreeMap<NodeId, Node>,
    styles: BTreeMap<NodeId, StyleInputs>,
    pub(crate) index: Index,
    /// Whether any node owns another through `aria-owns`.
    pub(crate) owns: bool,
    dirty: BTreeSet<NodeId>,
    /// Whether anything but text and field values is dirty.
    properties_dirty: bool,
    rescan: bool,
    restyled: BTreeSet<NodeId>,
    styles_initialized: bool,
    pub pending: bool,
    pub measure_timings: bool,
}

/// Text and value edits, and the names and descriptions they changed.
#[derive(Debug)]
pub struct Edited {
    pub nodes: BTreeSet<NodeId>,
    pub names: Vec<(NodeId, String, String)>,
}

#[derive(Debug, PartialEq)]
struct StyleInputs {
    display: Option<Display>,
    invisible: bool,
    before: String,
    after: String,
    /// The marker style of a list item.
    marker: Option<style::values::computed::ListStyleType>,
}

impl ProjectionCache {
    pub fn apply_changes(&mut self, changes: vellium_mirror::AccessibilityChanges) {
        self.dirty.extend(changes.nodes);
        self.properties_dirty |= !changes.properties.is_empty();
        self.restyled.extend(changes.restyled);
        for id in changes.released {
            self.styles.remove(&id);
            self.restyled.remove(&id);
        }
        self.rescan |=
            changes.rebuild_scope || !changes.links.is_empty() || !changes.children.is_empty();
        self.pending |= changes.pending;
    }

    /// First activation samples the document. Subsequent traversals report the
    /// elements Stylo visited, including siblings affected by a structural edit.
    pub(crate) fn refresh_styles(&mut self, doc: &Document) -> bool {
        let initial = !self.styles_initialized;
        self.styles_initialized = true;
        for id in std::mem::take(&mut self.restyled) {
            self.sample_style(doc, id);
        }
        initial
    }

    pub(crate) fn sample_style(&mut self, doc: &Document, id: NodeId) {
        let css = doc.computed_style(id);
        let next = StyleInputs {
            display: css.as_ref().map(|s| *s.get_display()),
            invisible: css.as_ref().is_some_and(|s| {
                *s.get_visibility() != style::computed_values::visibility::T::Visible
            }),
            before: pseudo_text(doc, id, PseudoElement::Before),
            after: pseudo_text(doc, id, PseudoElement::After),
            marker: css
                .as_ref()
                .filter(|s| s.get_display().is_list_item())
                .map(|s| s.get_list_style_type().clone()),
        };
        if self.styles.get(&id) != Some(&next) {
            self.styles.insert(id, next);
            self.rescan = true;
        }
    }

    /// What the changed texts and values reach, if nothing else changed that
    /// a node reads. `None` asks for a new projection.
    pub fn edited(&mut self, doc: &Document) -> Option<Edited> {
        self.refresh_styles(doc);
        let followed = |&id: &NodeId| {
            let node = self.properties.get(&id);
            doc.is_text(id) || node.is_some_and(|node| roles::is_text_input(node.role()))
        };
        if self.rescan || self.properties_dirty || !self.dirty.iter().all(followed) {
            return None;
        }
        let mut edited = Edited {
            nodes: self.dirty.clone(),
            names: Vec::new(),
        };
        let reached = self.reached(doc);
        let named = |&id: &NodeId| {
            self.index.readers(id).next().is_some()
                || !self.dirty.contains(&id) && self.names_from_content(doc, id)
        };
        if !reached.iter().any(named) {
            return Some(edited);
        }
        // Owned content and options reach nodes by more than a name.
        if self.owns || reached.iter().any(|&id| self.in_context(doc, id)) {
            return None;
        }
        let names = Names::new(doc, &self.index);
        for id in reached {
            let Some(node) = self.properties.get_mut(&id) else {
                continue;
            };
            let (name, used_title) = names.name(id, node.role());
            let description = names.description(id, used_title);
            if node.label().unwrap_or_default() != name
                || node.description().unwrap_or_default() != description
            {
                set_name(node, &name, &description);
                edited.names.push((id, name, description));
            }
        }
        Some(edited)
    }

    /// Whether the projection looks at what is around a node to describe it.
    fn in_context(&self, doc: &Document, id: NodeId) -> bool {
        let role = self.properties.get(&id).map(Node::role);
        matches!(doc.html_element(id), Some("option" | "select"))
            || matches!(
                role,
                Some(Role::ListItem | Role::ListBoxOption | Role::TreeItem)
            ) && doc.attribute_str(id, "role").is_some()
    }

    fn names_from_content(&self, doc: &Document, id: NodeId) -> bool {
        roles::name_from_content(roles::role(doc, id))
            || matches!(
                doc.html_element(id),
                Some("label" | "legend" | "figcaption" | "caption")
            )
    }

    /// The changed nodes and those that can take a name from them.
    fn reached(&self, doc: &Document) -> BTreeSet<NodeId> {
        let mut reached = BTreeSet::new();
        let mut pending: Vec<_> = self.dirty.iter().copied().collect();
        while let Some(id) = pending.pop() {
            if reached.insert(id) {
                pending.extend(doc.flat_parent(id));
                pending.extend(self.index.readers(id));
            }
        }
        reached
    }

    /// Settles what [`Self::edited`] gave, once the nodes have it.
    pub fn settle(&mut self, doc: &Document) {
        for id in std::mem::take(&mut self.dirty) {
            if let Some(field) = self.properties.get_mut(&id) {
                field.set_value(control_value(doc, id));
            }
        }
        self.pending = false;
    }

    pub fn invalidate(&mut self, doc: &Document) {
        if self.rescan {
            self.properties.clear();
        } else {
            for id in self.reached(doc) {
                self.properties.remove(&id);
            }
        }
        self.dirty.clear();
        self.properties_dirty = false;
        self.rescan = false;
        self.pending = false;
    }
}
