// SPDX-License-Identifier: MIT
//! What `parseMarkup` of vellium-dom calls. Of a long fragment, the engine
//! makes the plain nodes itself, and script gets an object for one when it
//! first asks for it.

use rustc_hash::{FxHashMap, FxHashSet};
use v8::{Local, PinScope, Value};
use vellium_types::{
    NodeId,
    engine::{
        EngineError, FragmentContext, KeptFragment, ParsedName, ParsedNode, PlainNames, SharedName,
    },
    fragment::{MirrorRead, NodeKind},
};

use crate::bindings::{
    adjust_external_memory, internalized, string, throw, throw_engine, two_byte, unsigned, utf16,
    with_bridge,
};

const HTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";
/// With fewer plain nodes, a call for them costs more than it saves.
const FEWEST_DEFERRED: usize = 64;
/// What is below a node comes in one call when it is no more than this.
const LISTED_AT_ONCE: usize = 64;

/// About what a node takes in the engine with its layout. V8 is told of it for
/// nodes that script has no object for. It sees nothing else of them, and would
/// collect a long page that is closed much later than one with objects.
const NODE_BYTES: i64 = 1000;

/// What the bindings keep for the parser.
#[derive(Default)]
pub(crate) struct Parsed {
    plain: PlainNames,
    /// What the last fragment has besides the nodes that the engine kept,
    /// until script has ids for those.
    waiting: Option<Vec<ParsedNode>>,
    /// How many nodes have no object in script.
    without_object: i64,
}

fn count_without_object(scope: &mut PinScope<'_, '_>, change: i64) {
    with_bridge(scope, |bridge| bridge.parsed.without_object += change);
    adjust_external_memory(scope, change * NODE_BYTES);
}

/// Called when the context goes.
pub(crate) fn forget(scope: &mut PinScope<'_, '_>) {
    let count = with_bridge(scope, |bridge| bridge.parsed.without_object);
    count_without_object(scope, -count);
}

/// `parsedGone(count)` tells of nodes that were released without ever having
/// an object.
pub(crate) fn gone(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    _: v8::ReturnValue,
) {
    if let Some(count) = unsigned(args.get(0)) {
        count_without_object(scope, -i64::from(count));
    }
}

/// `deferNodes(elements, attributes)` names the HTML elements that do no more
/// than exist, and the attributes that do more on some element.
pub(crate) fn defer(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    _: v8::ReturnValue,
) {
    let mut names = |value| -> Option<FxHashSet<Box<str>>> {
        let list = Local::<v8::Array>::try_from(value).ok()?;
        (0..list.length())
            .map(|index| {
                let name = list.get_index(scope, index)?;
                Some(string(scope, name)?.into())
            })
            .collect()
    };
    let (Some(elements), Some(special)) = (names(args.get(0)), names(args.get(1))) else {
        throw(scope, "invalid names", false);
        return;
    };
    with_bridge(scope, |bridge| {
        bridge.parsed.plain = PlainNames {
            elements,
            special_attributes: special,
            fewest: FEWEST_DEFERRED,
        };
    });
}

/// `parseFragment(html, context, inForm, defer)`. With `defer` it can answer
/// with -1, how many nodes the engine is to make, the names that need an atom,
/// each with its kind, and the ids and names in the fragment. `createParsed`
/// then has the nodes.
pub(crate) fn parse(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    // The context is the id of a node, or the name of an HTML element.
    let name = string(scope, args.get(1));
    let context = match &name {
        Some(name) => Some(FragmentContext::Html {
            name,
            in_form: args.get(2).is_true(),
        }),
        None => unsigned(args.get(1)).map(|id| FragmentContext::Node(NodeId::from_raw(id))),
    };
    let (Some(html), Some(context)) = (utf16(scope, args.get(0)), context) else {
        throw(scope, "invalid fragment arguments", false);
        return;
    };
    let defer = args.get(3).is_true();
    let parsed = with_bridge(scope, |bridge| {
        // A recording has only what the journal carries.
        if defer && bridge.tap.is_none() {
            let plain = &bridge.parsed.plain;
            return bridge.engine.parse_and_keep(context, &html, plain);
        }
        Ok(KeptFragment {
            nodes: bridge.engine.parse_fragment(context, &html)?,
            kept: 0,
            atoms: Vec::new(),
            given: Vec::new(),
        })
    });
    let fragment = match parsed {
        Ok(fragment) => fragment,
        Err(error) => return throw_engine(scope, error),
    };
    let mut list = NodeList::default();
    let built = if fragment.kept == 0 {
        list.nodes(scope, fragment.nodes, &mut [].iter())
    } else {
        let built = list.kept(scope, &fragment);
        with_bridge(scope, |bridge| bridge.parsed.waiting = Some(fragment.nodes));
        built
    };
    list.answer(scope, built, &mut result);
}

