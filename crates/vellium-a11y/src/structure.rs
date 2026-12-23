// SPDX-License-Identifier: MIT
//! Follows nodes that come, go or move in the last projection. The parts of
//! the document that were put in are built from nothing, and the nodes that
//! read something of them or of what went are put together again.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
};

use vellium_mirror::Document;
use vellium_types::{
    DocumentId, NodeId,
    a11y::{
        A11yNode, A11yNodeIds,
        accesskit::{self as ax, Node, Role},
    },
    engine::EngineError,
};

use crate::{
    Edited, ProjectionCache, aria_disabled, chosen,
    collections::{self, Place, is_list, is_table, is_transparent},
    drop_role, excluded, in_context,
    index::{Index, Reached},
    is_field, is_in_hidden,
    names::Names,
    needs_context, properties, relate, roles, select_of, text, visible, web_area,
};

/// A node of the last projection, without what the layout adds.
#[derive(Debug)]
struct Kept {
    ax: ax::NodeId,
    parent: NodeId,
    /// The role it has in the tree.
    role: Role,
    children: Vec<(NodeId, ax::NodeId)>,
}

/// The exposed DOM nodes of the last projection, and what about the whole
/// document it was built from.
#[derive(Debug, Default)]
pub(crate) struct Tree {
    nodes: HashMap<NodeId, Kept>,
    places: HashMap<NodeId, Place>,
    focused: Option<NodeId>,
    modal: Option<NodeId>,
    title: String,
    base: Option<String>,
}

/// A new version of a node, without its bounds and its text runs.
#[derive(Debug)]
pub struct Made {
    pub id: NodeId,
    pub ax: ax::NodeId,
    pub parent: NodeId,
    /// Whether it is new or was built again with everything in it.
    pub fresh: bool,
    pub node: Node,
}

/// What an element takes from those around it.
#[derive(Clone, Copy)]
struct Around {
    parent: NodeId,
    visible: bool,
    disabled: bool,
}

fn ancestors(doc: &Document, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    std::iter::successors(doc.composed_parent(id), |&id| doc.composed_parent(id))
}

/// Whether slots decide where the children of a node are.
fn has_slots(doc: &Document, id: NodeId) -> bool {
    doc.shadow_root(id).is_some() || doc.containing_shadow_root(id).is_some()
}

/// Whether an element shows a child, which it does not in place of its shadow
/// tree, its slotted nodes or its value.
fn shows_child(doc: &Document, parent: NodeId, child: NodeId) -> bool {
    let replaced = doc.parent(child) == Some(parent)
        && (doc.shadow_root(parent).is_some() || !doc.assigned_nodes(parent).is_empty());
    !replaced && !is_field(doc, parent)
}

impl Tree {
    pub fn new(
        doc: &Document,
        index: &Index,
        nodes: impl Iterator<Item = (NodeId, ax::NodeId, NodeId, Role)>,
        places: impl Iterator<Item = (NodeId, Place)>,
    ) -> Self {
        let mut tree = Self {
            nodes: HashMap::with_capacity(nodes.size_hint().0),
            places: places.collect(),
            focused: doc.focused(),
            modal: index.modal(doc),
            title: index.title(doc),
            base: index.base_href(doc).map(str::to_owned),
        };
        // A node comes after the one it is in.
        for (id, ax, parent, role) in nodes {
            if let Some(parent) = tree.nodes.get_mut(&parent) {
                parent.children.push((id, ax));
            }
            let children = Vec::new();
            tree.nodes.insert(
                id,
                Kept {
                    ax,
                    parent,
                    role,
                    children,
                },
            );
        }
        // Most have one child, and a list grows to four at first.
        for kept in tree.nodes.values_mut() {
            kept.children.shrink_to_fit();
        }
        tree
    }

    pub fn id(&self, id: NodeId) -> Option<ax::NodeId> {
        self.nodes.get(&id).map(|kept| kept.ax)
    }

    pub fn role(&self, id: NodeId) -> Option<Role> {
        self.nodes.get(&id).map(|kept| kept.role)
    }

    /// The exposed ancestors of an exposed node.
    fn above(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(Some(id), |id| {
            let parent = self.nodes[id].parent;
            (parent != *id).then_some(parent)
        })
        .skip(1)
    }

    /// The nearest exposed node around one that may not be exposed.
    fn exposed_around(&self, doc: &Document, id: NodeId) -> NodeId {
        std::iter::successors(Some(id), |&id| doc.flat_parent(id))
            .find(|id| self.nodes.contains_key(id))
            .unwrap_or(doc.root())
    }

