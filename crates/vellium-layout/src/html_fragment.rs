// SPDX-License-Identifier: MIT

use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
};

use html5ever::{
    Attribute, LocalName, Namespace, ParseOpts, QualName,
    tendril::{StrTendril, TendrilSink},
    tree_builder::{ElemName, ElementFlags, NodeOrText, QuirksMode, TreeSink, create_element},
};
use rustc_hash::{FxHashMap, FxHashSet};
use vellium_mirror::Document;
use vellium_types::{
    NodeId,
    engine::{
        EngineError, FragmentContext, KeptFragment, MAX_PARSED_DEPTH, ParsedAtom, ParsedDocument,
        ParsedName, ParsedNode, PlainKind, PlainNames, PlainNode, SharedName,
    },
    fragment::MirrorRead,
    journal::AtomKind,
};

pub(crate) fn parse(
    document: &Document,
    context: FragmentContext<'_>,
    html: &[u16],
    measure_timings: bool,
) -> Result<Vec<ParsedNode>, EngineError> {
    let (mut nodes, root, utf16) = run(document, context, html, measure_timings)?;
    Ok(Export::new(&mut nodes, &utf16).children(root))
}

/// The plain trees of a fragment, as the parser made them.
pub(crate) struct Kept {
    nodes: Vec<Node>,
    /// Their nodes in document order.
    order: Vec<usize>,
    utf16: Utf16,
    names: Names,
    atoms: Vec<(AtomKind, SharedName)>,
}

pub(crate) fn parse_and_keep(
    document: &Document,
    context: FragmentContext<'_>,
    html: &[u16],
    plain: &PlainNames,
    measure_timings: bool,
) -> Result<(KeptFragment, Option<Kept>), EngineError> {
    let (mut nodes, root, utf16) = run(document, context, html, measure_timings)?;
    let mut measure = Measure {
        nodes: &nodes,
        plain,
        elements: FxHashMap::default(),
        attributes: FxHashMap::default(),
        sizes: vec![0; nodes.len()],
    };
    let (kept, _) = measure.children(root);
    let sizes = measure.sizes;
    let mut export = Export::new(&mut nodes, &utf16);
    if kept < plain.fewest {
        let fragment = KeptFragment {
            nodes: export.children(root),
            kept: 0,
            atoms: Vec::new(),
            given: Vec::new(),
        };
        return Ok((fragment, None));
    }
    export.sizes = Some(sizes);
    let others = export.children(root);
    let (mut names, roots) = (export.names, export.kept);
    let mut order = Vec::with_capacity(kept);
    for root in roots {
        order.extend(tree(&nodes, root));
    }
    let (atoms, given) = atoms(&nodes, &order, &utf16, &mut names);
    let fragment = KeptFragment {
        nodes: others,
        kept,
        atoms: atoms.clone(),
        given,
    };
    let kept = Kept {
        nodes,
        order,
        utf16,
        names,
        atoms,
    };
    Ok((fragment, Some(kept)))
}

/// Finds the trees of plain nodes.
struct Measure<'a> {
    nodes: &'a [Node],
    plain: &'a PlainNames,
    elements: FxHashMap<&'a LocalName, bool>,
    attributes: FxHashMap<&'a LocalName, bool>,
    /// How many nodes the tree of a node has, if all of them are plain.
    sizes: Vec<usize>,
}

impl<'a> Measure<'a> {
    /// How many plain nodes are below a node, and whether all are.
    fn children(&mut self, id: usize) -> (usize, bool) {
        let nodes = self.nodes;
        let (mut plain, mut all) = (0, true);
        for child in children(nodes, id) {
            let (below, plain_below) = match &nodes[child].data {
                Data::Text(_) | Data::Comment(_) => (0, true),
                Data::Element { name, attrs, .. } => {
                    let (below, plain) = self.children(child);
                    (below, plain && self.is_plain(name, attrs))
                }
                _ => (0, false),
            };
            plain += below;
            if plain_below {
                self.sizes[child] = below + 1;
                plain += 1;
            }
            all &= plain_below;
        }
        (plain, all)
    }