/// `createParsed(ids, atoms)` has the engine make the plain nodes of the last
/// fragment, and answers with the list of all its nodes as `parseFragment` does.
pub(crate) fn create(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let waiting = with_bridge(scope, |bridge| bridge.parsed.waiting.take());
    let (Some(ids), Some(atoms), Some(nodes)) =
        (numbers(args.get(0)), numbers(args.get(1)), waiting)
    else {
        throw(scope, "no parsed nodes are waiting", false);
        return;
    };
    let ids: Vec<_> = ids.into_iter().map(NodeId::from_raw).collect();
    let made = with_bridge(scope, |bridge| {
        // Dropped with an error, the ids are free again.
        let created =
            bridge
                .decoder
                .create_nodes(&ids)
                .map_err(|error| EngineError::InvalidBatch {
                    record: None,
                    reason: format!("{error:?}"),
                })?;
        bridge.engine.create_kept(&ids, &atoms)?;
        created.commit();
        Ok(())
    });
    if let Err(error) = made {
        return throw_engine(scope, error);
    }
    let mut list = NodeList::default();
    let built = list.nodes(scope, nodes, &mut ids.iter());
    count_without_object(scope, ids.len() as i64 - list.made);
    list.answer(scope, built, &mut result);
}

/// `parsedChildren(id)` lists the children of a node that script has no
/// objects for, and all below them if that is little.
pub(crate) fn children(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let mut list = NodeList::default();
    let parent = unsigned(args.get(0)).map(NodeId::from_raw);
    let built = parent.and_then(|parent| list.children(scope, parent));
    count_without_object(scope, -list.made);
    list.answer(scope, built, &mut result);
}

/// `parsedIds(id)` lists the ids of all nodes below a node, parents first.
pub(crate) fn ids(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let Some(root) = unsigned(args.get(0)).map(NodeId::from_raw) else {
        throw(scope, "invalid node", false);
        return;
    };
    let ids = with_bridge(scope, |bridge| {
        let (_, mirror) = bridge.engine.snapshot();
        let mut ids = Vec::new();
        below(mirror, root, |id| {
            ids.extend(id.raw().to_ne_bytes());
            true
        });
        ids
    });
    let count = ids.len() / 4;
    let store = v8::ArrayBuffer::new_backing_store_from_vec(ids).make_shared();
    let buffer = v8::ArrayBuffer::with_backing_store(scope, &store);
    if let Some(ids) = v8::Uint32Array::new(scope, buffer, 0, count) {
        result.set(ids.into());
    }
}

/// `parsedAncestors(id)` lists the ids of the nodes around a node, its parent
/// first, and none if it is gone.
pub(crate) fn ancestors(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let Some(id) = unsigned(args.get(0)).map(NodeId::from_raw) else {
        throw(scope, "invalid node", false);
        return;
    };
    let above: Vec<_> = with_bridge(scope, |bridge| {
        let (_, mirror) = bridge.engine.snapshot();
        std::iter::successors(mirror.event_parent(id), |&id| mirror.event_parent(id)).collect()
    });
    let above: Vec<_> = above
        .into_iter()
        .map(|id| v8::Integer::new_from_unsigned(scope, id.raw()).into())
        .collect();
    result.set(v8::Array::new_with_elements(scope, &above).into());
}

/// Goes through the nodes below a node in document order while `visit` says so.
fn below(mirror: &dyn MirrorRead, root: NodeId, mut visit: impl FnMut(NodeId) -> bool) {
    let first = |id| mirror.node(id).and_then(|node| node.links.first);
    let mut next = first(root);
    let mut open = Vec::new();
    while let Some(id) = next {
        if !visit(id) {
            return;
        }
        let Some(node) = mirror.node(id) else { return };
        open.push(node.links.next);
        next = node.links.first;
        while next.is_none() {
            match open.pop() {
                Some(sibling) => next = sibling,
                None => return,
            }
        }
    }
}

pub(crate) fn numbers(value: Local<'_, Value>) -> Option<Vec<u32>> {
    let array = Local::<v8::Uint32Array>::try_from(value).ok()?;
    let mut bytes = vec![0; array.byte_length()];
    array.copy_contents(&mut bytes);
    Some(
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| u32::from_ne_bytes(*word))
            .collect(),
    )
}

