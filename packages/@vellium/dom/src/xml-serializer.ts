// SPDX-License-Identifier: MIT

// The DOM Parsing standard's XML serialization, for XMLSerializer and for the
// innerHTML and outerHTML of XML documents. Nodes are read by their nodeType,
// so this module does not depend on the DOM classes.

type XmlAttribute = { readonly namespaceURI: string | null; readonly prefix: string | null; readonly localName: string; readonly value: string };
type XmlNode = {
  readonly nodeType: number;
  readonly childNodes: Iterable<XmlNode>;
  readonly nodeName: string;
  readonly data?: string;
  readonly publicId?: string;
  readonly systemId?: string;
  readonly namespaceURI?: string | null;
  readonly prefix?: string | null;
  readonly localName?: string;
  readonly attributes?: Iterable<XmlAttribute>;
  readonly content?: XmlNode;
};

const HTML = "http://www.w3.org/1999/xhtml";
const XML = "http://www.w3.org/XML/1998/namespace";
const XMLNS = "http://www.w3.org/2000/xmlns/";
const voidElements = new Set("area base basefont bgsound br col embed frame hr img input keygen link meta param source track wbr".split(" "));

/** The prefixes in scope for each namespace, the nearest last. */
type Prefixes = Map<string | null, string[]>;
type Scope = { namespace: string | null; prefixes: Prefixes; counter: { next: number } };

function escape(text: string, attribute: boolean): string {
  text = text.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;");
  return attribute
    ? text.replaceAll('"', "&quot;").replaceAll("\t", "&#9;").replaceAll("\n", "&#10;").replaceAll("\r", "&#13;") : text;
}

function add(prefixes: Prefixes, namespace: string | null, prefix: string): void {
  const known = prefixes.get(namespace);
  if (known === undefined) prefixes.set(namespace, [prefix]);
  else known.push(prefix);
}

function preferred(prefixes: Prefixes, namespace: string | null, prefix: string | null): string | null {
  const known = prefixes.get(namespace);
  if (known === undefined) return null;
  return prefix !== null && known.includes(prefix) ? prefix : known.at(-1)!;
}

function generate(scope: Scope, namespace: string | null): string {
  const prefix = `ns${scope.counter.next++}`;
  add(scope.prefixes, namespace, prefix);
  return prefix;
}

function doctype({ nodeName, publicId, systemId }: XmlNode): string {
  const ids = publicId ? ` PUBLIC "${publicId}"` : systemId ? " SYSTEM" : "";
  return `<!DOCTYPE ${nodeName}${ids}${systemId ? ` "${systemId}"` : ""}>`;
}

function element(node: XmlNode, outer: Scope): string {
  const prefixes: Prefixes = new Map([...outer.prefixes].map(([namespace, known]) => [namespace, [...known]]));
  const local = new Map<string, string>();
  const attributes = [...node.attributes!];
  let localDefault: string | null = null;
  for (const { namespaceURI, prefix, localName, value } of attributes) {
    if (namespaceURI !== XMLNS) continue;
    if (prefix === null) {
      localDefault = value;
    } else if (value !== XML) {
      if (!prefixes.get(value || null)?.includes(localName)) add(prefixes, value || null, localName);
      local.set(localName, value);
    }
  }

  const namespace = node.namespaceURI ?? null, localName = node.localName!;
  const scope: Scope = { namespace: outer.namespace, prefixes, counter: outer.counter };
  let name = localName, declaration = "", ignoreDefault = false;
  if (outer.namespace === namespace) {
    ignoreDefault = localDefault !== null;
    if (namespace === XML) name = "xml:" + localName;
  } else {
    let prefix = node.prefix ?? null;
    let candidate = prefix === "xmlns" ? "xmlns" : preferred(prefixes, namespace, prefix);
    if (namespace === XML) candidate = "xml";
    if (candidate !== null) {
      name = `${candidate}:${localName}`;
      if (localDefault !== null && localDefault !== XML) scope.namespace = localDefault || null;
    } else if (prefix !== null) {
      if (local.has(prefix)) prefix = generate(scope, namespace);
      else add(prefixes, namespace, prefix);
      name = `${prefix}:${localName}`;
      declaration = ` xmlns:${prefix}="${escape(namespace ?? "", true)}"`;
      if (localDefault !== null) scope.namespace = localDefault || null;
    } else {
      ignoreDefault = true;
      scope.namespace = namespace;
      if ((localDefault ?? "") !== (namespace ?? "") || localDefault === null) declaration = ` xmlns="${escape(namespace ?? "", true)}"`;
      else ignoreDefault = false;
    }
  }

  let markup = "<" + name + declaration;
  for (const attribute of attributes) {
    const { namespaceURI, value } = attribute;
    let prefix: string | null = null;
    if (namespaceURI === XMLNS) {
      if (value === XML || attribute.prefix === null && ignoreDefault) continue;
      if (attribute.prefix !== null) prefix = "xmlns";
    } else if (namespaceURI === XML) {
      prefix = "xml";
    } else if (namespaceURI !== null) {
      prefix = preferred(prefixes, namespaceURI, attribute.prefix);
      if (prefix === null) {
        prefix = attribute.prefix !== null && !local.has(attribute.prefix) ? attribute.prefix : generate(scope, namespaceURI);
        if (prefix === attribute.prefix) add(prefixes, namespaceURI, prefix);
        local.set(prefix, namespaceURI);
        markup += ` xmlns:${prefix}="${escape(namespaceURI, true)}"`;
      }
    }
    markup += ` ${prefix === null ? "" : prefix + ":"}${attribute.localName}="${escape(value, true)}"`;
  }

  const content = node.content !== undefined && namespace === HTML && localName === "template" ? node.content : node;
  const children = serializeChildren(content, scope);
  if (children !== "") return `${markup}>${children}</${name}>`;
  if (namespace !== HTML) return markup + "/>";
  return voidElements.has(localName) ? markup + " />" : `${markup}></${name}>`;
}

function serializeChildren(node: XmlNode, scope: Scope): string {
  let text = "";
  for (const child of node.childNodes) text += serialize(child, scope);
  return text;
}

function serialize(node: XmlNode, scope: Scope): string {
  switch (node.nodeType) {
    case 1: return element(node, scope);
    case 3: return escape(node.data!, false);
    case 4: return `<![CDATA[${node.data!}]]>`;
    case 7: return `<?${node.nodeName} ${node.data!}?>`;
    case 8: return `<!--${node.data!}-->`;
    case 9: case 11: return serializeChildren(node, scope);
    case 10: return doctype(node);
    default: return "";
  }
}

function scope(): Scope {
  return { namespace: null, prefixes: new Map([[XML, ["xml"]]]), counter: { next: 1 } };
}

export function serializeXML(node: object): string { return serialize(node as XmlNode, scope()); }
export function serializeXMLChildren(node: object): string { return serializeChildren(node as XmlNode, scope()); }