    fn is_plain(&mut self, name: &'a QualName, attrs: &'a [Attribute]) -> bool {
        let plain = self.plain;
        name.prefix.is_none()
            && (name.ns != html5ever::ns!(html)
                || *(self.elements.entry(&name.local))
                    .or_insert_with(|| plain.elements.contains(&*name.local)))
            && attrs.iter().all(|Attribute { name, .. }| {
                name.ns.is_empty()
                    && name.prefix.is_none()
                    && *(self.attributes.entry(&name.local))
                        .or_insert_with(|| !plain.special_attributes.contains(&*name.local))
            })
    }
}

/// The names of some nodes, each once, and what their `id` and `name` attributes say.
fn atoms(
    nodes: &[Node],
    order: &[usize],
    utf16: &Utf16,
    names: &mut Names,
) -> (Vec<(AtomKind, SharedName)>, Vec<Vec<u16>>) {
    let (mut atoms, mut given) = (Vec::new(), Vec::new());
    let mut namespaces = FxHashSet::default();
    let (mut tags, mut attributes) = (FxHashSet::default(), FxHashSet::default());
    for &id in order {
        let Data::Element { name, attrs, .. } = &nodes[id].data else {
            continue;
        };
        if tags.insert(&name.local) {
            atoms.push((AtomKind::Tag, names.local(&name.local)));
        }
        if !name.ns.is_empty() && namespaces.insert(&name.ns) {
            atoms.push((AtomKind::Namespace, names.namespace(&name.ns)));
        }
        for attr in attrs {
            let name = &attr.name.local;
            if attributes.insert(name) {
                atoms.push((AtomKind::Attribute, names.local(name)));
            }
            if matches!(&**name, "id" | "name") {
                given.push(utf16.decode(&attr.value));
            }
        }
    }
    (atoms, given)
}

/// The nodes of a tree in document order.
fn tree(nodes: &[Node], root: usize) -> impl Iterator<Item = usize> {
    std::iter::successors(Some(root), move |&last| {
        if let Some(first) = nodes[last].first {
            return Some(first as usize);
        }
        let mut id = last;
        while id != root {
            if let Some(next) = nodes[id].next {
                return Some(next as usize);
            }
            id = nodes[id].parent? as usize;
        }
        None
    })
}

impl Kept {
    /// The nodes for the engine to make, and the names in them with their ids.
    pub fn nodes(self, atoms: &[u32]) -> (impl Iterator<Item = PlainNode>, Vec<ParsedAtom>) {
        let Self {
            mut nodes,
            order,
            utf16,
            mut names,
            atoms: known,
        } = self;
        let atoms = known
            .into_iter()
            .zip(atoms)
            .map(|((kind, name), &id)| ParsedAtom { kind, name, id })
            .collect();
        let nodes = order.into_iter().map(move |id| PlainNode {
            children: children(&nodes, id).count(),
            kind: match std::mem::replace(&mut nodes[id].data, Data::Root) {
                Data::Text(text) => PlainKind::Text(utf16.decode(&text)),
                Data::Comment(text) => PlainKind::Comment(utf16.decode(&text)),
                Data::Element { name, attrs, .. } => PlainKind::Element {
                    name: names.parsed(name),
                    attrs: attrs
                        .into_iter()
                        .map(|attr| (names.parsed(attr.name), utf16.decode(&attr.value)))
                        .collect(),
                },
                _ => unreachable!("only plain nodes are kept"),
            },
        });
        (nodes, atoms)
    }
}