    /// `None` where nothing is exposed.
    fn around(&self, doc: &Document, id: NodeId) -> Option<Around> {
        let mut in_modal = self.modal.is_none();
        let (mut shown, mut disabled, mut parent) = (None, None, None);
        let mut below = id;
        for id in std::iter::successors(doc.flat_parent(id), |&id| doc.flat_parent(id)) {
            let child = std::mem::replace(&mut below, id);
            // What is around the modal dialog only disables it.
            if in_modal && self.modal.is_some() {
                disabled = disabled.or_else(|| aria_disabled(doc, id));
                continue;
            }
            if excluded(doc, id) || !shows_child(doc, id, child) {
                return None;
            }
            shown = shown.or_else(|| visible(doc, id));
            disabled = disabled.or_else(|| aria_disabled(doc, id));
            parent = parent.or_else(|| self.nodes.contains_key(&id).then_some(id));
            in_modal |= self.modal == Some(id);
        }
        in_modal.then(|| Around {
            parent: parent.unwrap_or(doc.root()),
            visible: shown.unwrap_or(true),
            disabled: disabled.unwrap_or(false),
        })
    }

    /// The exposed nodes right below one that was not built again.
    fn children(
        &self,
        doc: &Document,
        parent: NodeId,
        rebuilt: &HashSet<NodeId>,
    ) -> Vec<(NodeId, ax::NodeId)> {
        // Most are the ones it had, which need no search.
        let mut old = self.nodes[&parent].children.iter().copied().peekable();
        let mut children = Vec::with_capacity(old.len());
        let mut pending = match self.modal {
            _ if is_field(doc, parent) => Vec::new(),
            Some(modal) if parent == doc.root() => vec![modal],
            _ => doc.flat_children(parent).into_owned(),
        };
        pending.reverse();
        while let Some(id) = pending.pop() {
            while old.next_if(|(id, _)| rebuilt.contains(id)).is_some() {}
            if let Some(child) = old.next_if(|child| child.0 == id) {
                children.push(child);
            } else if let Some(kept) = self.nodes.get(&id) {
                children.push((id, kept.ax));
            } else if !excluded(doc, id) && !is_field(doc, id) {
                pending.extend(doc.flat_children(id).iter().rev());
            }
        }
        children
    }
}

/// The kept tree as the lists and tables in it are counted.
struct Counted<'a> {
    cache: &'a ProjectionCache,
    doc: &'a Document,
    /// Stands in for the nodes without properties.
    plain: Node,
}

impl collections::Nodes for Counted<'_> {
    type Id = NodeId;
    fn children(&self, id: NodeId) -> impl DoubleEndedIterator<Item = NodeId> {
        self.cache.tree.nodes[&id]
            .children
            .iter()
            .map(|child| child.0)
    }
    fn role(&self, id: NodeId) -> Role {
        self.cache.tree.nodes[&id].role
    }
    fn node(&self, id: NodeId) -> &Node {
        self.cache.properties.get(&id).unwrap_or(&self.plain)
    }
    fn declared_size(&self, id: NodeId) -> Option<usize> {
        let size = self.doc.attribute_str(id, "aria-setsize")?;
        size.trim().parse().ok()
    }
}

impl ProjectionCache {
    /// The new version of a node that is still in the tree.
    pub fn compose(&self, doc: &Document, id: NodeId) -> Made {
        self.compose_all(doc, [id], &HashSet::new()).remove(0)
    }

    fn compose_all(
        &self,
        doc: &Document,
        ids: impl IntoIterator<Item = NodeId>,
        fresh: &HashSet<NodeId>,
    ) -> Vec<Made> {
        let names = Names::new(doc, &self.index, Cow::Borrowed(&self.owned));
        let nodes = &self.tree.nodes;
        let resolve = |id: NodeId| nodes.get(&id).map(|kept| kept.ax);
        let mut hint_content = BTreeMap::new();
        let mut selects = HashMap::new();
        let mut chosen_in = |select| {
            *selects
                .entry(select)
                .or_insert_with(|| self.chosen_in(doc, select))
        };
        let compose = |id| {
            let kept = &nodes[&id];
            let mut node = if id == doc.root() {
                web_area(&self.tree.title)
            } else if let Some(properties) = self.properties.get(&id) {
                properties.clone()
            } else {
                text(doc, id).expect("a text with a node")
            };
            if !kept.children.is_empty() {
                let children = kept.children.iter().map(|child| child.1);
                node.set_children(children.collect::<Vec<_>>());
            }
            relate(doc, &names, id, &mut node, resolve, &mut hint_content);
            if doc.html_element(id) == Some("option") {
                if let Some(select) = select_of(doc, id)
                    && self.tree.role(select) == Some(Role::ComboBox)
                {
                    node.set_selected(chosen_in(select) == Some(Some(id)));
                }
            } else if doc.html_element(id) == Some("select")
                && kept.role == Role::ComboBox
                && let Some(option) = chosen_in(id)
            {
                let option = option.map(|option| &self.properties[&option]);
                node.set_value(option.and_then(Node::label).unwrap_or_default());
            }
            if kept.role != node.role() {
                drop_role(&names, id, &mut node);
            }
            if let Some(place) = self.tree.places.get(&id) {
                place.set(&mut node);
            }
            Made {
                id,
                ax: kept.ax,
                parent: kept.parent,
                fresh: fresh.contains(&id),
                node,
            }
        };
        ids.into_iter().map(compose).collect()
    }

