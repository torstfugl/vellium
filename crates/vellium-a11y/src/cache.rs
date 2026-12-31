// SPDX-License-Identifier: MIT
//! Active-document semantic cache. Layout can move an element without changing
//! its name or state. Reuse those properties while sampling fresh geometry.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashSet},
};

use style::{selector_parser::PseudoElement, values::specified::box_::Display};
use vellium_mirror::{ChildChanges, Document};
use vellium_types::{
    DocumentId, NodeId,
    a11y::{
        A11yNodeIds,
        accesskit::{self as ax, Node},
        set_name,
    },
    engine::EngineError,
};

use crate::{
    collections::Place,
    index::Index,
    is_field,
    names::{FILE_NAME, Names, Owned, control_value, pseudo_text},
    roles,
    structure::{Made, Tree, ancestors},
};

#[derive(Debug, Default)]
pub struct ProjectionCache {
    pub(crate) properties: BTreeMap<NodeId, Node>,
    styles: BTreeMap<NodeId, StyleInputs>,
    pub(crate) index: Index,
    pub(crate) tree: Tree,
    /// What `aria-owns` moved in the last projection.
    pub(crate) owned: Owned,
    pub(crate) dirty: BTreeSet<NodeId>,
    /// The dirty nodes with more than a new text or field value.
    pub(crate) dirty_properties: BTreeSet<NodeId>,
    /// Elements with a new attribute that others can read.
    pub(crate) links: BTreeSet<NodeId>,
    pub(crate) children: BTreeMap<NodeId, ChildChanges>,
    /// The elements whose styles give the tree something else than before.
    pub(crate) styled: BTreeSet<NodeId>,
    pub(crate) released: BTreeSet<NodeId>,
    pub(crate) rescan: bool,
    restyled: BTreeSet<NodeId>,
    styles_initialized: bool,
    pub pending: bool,
    pub measure_timings: bool,
}

/// What the changes of the document did to the nodes of the tree.
#[derive(Debug, Default)]
pub struct Edited {
    /// The nodes with a new text or value.
    pub nodes: BTreeSet<NodeId>,
    /// The names and descriptions that changed.
    pub names: Vec<(NodeId, String, String)>,
    /// New nodes, and those with new children, links or places. A new node
    /// comes before those in it.
    pub made: Vec<Made>,
    /// The nodes that are no longer in the tree. Their IDs are retired.
    pub gone: Vec<(NodeId, ax::NodeId)>,
    /// Everything in the document that was put in, taken out or built again,
    /// exposed or not.
    pub rebuilt: HashSet<NodeId>,
    /// The nodes whose child list changed, apart from those in `rebuilt`.
    pub lists: Vec<NodeId>,
}

#[derive(Debug, PartialEq)]
struct StyleInputs {
    display: Option<Display>,
    invisible: bool,
    /// Most elements generate nothing.
    generated: Option<Box<Generated>>,
}

#[derive(Debug, PartialEq)]
struct Generated {
    before: String,
    after: String,
    /// The marker style of a list item.
    marker: Option<(
        style::values::computed::ListStyleType,
        Option<style::values::computed::counters::Content>,
    )>,
}

impl ProjectionCache {
    pub fn apply_changes(&mut self, changes: vellium_mirror::AccessibilityChanges) {
        self.dirty.extend(changes.nodes);
        self.dirty_properties.extend(changes.properties);
        self.links.extend(changes.links);
        for (parent, change) in changes.children {
            self.children.entry(parent).or_default().extend(change);
        }
        self.restyled.extend(changes.restyled);
        for id in changes.markers {
            // The style names the same counter style as before.
            self.styles.remove(&id);
            self.restyled.insert(id);
        }
        for &id in &changes.released {
            self.styles.remove(&id);
            self.restyled.remove(&id);
            self.styled.remove(&id);
        }
        self.released.extend(changes.released);
        self.rescan |= changes.rebuild_scope;
        self.pending |= changes.pending;
    }