/// Runs the parser. Returns its nodes and which of them has those of the fragment.
fn run(
    document: &Document,
    context: FragmentContext<'_>,
    html: &[u16],
    measure_timings: bool,
) -> Result<(Vec<Node>, usize, Utf16), EngineError> {
    let start = measure_timings.then(std::time::Instant::now);
    let valid_input = String::from_utf16(html).ok();
    let sink = Sink::new(html);
    let (mut utf16, name, attrs, in_form) = match context {
        FragmentContext::Html { name, in_form } => {
            let utf16 = if valid_input.is_some() {
                Utf16::default()
            } else {
                Utf16::new(html, std::iter::empty())
            };
            let name = QualName::new(None, html5ever::ns!(html), name.into());
            (utf16, name, Vec::new(), in_form)
        }
        FragmentContext::Node(id) => mirrored(document, id, html, valid_input.is_some())?,
    };
    let input = valid_input.unwrap_or_else(|| utf16.encode(html));
    let context_element = create_element(&sink, name, attrs);
    let form = in_form.then(|| {
        create_element(
            &sink,
            QualName::new(None, html5ever::ns!(html), html5ever::local_name!("form")),
            vec![],
        )
    });
    let mut opts = ParseOpts::default();
    opts.tree_builder.quirks_mode = match document.quirks() {
        style::context::QuirksMode::NoQuirks => QuirksMode::NoQuirks,
        style::context::QuirksMode::LimitedQuirks => QuirksMode::LimitedQuirks,
        style::context::QuirksMode::Quirks => QuirksMode::Quirks,
    };
    let prepared = measure_timings.then(std::time::Instant::now);
    let (nodes, _) =
        html5ever::driver::parse_fragment_for_element(sink, opts, context_element, true, form)
            .one(input);
    let parsed = measure_timings.then(std::time::Instant::now);
    let root = nodes[0].first.expect("the root of a fragment") as usize;
    if let (Some(start), Some(prepared), Some(parsed)) = (start, prepared, parsed) {
        eprintln!(
            "vellium-html-fragment setup_us={} html5ever_us={} units={} nodes={}",
            (prepared - start).as_micros(),
            (parsed - prepared).as_micros(),
            html.len(),
            nodes.len(),
        );
    }
    Ok((nodes, root, utf16))
}

/// The name and attributes of an element that the engine knows, and whether
/// it is a form or in one.
fn mirrored(
    document: &Document,
    context: NodeId,
    html: &[u16],
    valid_input: bool,
) -> Result<(Utf16, QualName, Vec<Attribute>, bool), EngineError> {
    let context_node = document
        .node(context)
        .ok_or(EngineError::MissingNode(context))?;
    let name = context_node
        .name
        .ok_or(EngineError::Unsupported("non-element HTML parsing context"))?;
    let valid_attrs = context_node
        .attrs
        .iter()
        .all(|attr| char::decode_utf16(attr.value.iter().copied()).all(|ch| ch.is_ok()));
    let mut utf16 = if valid_input && valid_attrs {
        Utf16::default()
    } else {
        Utf16::new(html, context_node.attrs.iter().map(|attr| attr.value))
    };
    let attrs = context_node
        .attrs
        .into_iter()
        .filter_map(|attr| {
            let raw = String::from_utf16_lossy(document.atom(attr.name)?);
            let (ns, qualified) = raw.split_once('\0').unwrap_or(("", &raw));
            let (prefix, local) = if ns.is_empty() {
                (None, qualified)
            } else {
                qualified
                    .split_once(':')
                    .map_or((None, qualified), |(p, l)| (Some(p.into()), l))
            };
            Some(Attribute {
                name: QualName::new(prefix, ns.into(), local.into()),
                value: utf16.encode(attr.value).into(),
            })
        })
        .collect();
    let atom = |id| String::from_utf16_lossy(document.atom(id).unwrap_or_default());
    let name = QualName::new(
        name.prefix.map(|id| atom(id).into()),
        name.namespace.map(atom).unwrap_or_default().into(),
        atom(name.local).into(),
    );
    let in_form = std::iter::successors(Some(context), |&id| document.parent(id))
        .any(|id| document.html_element(id) == Some("form"));
    Ok((utf16, name, attrs, in_form))
}