    /// The option that a select shows, if it has options.
    fn chosen_in(&self, doc: &Document, select: NodeId) -> Option<Option<NodeId>> {
        let mut options = Vec::new();
        let mut pending = vec![select];
        while let Some(id) = pending.pop() {
            if doc.html_element(id) == Some("option") && select_of(doc, id) == Some(select) {
                options.push((id, &self.properties[&id]));
            }
            let children = self.tree.nodes[&id].children.iter();
            pending.extend(children.map(|child| child.0).rev());
        }
        (!options.is_empty()).then(|| chosen(doc, select, options.into_iter()))
    }

    /// [`Self::edited`] when child lists changed, or links or styles.
    pub(crate) fn restructured(
        &mut self,
        doc: &Document,
        document: DocumentId,
        ids: &mut A11yNodeIds,
        base: &url::Url,
    ) -> Result<Option<Edited>, EngineError> {
        if !self.owned.children.is_empty() || self.tree.nodes.is_empty() {
            return Ok(None);
        }
        let Some((roots, lists)) = self.changed_parts(doc) else {
            return Ok(None);
        };
        let covered =
            |id| roots.contains(&id) || ancestors(doc, id).any(|above| roots.contains(&above));
        let stays = |id: &NodeId| doc.is_connected(*id) && !covered(*id);
        let changed = self.links.iter().chain(&self.dirty_properties);
        if changed.copied().any(|id| stays(&id))
            || self.tree.focused != doc.focused()
            || self.tree.focused.is_some_and(|id| !stays(&id))
            || self
                .tree
                .modal
                .is_some_and(|id| !stays(&id) || is_in_hidden(doc, id))
        {
            return Ok(None);
        }
        let mut edited = Edited {
            nodes: self.dirty.iter().copied().filter(stays).collect(),
            lists: lists.iter().copied().filter(stays).collect(),
            ..Edited::default()
        };
        if !edited.nodes.iter().all(|&id| self.follows(doc, id)) {
            return Ok(None);
        }
        // Until the nodes have this, only a new projection can follow it.
        self.rescan = true;

        let mut reached = Reached::default();
        let mut old = self.take_out(doc, &roots, &mut edited.rebuilt, &mut reached);
        self.put_in(doc, &roots, &mut reached);
        for &list in &lists {
            self.index.relabel_around(doc, list, &mut reached);
        }
        self.index.settle(doc, &mut reached);
        let base_href = self.index.base_href(doc);
        if self.index.modal(doc) != self.tree.modal
            || self.index.title(doc) != self.tree.title
            || base_href != self.tree.base.as_deref()
        {
            return Ok(None);
        }
        let joined = base_href.and_then(|href| base.join(href).ok());
        let base = joined.as_ref().unwrap_or(base);

        let owns = |&id: &NodeId| doc.attribute_str(id, "aria-owns").is_some();
        if reached.readers.iter().any(owns) {
            return Ok(None);
        }

        // Every part goes in below a node that stays.
        let mut parents: BTreeSet<_> = edited
            .lists
            .iter()
            .map(|&list| self.tree.exposed_around(doc, list))
            .collect();
        let mut fresh = Vec::new();
        for &root in &roots {
            let Some(around) = self.tree.around(doc, root) else {
                continue;
            };
            parents.insert(around.parent);
            if !self.build_part(doc, document, ids, base, root, around, &mut fresh)? {
                return Ok(None);
            }
        }
        for &parent in &parents {
            let children = self.tree.children(doc, parent, &edited.rebuilt);
            let parent = self
                .tree
                .nodes
                .get_mut(&parent)
                .expect("a parent that stays");
            parent.children = children;
        }
        old.retain(|id, _| !self.tree.nodes.contains_key(id));
        for (id, ax) in old {
            let owner = document.node(id);
            for node in [
                A11yNode::Dom(owner),
                A11yNode::Before(owner),
                A11yNode::After(owner),
                A11yNode::ListMarker(owner),
            ] {
                ids.retire(node);
            }
            ids.finish_text_runs(owner, 0);
            edited.gone.push((id, ax));
        }

        let is_fresh: HashSet<_> = fresh.iter().copied().collect();
        let names = Names::new(doc, &self.index, Cow::Borrowed(&self.owned));
        for &id in &fresh {
            if let Some(node) = self.properties.get_mut(&id) {
                let (name, used_title) = names.name(id, node.role());
                let description = names.description(id, used_title);
                vellium_types::a11y::set_name(node, &name, &description);
            }
        }
        let changed = edited
            .nodes
            .iter()
            .chain(&edited.lists)
            .copied()
            .chain(roots.iter().filter_map(|&root| doc.flat_parent(root)))
            .chain(reached.readers.iter().copied());
        let mut renamed = self.reached(doc, changed);
        renamed.retain(|id| !is_fresh.contains(id));
        let Some(dropped) = self.rename(doc, renamed, &mut edited) else {
            return Ok(None);
        };
        self.drop_roles(doc, &fresh);

        let mut remade = self.count(doc, &parents, &fresh);
        remade.extend(parents);
        remade.extend(dropped);
        remade.extend(&reached.readers);
        // A popover's place and content decide what its invoker says of it.
        remade.extend(&self.index.invokers);
        remade.retain(|id| self.tree.nodes.contains_key(id) && !is_fresh.contains(id));
        edited.made = self.compose_all(doc, remade.into_iter().chain(fresh), &is_fresh);
        Ok(Some(edited))
    }