    /// First activation samples the document. Subsequent traversals report the
    /// elements Stylo visited, including siblings affected by a structural edit.
    pub(crate) fn refresh_styles(&mut self, doc: &Document) -> bool {
        let initial = !self.styles_initialized;
        self.styles_initialized = true;
        for id in std::mem::take(&mut self.restyled) {
            self.sample_style(doc, id);
            let css = doc.computed_style(id);
            if css.is_some_and(|css| css.get_display().is_none()) {
                self.drop_styles_in(doc, id);
            }
        }
        initial
    }

    /// Stylo drops the styles in a hidden element without a visit to what is
    /// in it, and a name can still come from there.
    fn drop_styles_in(&mut self, doc: &Document, hidden: NodeId) {
        let mut pending = vec![hidden];
        while let Some(id) = pending.pop() {
            let children = doc.children(id).unwrap_or_default().iter().copied();
            for child in children.chain(doc.shadow_root(id)) {
                let dropped = doc.computed_style(child).is_none();
                if dropped && self.styles.remove(&child).is_some() {
                    self.styled.insert(hidden);
                    pending.push(child);
                } else if doc.shadow_host(child).is_some() {
                    pending.push(child);
                }
            }
        }
    }

    pub(crate) fn sample_style(&mut self, doc: &Document, id: NodeId) {
        let css = doc.computed_style(id);
        let generated = Generated {
            before: pseudo_text(doc, id, PseudoElement::Before),
            after: pseudo_text(doc, id, PseudoElement::After),
            marker: css
                .as_ref()
                .filter(|s| s.get_display().is_list_item())
                .map(|s| {
                    let marker = doc.pseudo_style(id, PseudoElement::Marker);
                    let content = marker.map(|marker| marker.get_content().clone());
                    (s.get_list_style_type().clone(), content)
                }),
        };
        let nothing =
            generated.before.is_empty() && generated.after.is_empty() && generated.marker.is_none();
        let next = StyleInputs {
            display: css.as_ref().map(|s| *s.get_display()),
            invisible: css.as_ref().is_some_and(|s| {
                *s.get_visibility() != style::computed_values::visibility::T::Visible
            }),
            generated: (!nothing).then(|| Box::new(generated)),
        };
        if self.styles.get(&id) != Some(&next) {
            self.styles.insert(id, next);
            self.styled.insert(id);
        }
    }

    /// The ID of a node of the last projection.
    pub fn id(&self, id: NodeId) -> Option<ax::NodeId> {
        self.tree.id(id)
    }

    /// What the changes since the last call reach, or `None` to ask for a new
    /// projection.
    pub fn edited(
        &mut self,
        doc: &Document,
        document: DocumentId,
        ids: &mut A11yNodeIds,
        base: &url::Url,
    ) -> Result<Option<Edited>, EngineError> {
        self.refresh_styles(doc);
        // The focus also moves between the fields of a date, which only styles tell.
        if self.rescan || self.tree.focused != crate::focused(doc) {
            return Ok(None);
        }
        // What a file input says of its files is the value of the input.
        let names_file = |id: &NodeId| {
            let around = doc.parent(*id);
            around.and_then(|id| doc.attribute_str(id, "part")) == Some(FILE_NAME)
        };
        if self.dirty.iter().any(names_file) {
            return Ok(None);
        }
        // The text in a textarea is its value until someone types in it.
        let areas = self.dirty.iter().filter(|&&id| doc.is_text(id));
        let areas = areas.flat_map(|&id| ancestors(doc, id));
        let areas = areas.filter(|&id| doc.html_element(id) == Some("textarea"));
        self.dirty.extend(areas.collect::<Vec<_>>());
        // A text gets a node or loses it, as one that is put in or taken out.
        let turned = self.dirty.iter().copied().filter(|&id| {
            doc.is_text(id)
                && doc.is_connected(id)
                && self.tree.id(id).is_some() != crate::text(doc, id).is_some()
        });
        self.styled.extend(turned.collect::<Vec<_>>());
        if !self.children.is_empty() || !self.links.is_empty() || !self.styled.is_empty() {
            return self.restructured(doc, document, ids, base);
        }
        if !self.dirty_properties.is_empty() || !self.dirty.iter().all(|&id| self.follows(doc, id))
        {
            return Ok(None);
        }
        let mut edited = Edited {
            nodes: self.dirty.clone(),
            ..Edited::default()
        };
        let reached = self.reached(doc, self.dirty.iter().copied());
        let named = |&id: &NodeId| {
            self.index.readers(id).next().is_some()
                || !self.dirty.contains(&id) && self.names_from_content(doc, id)
        };
        // Owned content reaches a name from outside the element.
        if !self.owned.children.is_empty() && reached.iter().any(named) {
            return Ok(None);
        }
        let dropped = self.rename(doc, reached, &mut edited);
        Ok(dropped.is_some_and(|ids| ids.is_empty()).then_some(edited))
    }