pub(crate) fn parse_document(
    html: &[u16],
    measure_timings: bool,
) -> Result<ParsedDocument, EngineError> {
    let start = measure_timings.then(std::time::Instant::now);
    let valid_input = String::from_utf16(html).ok();
    let mut utf16 = if valid_input.is_some() {
        Utf16::default()
    } else {
        Utf16::new(html, std::iter::empty())
    };
    let input = valid_input.unwrap_or_else(|| utf16.encode(html));
    let mut opts = ParseOpts::default();
    opts.tree_builder.scripting_enabled = false;
    let prepared = measure_timings.then(std::time::Instant::now);
    let (mut nodes, quirks) = html5ever::parse_document(Sink::new(html), opts).one(input);
    let parsed = measure_timings.then(std::time::Instant::now);
    let node_count = nodes.len();
    let result = Export::new(&mut nodes, &utf16).children(0);
    if let (Some(start), Some(prepared), Some(parsed)) = (start, prepared, parsed) {
        eprintln!(
            "vellium-html-document setup_us={} html5ever_us={} export_us={} units={} nodes={}",
            (prepared - start).as_micros(),
            (parsed - prepared).as_micros(),
            parsed.elapsed().as_micros(),
            html.len(),
            node_count,
        );
    }
    let quirks_mode = match quirks {
        QuirksMode::NoQuirks => vellium_types::pack::QuirksMode::Standards,
        QuirksMode::LimitedQuirks => vellium_types::pack::QuirksMode::LimitedQuirks,
        QuirksMode::Quirks => vellium_types::pack::QuirksMode::Quirks,
    };
    Ok(ParsedDocument {
        quirks_mode,
        nodes: result,
    })
}

/// Turns the parser's nodes into those for script.
struct Export<'a> {
    nodes: &'a mut [Node],
    utf16: &'a Utf16,
    names: Names,
    /// With it, only a mark stays for each plain tree, whose root is in `kept`.
    sizes: Option<Vec<usize>>,
    kept: Vec<usize>,
}

impl<'a> Export<'a> {
    fn new(nodes: &'a mut [Node], utf16: &'a Utf16) -> Self {
        Self {
            nodes,
            utf16,
            names: Names::default(),
            sizes: None,
            kept: Vec::new(),
        }
    }

    fn children(&mut self, id: usize) -> Vec<ParsedNode> {
        let utf16 = self.utf16;
        let mut parsed = Vec::with_capacity(children(self.nodes, id).count());
        let mut next = self.nodes[id].first;
        while let Some(child) = next {
            let child = child as usize;
            next = self.nodes[child].next;
            if let Some(size) = self.sizes.as_ref().map(|sizes| sizes[child])
                && size != 0
            {
                self.kept.push(child);
                parsed.push(ParsedNode::Kept(size));
                continue;
            }
            parsed.push(
                match std::mem::replace(&mut self.nodes[child].data, Data::Root) {
                    Data::Text(text) => ParsedNode::Text(utf16.decode(&text)),
                    Data::Comment(text) => ParsedNode::Comment(utf16.decode(&text)),
                    Data::Doctype {
                        name,
                        public_id,
                        system_id,
                    } => ParsedNode::Doctype {
                        name: utf16.decode(&name),
                        public_id: utf16.decode(&public_id),
                        system_id: utf16.decode(&system_id),
                    },
                    Data::Element {
                        name,
                        attrs,
                        template,
                        ..
                    } => ParsedNode::Element {
                        name: self.names.parsed(name),
                        attrs: attrs
                            .into_iter()
                            .map(|a| (self.names.parsed(a.name), utf16.decode(&a.value)))
                            .collect(),
                        children: self.children(template.unwrap_or(child)),
                    },
                    Data::Root | Data::Contents { .. } => continue,
                },
            );
        }
        parsed
    }
}

/// The names in a document so far.
#[derive(Default)]
struct Names {
    namespaces: FxHashMap<Namespace, SharedName>,
    locals: FxHashMap<LocalName, SharedName>,
}

impl Names {
    fn namespace(&mut self, name: &Namespace) -> SharedName {
        let known = self.namespaces.entry(name.clone());
        known.or_insert_with(|| SharedName::from(&**name)).clone()
    }

    fn local(&mut self, name: &LocalName) -> SharedName {
        let known = self.locals.entry(name.clone());
        known.or_insert_with(|| SharedName::from(&**name)).clone()
    }