    /// The topmost parts of the document to build again, and the nodes whose
    /// child list changed. `None` if a change reaches further than those.
    fn changed_parts(&self, doc: &Document) -> Option<(BTreeSet<NodeId>, Vec<NodeId>)> {
        let mut roots = BTreeSet::new();
        let mut lists = Vec::new();
        for (&list, change) in &self.children {
            if !doc.is_connected(list) {
                continue;
            }
            if has_slots(doc, list) {
                return None;
            }
            lists.push(list);
            let inserted = change.inserted.iter().copied();
            roots.extend(inserted.filter(|&id| doc.parent(id) == Some(list)));
            // Only the first summary opens them.
            if doc.html_element(list) == Some("details") {
                let children = doc.children(list).unwrap_or_default();
                let summary = |id: &NodeId| doc.html_element(*id) == Some("summary");
                roots.extend(children.iter().copied().filter(summary));
            }
        }
        for &id in &self.styled {
            if !doc.is_connected(id) {
                continue;
            }
            if has_slots(doc, id) || doc.assigned_slot(id).is_some() {
                return None;
            }
            roots.insert(id);
        }
        // A select shows its options, and a textarea the text in it.
        let shows = |id: &NodeId| matches!(doc.html_element(*id), Some("select" | "textarea"));
        let around: Vec<_> = roots
            .iter()
            .chain(&lists)
            .flat_map(|&id| std::iter::once(id).chain(ancestors(doc, id)).filter(shows))
            .collect();
        roots.extend(around);
        let topmost = |id: &NodeId| !ancestors(doc, *id).any(|above| roots.contains(&above));
        Some((roots.iter().copied().filter(topmost).collect(), lists))
    }

    /// Takes out all that was put in, taken out or has to be built again.
    /// Returns the exposed nodes among them.
    fn take_out(
        &mut self,
        doc: &Document,
        roots: &BTreeSet<NodeId>,
        rebuilt: &mut HashSet<NodeId>,
        reached: &mut Reached,
    ) -> HashMap<NodeId, ax::NodeId> {
        let removed = self.children.values().flat_map(|change| &change.removed);
        let mut pending: Vec<_> = roots
            .iter()
            .chain(removed)
            .chain(&self.released)
            .copied()
            .collect();
        let mut old = HashMap::new();
        while let Some(id) = pending.pop() {
            if !rebuilt.insert(id) {
                continue;
            }
            if let Some(kept) = self.tree.nodes.remove(&id) {
                old.insert(id, kept.ax);
            }
            self.tree.places.remove(&id);
            self.properties.remove(&id);
            self.index.remove(id, reached);
            pending.extend(doc.children(id).unwrap_or_default());
            pending.extend(doc.shadow_root(id));
        }
        old
    }