    fn names_from_content(&self, doc: &Document, id: NodeId) -> bool {
        roles::name_from_content(roles::role(doc, id))
            || matches!(
                doc.html_element(id),
                Some("label" | "legend" | "figcaption" | "caption")
            )
    }

    /// Whether a node changes only by its text or value.
    pub(crate) fn follows(&self, doc: &Document, id: NodeId) -> bool {
        let node = self.properties.get(&id);
        doc.is_text(id) || node.is_some_and(|node| roles::is_text_input(node.role()))
    }

    /// Names nodes again, and returns those that have another role in the tree
    /// than of their own. `None` if a name reaches more than its node.
    pub(crate) fn rename(
        &mut self,
        doc: &Document,
        reached: BTreeSet<NodeId>,
        edited: &mut Edited,
    ) -> Option<Vec<NodeId>> {
        let mut dropped = Vec::new();
        let names = Names::new(doc, &self.index, Cow::Borrowed(&self.owned));
        for id in reached {
            if self.tree.id(id).is_none() {
                // It is named again once it is back.
                self.properties.remove(&id);
            }
            let Some(node) = self.properties.get_mut(&id) else {
                continue;
            };
            let (name, used_title) = names.name(id, node.role());
            let description = names.description(id, used_title);
            if self.tree.role(id) != Some(node.role()) {
                dropped.push(id);
            }
            if node.label().unwrap_or_default() != name
                || node.description().unwrap_or_default() != description
            {
                // A select shows the name of its option.
                if doc.html_element(id) == Some("option") {
                    return None;
                }
                set_name(node, &name, &description);
                edited.names.push((id, name, description));
            }
        }
        Some(dropped)
    }

    /// The changed nodes and those that can take a name from them.
    pub(crate) fn reached(
        &self,
        doc: &Document,
        changed: impl Iterator<Item = NodeId>,
    ) -> BTreeSet<NodeId> {
        let mut reached = BTreeSet::new();
        let mut pending: Vec<_> = changed.collect();
        while let Some(id) = pending.pop() {
            if reached.insert(id) {
                pending.extend(doc.flat_parent(id));
                pending.extend(self.index.readers(id));
            }
        }
        reached
    }

    /// Starts to follow a new projection.
    pub(crate) fn keep(
        &mut self,
        doc: &Document,
        nodes: impl Iterator<Item = (NodeId, ax::NodeId, NodeId, ax::Role)>,
        places: impl Iterator<Item = (NodeId, Place)>,
        index: Index,
    ) {
        self.tree = Tree::new(doc, &index, nodes, places);
        self.index = index;
    }

    /// Settles what [`Self::edited`] gave, once the nodes have it.
    pub fn settle(&mut self, doc: &Document) {
        for id in std::mem::take(&mut self.dirty) {
            // Any other element with such a role shows its text instead.
            if is_field(doc, id)
                && let Some(field) = self.properties.get_mut(&id)
                && roles::is_text_input(field.role())
            {
                field.set_value(control_value(doc, id));
            }
        }
        self.forget_changes();
    }

    pub fn invalidate(&mut self, doc: &Document) {
        if self.rescan
            || !self.children.is_empty()
            || !self.links.is_empty()
            || !self.styled.is_empty()
        {
            self.properties.clear();
        } else {
            for id in self.reached(doc, self.dirty.iter().copied()) {
                self.properties.remove(&id);
            }
        }
        self.forget_changes();
    }

    fn forget_changes(&mut self) {
        self.dirty.clear();
        self.dirty_properties.clear();
        self.links.clear();
        self.children.clear();
        self.styled.clear();
        self.released.clear();
        self.rescan = false;
        self.pending = false;
    }
}