    fn parsed(&mut self, name: QualName) -> ParsedName {
        ParsedName {
            namespace: self.namespace(&name.ns),
            local: self.local(&name.local),
            // html5ever adjusts a foreign element's `xmlns` attribute to an empty
            // prefix; the DOM gives it none, so it serializes as `xmlns`.
            prefix: name.prefix.filter(|p| !p.is_empty()).map(|p| p.to_string()),
        }
    }
}

/// html5ever consumes scalar UTF-8. Reserve private-use scalars absent from
/// the input (including numeric character references) for lone UTF-16 units.
#[derive(Default)]
struct Utf16 {
    reserved: HashSet<char>,
    encoded: HashMap<u16, char>,
    decoded: HashMap<char, u16>,
    next: u32,
}

impl Utf16 {
    fn new<'a>(html: &'a [u16], attrs: impl Iterator<Item = &'a [u16]>) -> Self {
        let mut codec = Self {
            next: 0xf0000,
            ..Self::default()
        };
        for units in std::iter::once(html).chain(attrs) {
            codec.reserve(&String::from_utf16_lossy(units));
        }
        codec
    }

    fn reserve(&mut self, input: &str) {
        let private = |c: &char| ('\u{f0000}'..='\u{10fffd}').contains(c);
        self.reserved.extend(input.chars().filter(private));
        for reference in input.split("&#").skip(1) {
            let (digits, radix) = reference
                .strip_prefix(['x', 'X'])
                .map_or((reference, 10), |s| (s, 16));
            let end = digits
                .bytes()
                .take_while(|b| {
                    if radix == 16 {
                        b.is_ascii_hexdigit()
                    } else {
                        b.is_ascii_digit()
                    }
                })
                .count();
            if let Some(c) = u32::from_str_radix(&digits[..end], radix)
                .ok()
                .and_then(char::from_u32)
                .filter(private)
            {
                self.reserved.insert(c);
            }
        }
    }

    fn encode(&mut self, units: &[u16]) -> String {
        if self.next == 0 {
            return String::from_utf16(units).expect("validated UTF-16");
        }
        char::decode_utf16(units.iter().copied())
            .map(|c| match c {
                Ok(c) => c,
                Err(e) => {
                    let unit = e.unpaired_surrogate();
                    if let Some(&c) = self.encoded.get(&unit) {
                        return c;
                    }
                    let available = (self.next..=0x10fffd)
                        .filter(|n| n & 0xffff < 0xfffe)
                        .filter_map(char::from_u32)
                        .find(|c| !self.reserved.contains(c));
                    let Some(c) = available else {
                        return char::REPLACEMENT_CHARACTER;
                    };
                    self.next = c as u32 + 1;
                    self.encoded.insert(unit, c);
                    self.decoded.insert(c, unit);
                    c
                }
            })
            .collect()
    }

    fn decode(&self, text: &str) -> Vec<u16> {
        if self.decoded.is_empty() {
            // Most text is ASCII, for which the length is known.
            return match text.is_ascii() {
                true => text.bytes().map(u16::from).collect(),
                false => text.encode_utf16().collect(),
            };
        }
        let mut units = Vec::with_capacity(text.len());
        for c in text.chars() {
            match self.decoded.get(&c) {
                Some(&unit) => units.push(unit),
                None => units.extend_from_slice(c.encode_utf16(&mut [0; 2])),
            }
        }
        units
    }
}

/// Links to other nodes by their index, as a list of children for each
/// element would be most of what the parser allocates.
struct Node {
    parent: Option<u32>,
    first: Option<u32>,
    last: Option<u32>,
    prev: Option<u32>,
    next: Option<u32>,
    /// How many elements were open around it when it was inserted.
    depth: usize,
    data: Data,
}

impl Node {
    fn new(data: Data) -> Self {
        Self {
            parent: None,
            first: None,
            last: None,
            prev: None,
            next: None,
            depth: 0,
            data,
        }
    }
}

enum Data {
    Root,
    /// What a template holds.
    Contents {
        template: usize,
    },
    Text(StrTendril),
    Comment(StrTendril),
    Doctype {
        name: StrTendril,
        public_id: StrTendril,
        system_id: StrTendril,
    },
    Element {
        name: QualName,
        attrs: Vec<Attribute>,
        template: Option<usize>,
        integration_point: bool,
    },
}