    fn put_in(&mut self, doc: &Document, roots: &BTreeSet<NodeId>, reached: &mut Reached) {
        let mut pending: Vec<_> = roots.iter().copied().collect();
        while let Some(id) = pending.pop() {
            self.index.insert(doc, id, reached);
            pending.extend(doc.children(id).unwrap_or_default());
            pending.extend(doc.shadow_root(id));
        }
    }

    /// Builds the exposed nodes from `root` down, without their names. False
    /// if one of them changes nodes elsewhere.
    #[expect(clippy::too_many_arguments)]
    fn build_part(
        &mut self,
        doc: &Document,
        document: DocumentId,
        ids: &mut A11yNodeIds,
        base: &url::Url,
        root: NodeId,
        around: Around,
        fresh: &mut Vec<NodeId>,
    ) -> Result<bool, EngineError> {
        let top = around.parent;
        let mut pending = vec![(root, around)];
        while let Some((id, around)) = pending.pop() {
            if excluded(doc, id) {
                continue;
            }
            if doc.attribute_str(id, "aria-owns").is_some() {
                return Ok(false);
            }
            let mut inside = Around {
                parent: around.parent,
                visible: visible(doc, id).unwrap_or(around.visible),
                disabled: aria_disabled(doc, id).unwrap_or(around.disabled),
            };
            let role = roles::role(doc, id);
            let element = doc.html_element(id).is_some() || doc.is_svg_root(id);
            let exposed = inside.visible
                && role != Role::Unknown
                && (element || doc.is_text(id) && text(doc, id).is_some());
            if exposed {
                let role = if element {
                    let node = properties(doc, id, role, base, inside.disabled);
                    self.properties.insert(id, node);
                    role
                } else {
                    Role::Label
                };
                let ax = ids
                    .id_for(A11yNode::Dom(document.node(id)))
                    .ok_or_else(|| {
                        EngineError::Resource("accessibility node IDs exhausted".into())
                    })?;
                if around.parent != top {
                    let parent = self.tree.nodes.get_mut(&around.parent);
                    parent.expect("a built parent").children.push((id, ax));
                }
                let kept = Kept {
                    ax,
                    parent: around.parent,
                    role,
                    children: Vec::new(),
                };
                self.tree.nodes.insert(id, kept);
                fresh.push(id);
                inside.parent = id;
            }
            if !is_field(doc, id) {
                pending.extend(
                    doc.flat_children(id)
                        .iter()
                        .rev()
                        .map(|&child| (child, inside)),
                );
            }
        }
        Ok(true)
    }

    /// Drops the roles that need another context than they have. A projection
    /// does this in the order of the node IDs, so a node sees the dropped role
    /// only of those before it.
    fn drop_roles(&mut self, doc: &Document, fresh: &[NodeId]) {
        let mut ids: Vec<_> = fresh.to_vec();
        ids.sort_unstable();
        for id in ids {
            let role = self.tree.nodes[&id].role;
            if !needs_context(doc, id, role) {
                continue;
            }
            let above = self.tree.above(id).map(|above| {
                let own = self.properties.get(&above).filter(|_| above > id);
                own.map_or(self.tree.nodes[&above].role, Node::role)
            });
            if !in_context(doc, id, role, above) {
                let kept = self.tree.nodes.get_mut(&id).expect("a built node");
                kept.role = Role::GenericContainer;
            }
        }
    }

    /// Counts the lists and tables that changed, and returns the nodes that
    /// have another place in them.
    fn count(
        &mut self,
        doc: &Document,
        parents: &BTreeSet<NodeId>,
        fresh: &[NodeId],
    ) -> BTreeSet<NodeId> {
        let holds = |role| is_list(role) || is_table(role);
        let mut roots: BTreeSet<_> = fresh
            .iter()
            .copied()
            .filter(|id| holds(self.tree.nodes[id].role))
            .collect();
        for &parent in parents {
            let around = std::iter::once(parent).chain(self.tree.above(parent));
            let mut passed = around.skip_while(|id| {
                let role = self.tree.nodes[id].role;
                is_transparent(role) || role == Role::Row
            });
            roots.extend(passed.next().filter(|id| holds(self.tree.nodes[id].role)));
        }
        let counted = Counted {
            cache: self,
            doc,
            plain: Node::new(Role::Unknown),
        };
        let mut places = Vec::new();
        for root in roots {
            collections::count(&counted, root, |id, place| places.push((id, place)));
        }
        let places = places.into_iter();
        places
            .filter(|&(id, place)| self.tree.places.insert(id, place) != Some(place))
            .map(|(id, _)| id)
            .collect()
    }
}