/// Lists what `parseMarkup` of vellium-dom reads: for each node its type and
/// text, or its name, attributes and children with a count before each. One
/// list is much faster to make than an object for each node. An HTML element
/// has type 1 and only a local name. Others have type 2 and a full name, and
/// so has an attribute after a null. A node that the engine has made starts
/// with a 0 and its id, and has -1 children when it has some that are not in
/// the list.
#[derive(Default)]
struct NodeList<'s> {
    values: Vec<Local<'s, Value>>,
    /// The names in it, by their address. The same ones come again and again.
    names: FxHashMap<*const u8, (SharedName, Local<'s, Value>)>,
    /// The names of nodes that the engine has made, by their atoms.
    atoms: FxHashMap<u32, Local<'s, Value>>,
    numbers: [Option<Local<'s, Value>>; 16],
    /// How many nodes in it the engine has made.
    made: i64,
}

/// A node that the engine has, read before V8 is called.
struct MadeNode {
    id: NodeId,
    text: Option<(u32, Vec<u16>)>,
    namespace: Option<u32>,
    name: u32,
    attrs: Vec<(u32, Vec<u16>)>,
    /// None when they are not listed.
    children: Option<Vec<MadeNode>>,
}

impl MadeNode {
    fn read(mirror: &dyn MirrorRead, id: NodeId, deep: bool) -> Option<Self> {
        let node = mirror.node(id)?;
        let kind = match node.kind {
            NodeKind::Text => Some(3),
            NodeKind::Comment => Some(8),
            _ => None,
        };
        let name = node.name;
        Some(Self {
            id,
            text: kind.map(|kind| (kind, node.text.unwrap_or_default().to_vec())),
            namespace: name.and_then(|name| name.namespace).map(|atom| atom.0),
            name: name.map_or(0, |name| name.local.0),
            attrs: node
                .attrs
                .iter()
                .map(|attr| (attr.name.0, attr.value.to_vec()))
                .collect(),
            children: match node.links.first {
                None => Some(Vec::new()),
                Some(first) if deep => Some(Self::siblings(mirror, first, true)?),
                Some(_) => None,
            },
        })
    }

    fn siblings(mirror: &dyn MirrorRead, first: NodeId, deep: bool) -> Option<Vec<Self>> {
        std::iter::successors(Some(first), |&id| mirror.node(id)?.links.next)
            .map(|id| Self::read(mirror, id, deep))
            .collect()
    }
}

impl<'s> NodeList<'s> {
    fn number(&mut self, scope: &mut PinScope<'s, '_>, number: usize) {
        let value = match self.numbers.get(number) {
            Some(Some(value)) => *value,
            known => {
                let is_small = known.is_some();
                let value = v8::Integer::new_from_unsigned(scope, number as u32).into();
                if is_small {
                    self.numbers[number] = Some(value);
                }
                value
            }
        };
        self.values.push(value);
    }

    fn name(&mut self, scope: &mut PinScope<'s, '_>, name: &SharedName) -> Option<()> {
        let value = match self.names.get(&name.as_ptr()) {
            Some((_, value)) => *value,
            None => {
                let value = internalized(scope, name)?;
                self.names.insert(name.as_ptr(), (name.clone(), value));
                value
            }
        };
        self.values.push(value);
        Some(())
    }

    fn text(&mut self, scope: &mut PinScope<'s, '_>, text: &[u16]) -> Option<()> {
        self.values.push(two_byte(scope, text)?.into());
        Some(())
    }

    /// `kept` has the ids of the nodes that the engine kept.
    fn nodes(
        &mut self,
        scope: &mut PinScope<'s, '_>,
        nodes: Vec<ParsedNode>,
        kept: &mut std::slice::Iter<'_, NodeId>,
    ) -> Option<()> {
        self.number(scope, nodes.len());
        for node in nodes {
            match node {
                ParsedNode::Element {
                    name,
                    attrs,
                    children,
                } => {
                    let is_html = name.namespace == HTML_NAMESPACE && name.prefix.is_none();
                    self.number(scope, if is_html { 1 } else { 2 });
                    self.qualified(scope, &name, is_html)?;
                    self.number(scope, attrs.len());
                    for (name, value) in attrs {
                        let plain = name.namespace.is_empty() && name.prefix.is_none();
                        if !plain {
                            self.values.push(v8::null(scope).into());
                        }
                        self.qualified(scope, &name, plain)?;
                        self.text(scope, &value)?;
                    }
                    self.nodes(scope, children, kept)?;
                }
                ParsedNode::Kept(size) => {
                    let &id = kept.next()?;
                    *kept = kept.as_slice().get(size - 1..)?.iter();
                    let node = with_bridge(scope, |bridge| {
                        MadeNode::read(bridge.engine.snapshot().1, id, false)
                    })?;
                    self.made(scope, node)?;
                }
                ParsedNode::Text(value) => {
                    self.number(scope, 3);
                    self.text(scope, &value)?;
                }
                ParsedNode::Comment(value) => {
                    self.number(scope, 8);
                    self.text(scope, &value)?;
                }
                ParsedNode::Doctype {
                    name,
                    public_id,
                    system_id,
                } => {
                    self.number(scope, 10);
                    for value in [name, public_id, system_id] {
                        self.text(scope, &value)?;
                    }
                }
            }
        }
        Some(())
    }

    /// An answer that asks for the ids and atoms of kept nodes.
    fn kept(&mut self, scope: &mut PinScope<'s, '_>, fragment: &KeptFragment) -> Option<()> {
        self.values.push(v8::Integer::new(scope, -1).into());
        self.number(scope, fragment.kept);
        self.number(scope, fragment.atoms.len());
        for (kind, name) in &fragment.atoms {
            self.number(scope, *kind as usize);
            self.name(scope, name)?;
        }
        self.number(scope, fragment.given.len());
        for value in &fragment.given {
            self.text(scope, value)?;
        }
        Some(())
    }

    /// The children of a node that the engine has made.
    fn children(&mut self, scope: &mut PinScope<'s, '_>, parent: NodeId) -> Option<()> {
        let nodes = with_bridge(scope, |bridge| {
            let mirror = bridge.engine.snapshot().1;
            let first = mirror.node(parent)?.links.first?;
            let mut count = 0;
            below(mirror, parent, |_| {
                count += 1;
                count <= LISTED_AT_ONCE
            });
            MadeNode::siblings(mirror, first, count <= LISTED_AT_ONCE)
        })?;
        self.number(scope, nodes.len());
        nodes
            .into_iter()
            .try_for_each(|node| self.made(scope, node))
    }

    fn made(&mut self, scope: &mut PinScope<'s, '_>, node: MadeNode) -> Option<()> {
        self.made += 1;
        self.number(scope, 0);
        self.number(scope, node.id.raw() as usize);
        if let Some((kind, text)) = node.text {
            self.number(scope, kind as usize);
            return self.text(scope, &text);
        }
        let namespace = node.namespace.map(|atom| self.atom(scope, atom));
        let is_html = match namespace {
            Some(name) => name? == self.html(scope)?,
            None => false,
        };
        self.number(scope, if is_html { 1 } else { 2 });
        if !is_html {
            let namespace = namespace
                .flatten()
                .unwrap_or_else(|| v8::null(scope).into());
            self.values.push(namespace);
        }
        let name = self.atom(scope, node.name)?;
        self.values.push(name);
        if !is_html {
            self.values.push(v8::null(scope).into());
        }
        self.number(scope, node.attrs.len());
        for (name, value) in node.attrs {
            let name = self.atom(scope, name)?;
            self.values.push(name);
            self.text(scope, &value)?;
        }
        let Some(children) = node.children else {
            self.values.push(v8::Integer::new(scope, -1).into());
            return Some(());
        };
        self.number(scope, children.len());
        children
            .into_iter()
            .try_for_each(|child| self.made(scope, child))
    }

    fn html(&mut self, scope: &mut PinScope<'s, '_>) -> Option<Local<'s, Value>> {
        // No atom has the id 0.
        if let Some(name) = self.atoms.get(&0) {
            return Some(*name);
        }
        let name = internalized(scope, HTML_NAMESPACE)?;
        self.atoms.insert(0, name);
        Some(name)
    }

    fn atom(&mut self, scope: &mut PinScope<'s, '_>, atom: u32) -> Option<Local<'s, Value>> {
        if let Some(name) = self.atoms.get(&atom) {
            return Some(*name);
        }
        let name = with_bridge(scope, |bridge| {
            let mirror = bridge.engine.snapshot().1;
            let name = mirror.atom(vellium_types::fragment::AtomId(atom))?;
            Some(String::from_utf16_lossy(name))
        })?;
        let name = internalized(scope, &name)?;
        self.atoms.insert(atom, name);
        Some(name)
    }

    fn answer(
        &self,
        scope: &mut PinScope<'s, '_>,
        built: Option<()>,
        result: &mut v8::ReturnValue,
    ) {
        match built {
            Some(()) => result.set(v8::Array::new_with_elements(scope, &self.values).into()),
            None => throw(scope, "could not build fragment result", false),
        }
    }

    fn qualified(
        &mut self,
        scope: &mut PinScope<'s, '_>,
        name: &ParsedName,
        only_local: bool,
    ) -> Option<()> {
        if only_local {
            return self.name(scope, &name.local);
        }
        if name.namespace.is_empty() {
            self.values.push(v8::null(scope).into());
        } else {
            self.name(scope, &name.namespace)?;
        }
        self.name(scope, &name.local)?;
        let prefix = match &name.prefix {
            Some(prefix) => internalized(scope, prefix)?,
            None => v8::null(scope).into(),
        };
        self.values.push(prefix);
        Some(())
    }
}