fn children(nodes: &[Node], id: usize) -> impl Iterator<Item = usize> {
    std::iter::successors(nodes[id].first, |&child| nodes[child as usize].next)
        .map(|child| child as usize)
}

/// The element whose children go into `parent`: the template for its contents.
fn owner(nodes: &[Node], parent: usize) -> usize {
    match nodes[parent].data {
        Data::Contents { template } => template,
        _ => parent,
    }
}

struct Sink {
    nodes: RefCell<Vec<Node>>,
    quirks: Cell<QuirksMode>,
}

#[derive(Debug)]
struct ElementName(QualName);

impl ElemName for ElementName {
    fn ns(&self) -> &Namespace {
        &self.0.ns
    }
    fn local_name(&self) -> &LocalName {
        &self.0.local
    }
}

impl Sink {
    fn new(html: &[u16]) -> Self {
        // There is a text or an element for most tags. A list that grows is copied again and again.
        let tags = html.iter().filter(|&&unit| unit == u16::from(b'<')).count();
        let mut nodes = Vec::with_capacity(tags + tags / 4 + 4);
        nodes.push(Node::new(Data::Root));
        Self {
            nodes: RefCell::new(nodes),
            quirks: Cell::new(QuirksMode::NoQuirks),
        }
    }

    fn add(&self, data: Data) -> usize {
        let mut nodes = self.nodes.borrow_mut();
        let id = nodes.len();
        nodes.push(Node::new(data));
        id
    }

    /// Where a new node goes. Past the depth limit it becomes a sibling of its
    /// parent, as in Chromium. A node that the parser moves keeps its place.
    fn parent_within_limit(&self, parent: usize, child: usize) -> usize {
        let nodes = self.nodes.borrow();
        let owner = owner(&nodes, parent);
        if nodes[owner].depth <= MAX_PARSED_DEPTH
            || nodes[child].parent.is_some()
            || nodes[child].first.is_some()
        {
            return parent;
        }
        nodes[owner].parent.map_or(parent, |parent| parent as usize)
    }

    fn detach(nodes: &mut [Node], id: usize) {
        let Some(parent) = nodes[id].parent.take() else {
            return;
        };
        let (prev, next) = (nodes[id].prev.take(), nodes[id].next.take());
        match prev {
            Some(prev) => nodes[prev as usize].next = next,
            None => nodes[parent as usize].first = next,
        }
        match next {
            Some(next) => nodes[next as usize].prev = prev,
            None => nodes[parent as usize].last = prev,
        }
    }

    fn insert(&self, parent: usize, before: Option<usize>, child: NodeOrText<usize>) {
        let nodes = &mut *self.nodes.borrow_mut();
        let before =
            |nodes: &[Node]| before.filter(|&sibling| nodes[sibling].parent == Some(parent as u32));
        let child = match child {
            NodeOrText::AppendNode(id) => {
                Self::detach(nodes, id);
                id
            }
            NodeOrText::AppendText(text) => {
                let previous = match before(nodes) {
                    Some(sibling) => nodes[sibling].prev,
                    None => nodes[parent].last,
                };
                if let Some(previous) = previous
                    && let Data::Text(existing) = &mut nodes[previous as usize].data
                {
                    existing.push_tendril(&text);
                    return;
                }
                nodes.push(Node::new(Data::Text(text)));
                nodes.len() - 1
            }
        };
        let next = before(nodes);
        let prev = match next {
            Some(next) => nodes[next].prev.replace(child as u32),
            None => nodes[parent].last.replace(child as u32),
        };
        match prev {
            Some(prev) => nodes[prev as usize].next = Some(child as u32),
            None => nodes[parent].first = Some(child as u32),
        }
        let depth = nodes[owner(nodes, parent)].depth + 1;
        let node = &mut nodes[child];
        node.parent = Some(parent as u32);
        node.prev = prev;
        node.next = next.map(|next| next as u32);
        node.depth = depth;
    }
}

impl TreeSink for Sink {
    type Handle = usize;
    type Output = (Vec<Node>, QuirksMode);
    type ElemName<'a> = ElementName;

    fn finish(self) -> Self::Output {
        (self.nodes.into_inner(), self.quirks.get())
    }
    fn parse_error(&self, _: Cow<'static, str>) {}
    fn get_document(&self) -> usize {
        0
    }
    fn elem_name<'a>(&'a self, target: &'a usize) -> ElementName {
        let nodes = self.nodes.borrow();
        let Data::Element { name, .. } = &nodes[*target].data else {
            unreachable!()
        };
        ElementName(name.clone())
    }
    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> usize {
        let element = self.add(Data::Element {
            name,
            attrs,
            template: None,
            integration_point: flags.mathml_annotation_xml_integration_point,
        });
        if flags.template {
            let contents = self.add(Data::Contents { template: element });
            if let Data::Element { template, .. } = &mut self.nodes.borrow_mut()[element].data {
                *template = Some(contents);
            }
        }
        element
    }
    fn create_comment(&self, text: StrTendril) -> usize {
        self.add(Data::Comment(text))
    }
    fn create_pi(&self, target: StrTendril, data: StrTendril) -> usize {
        self.create_comment(format!("?{target} {data}?").into())
    }
    fn append(&self, parent: &usize, child: NodeOrText<usize>) {
        let parent = match child {
            NodeOrText::AppendNode(id) => self.parent_within_limit(*parent, id),
            NodeOrText::AppendText(_) => *parent,
        };
        self.insert(parent, None, child);
    }
    fn append_based_on_parent_node(&self, element: &usize, prev: &usize, child: NodeOrText<usize>) {
        let parent = self.nodes.borrow()[*element].parent;
        match parent {
            Some(parent) => self.insert(parent as usize, Some(*element), child),
            None => self.append(prev, child),
        }
    }
    fn append_doctype_to_document(
        &self,
        name: StrTendril,
        public_id: StrTendril,
        system_id: StrTendril,
    ) {
        let doctype = self.add(Data::Doctype {
            name,
            public_id,
            system_id,
        });
        self.insert(0, None, NodeOrText::AppendNode(doctype));
    }
    fn get_template_contents(&self, target: &usize) -> usize {
        let Data::Element {
            template: Some(contents),
            ..
        } = self.nodes.borrow()[*target].data
        else {
            unreachable!()
        };
        contents
    }
    fn same_node(&self, x: &usize, y: &usize) -> bool {
        x == y
    }
    fn set_quirks_mode(&self, mode: QuirksMode) {
        self.quirks.set(mode);
    }
    fn append_before_sibling(&self, sibling: &usize, child: NodeOrText<usize>) {
        let parent = self.nodes.borrow()[*sibling].parent;
        if let Some(parent) = parent {
            self.insert(parent as usize, Some(*sibling), child);
        }
    }
    fn add_attrs_if_missing(&self, target: &usize, attrs: Vec<Attribute>) {
        let mut nodes = self.nodes.borrow_mut();
        let Data::Element {
            attrs: existing, ..
        } = &mut nodes[*target].data
        else {
            unreachable!()
        };
        for attr in attrs {
            if !existing.iter().any(|a| a.name == attr.name) {
                existing.push(attr);
            }
        }
    }
    fn remove_from_parent(&self, target: &usize) {
        Self::detach(&mut self.nodes.borrow_mut(), *target);
    }
    fn reparent_children(&self, node: &usize, new_parent: &usize) {
        let moved: Vec<_> = children(&self.nodes.borrow(), *node).collect();
        for child in moved {
            self.append(new_parent, NodeOrText::AppendNode(child));
        }
    }
    fn is_mathml_annotation_xml_integration_point(&self, target: &usize) -> bool {
        matches!(
            self.nodes.borrow()[*target].data,
            Data::Element {
                integration_point: true,
                ..
            }
        )
    }
    fn allow_declarative_shadow_roots(&self, _: &usize) -> bool {
        false
    }
}
