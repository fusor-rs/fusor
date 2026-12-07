// Unified protocol scanner and inert-document certificate cache for all DOM
// templates (flat bundled, managed regions, mount ranges, and fragments).
// Never caches a live DOM node, skips validation, or installs behavior.
const START = 'fusor:';
const END = '/fusor:';
const MOUNT_START = 'fusor:mount:';
const MOUNT_END = '/fusor:mount:';
const CANONICAL = /^(0|[1-9][0-9]*)$/;
const XHTML = 'http://www.w3.org/1999/xhtml';

export function flatPlan(elementIds, tags, managed, textIds, textElements, mountIds) {
  elementIds = elementIds.map(String);
  textIds = textIds.map(String);
  mountIds = mountIds.map(String);
  const hostCount = textElements.length / 3;
  for (let i = 0; i < hostCount; i++) {
    const base = i * 3;
    textElements[base] = String(textElements[base]);
    if (textElements[base + 1] !== null) textElements[base + 1] = String(textElements[base + 1]);
  }
  const textOffset = elementIds.length;
  const hostOffset = textOffset + textIds.length * 3;
  const mountOffset = hostOffset + hostCount * 2;
  return {
    elements: new Map(elementIds.map((id, i) => [id, i])),
    tags,
    managed,
    texts: new Map(textIds.map((id, i) => [id, i])),
    mounts: new Map(mountIds.map((id, i) => [id, i])),
    elementIds,
    textIds,
    textElements,
    mountIds,
    hostCount,
    textOffset,
    hostOffset,
    mountOffset,
    textHosts: new Map(Array.from({ length: hostCount }, (_, i) => [textElements[i * 3], i * 3])),
  };
}

function mismatch(message) {
  throw `fusor: template mismatch: ${message}`;
}

function checkCanonical(value) {
  if (!CANONICAL.test(value)) mismatch('expected a canonical unsigned template identifier');
}

function checkHtmlTag(node, tag, detail) {
  if (node.localName !== tag || node.namespaceURI !== XHTML) mismatch(detail);
}

function parseMountEnd(value) {
  if (value.startsWith(MOUNT_START)) {
    checkCanonical(value.slice(MOUNT_START.length));
    return null;
  }
  if (value.startsWith(MOUNT_END)) {
    const id = value.slice(MOUNT_END.length);
    checkCanonical(id);
    return id;
  }
  return null;
}

function resolveNodes(plan, root, fragStart, fragEnd, hydrating) {
  // One descriptor-sized output array also holds validation state. It is local
  // to this call; no application nodes enter the cached immutable plan.
  const elements = new Array(plan.mountOffset + plan.mountIds.length * 2);
  const stopRoot = fragStart ? (fragStart.parentNode || root) : root;
  let node = fragStart ? fragStart.nextSibling : root;
  let skipMount = null;
  while (node && node !== fragEnd) {
    if (skipMount !== null) {
      if (node.nodeType === 8 && parseMountEnd(node.nodeValue || '') === skipMount) {
        skipMount = null;
      } else {
        node = node.nextSibling;
        continue;
      }
    }
    let skipChildren = false;
    if (node.nodeType === 1) {
      const id = node.getAttribute('data-fusor-node');
      const text = node.getAttribute('data-fusor-text');
      if (text !== null) {
        checkCanonical(text);
        const offset = plan.textHosts.get(text);
        if (offset === undefined) mismatch('unexpected text elements');
        const host = plan.textElements[offset + 1], tag = plan.textElements[offset + 2];
        if (host !== null && (host !== id || plan.tags[plan.elements.get(host)] === 'input')) {
          mismatch(`mismatched text host ${host}`);
        }
        checkHtmlTag(node, tag, `text element ${text} must be <${tag}>`);
        const slot = plan.hostOffset + offset / 3 * 2;
        if (elements[slot]) mismatch(`duplicate text element ${text}`);
        elements[slot] = node;
      }
      if (id !== null) {
        checkCanonical(id);
        const index = plan.elements.get(id);
        if (index === undefined) mismatch('unexpected element identifiers');
        if (elements[index]) mismatch(`duplicate element ${id}`);
        checkHtmlTag(node, plan.tags[index], `element ${id} must be <${plan.tags[index]}>, found <${node.localName}>`);
        skipChildren = plan.managed[index] === 1;
        elements[index] = node;
      }
    } else if (node.nodeType === 8) {
      const value = node.nodeValue || '';
      if (value.startsWith(MOUNT_START) || value.startsWith(MOUNT_END)) {
        const end = value.startsWith(MOUNT_END);
        const id = value.slice(end ? MOUNT_END.length : MOUNT_START.length);
        checkCanonical(id);
        if (!end && hydrating) skipMount = id;
        const index = plan.mounts.get(id);
        if (index === undefined) mismatch('unexpected component anchors');
        const slot = plan.mountOffset + index * 2 + (end ? 1 : 0);
        if (elements[slot]) mismatch(`duplicate component anchor ${id}`);
        elements[slot] = node;
      } else if (value.startsWith(START) || value.startsWith(END)) {
        const end = value.startsWith(END);
        const id = value.slice(end ? END.length : START.length);
        checkCanonical(id);
        const index = plan.texts.get(id);
        if (index === undefined) mismatch('unexpected text identifiers');
        const slot = plan.textOffset + index * 3 + (end ? 1 : 0);
        if (elements[slot]) mismatch(`duplicate text ${end ? 'end' : 'start'} ${id}`);
        elements[slot] = node;
      }
    }
    node = following(node, stopRoot, skipChildren);
  }
  return validateSlots(plan, elements, hydrating);
}

// The next node of a SHOW_ALL TreeWalker's pre-order walk confined to `root`,
// without allocating a walker for every scan.
function following(node, root, skipChildren) {
  if (!skipChildren && node.firstChild) return node.firstChild;
  while (node !== root) {
    const sibling = node.nextSibling;
    if (sibling) return sibling;
    node = node.parentNode;
  }
  return null;
}

function validateMountRange(start, end) {
  let cursor = start.nextSibling;
  while (cursor) {
    if (cursor === end) return;
    cursor = cursor.nextSibling;
  }
  const sp = start.parentNode, ep = end.parentNode;
  if (!sp) throw 'detached mount range';
  if (ep && sp === ep) throw 'mount range anchors are out of order';
  throw 'mount range anchors have different parents';
}

function validateSlots(plan, elements, hydrating) {
  for (let i = 0; i < plan.elementIds.length; i++) {
    if (!elements[i]) mismatch(`missing element ${plan.elementIds[i]}`);
  }
  for (let i = 0; i < plan.textIds.length; i++) {
    const slot = plan.textOffset + i * 3;
    const id = plan.textIds[i], start = elements[slot], end = elements[slot + 1];
    if (!start) mismatch(`missing text start ${id}`);
    if (!end) mismatch(`missing text end ${id}`);
    const next = start.nextSibling;
    if (!next) mismatch(`unpaired text slot ${id}`);
    let text = null;
    if (next !== end) {
      if (next.nextSibling !== end) mismatch(`unexpected nodes in text slot ${id}`);
      if (next.nodeType !== 3) mismatch(`expected a text node in slot ${id}`);
      text = next;
    }
    elements[slot + 2] = text;
  }
  for (let i = 0; i < plan.hostCount; i++) {
    const slot = plan.hostOffset + i * 2;
    const id = plan.textElements[i * 3], host = elements[slot];
    if (!host) mismatch(`missing or mismatched text element ${id}`);
    const text = host.firstChild;
    if (text && text.nextSibling) mismatch(`unexpected nodes in text element ${id}`);
    if (text && text.nodeType !== 3) mismatch(`expected a text node in text element ${id}`);
    elements[slot + 1] = text;
  }
  for (let i = 0; i < plan.mountIds.length; i++) {
    const slot = plan.mountOffset + i * 2;
    const id = plan.mountIds[i], start = elements[slot], end = elements[slot + 1];
    if (!start) mismatch(`missing component start ${id}`);
    if (!end) mismatch(`missing component end ${id}`);
    if (hydrating) {
      validateMountRange(start, end);
    } else if (start.nextSibling !== end) {
      mismatch(`component mount ${id} must initially be empty and paired`);
    }
  }
  return elements;
}

// These checks replace the typed Rust dyn_into calls at the same validation
// boundary. Use the application's global constructors, including cross-realm
// rejection, rather than treating nodeType/tag checks as equivalent casts.
function checked(value, ctor) {
  let valid = false;
  try {
    valid = value instanceof ctor;
  } catch (_) {}
  if (!valid) throw value;
}

function validateBundleTypes(plan, nodes) {
  for (let i = 0; i < plan.textOffset; i++) {
    checked(nodes[i], plan.tags[i] === 'input' ? HTMLInputElement : Element);
  }
  for (let i = 0; i < plan.textIds.length; i++) {
    const slot = plan.textOffset + i * 3;
    checked(nodes[slot], Node);
    checked(nodes[slot + 1], Node);
    if (nodes[slot + 2] !== null) checked(nodes[slot + 2], Text);
  }
  for (let i = 0; i < plan.hostCount; i++) {
    const slot = plan.hostOffset + i * 2;
    checked(nodes[slot], Element);
    if (nodes[slot + 1] !== null) checked(nodes[slot + 1], Text);
  }
  for (let i = 0; i < plan.mountIds.length; i++) {
    const slot = plan.mountOffset + i * 2;
    checked(nodes[slot], Node);
    checked(nodes[slot + 1], Node);
  }
}

function pathFrom(root, target) {
  const path = [];
  let node = target;
  while (node !== root) {
    let sibling = node.previousSibling, index = 0;
    while (sibling) { index++; sibling = sibling.previousSibling; }
    path.push(index);
    node = node.parentNode;
    if (!node) mismatch('detached cached handle');
  }
  return path.reverse();
}

function followPath(root, path) {
  let node = root;
  for (const index of path) {
    // Sibling steps address the same child as childNodes.item(index) without
    // materializing a live NodeList for every step.
    node = node.firstChild;
    for (let step = 0; node && step < index; step++) node = node.nextSibling;
    if (!node) mismatch('template changed during resolution');
  }
  return node;
}

function rememberBundle(plan, root, nodes) {
  // Match the typed cache's inert-document import. Do not run custom-element
  // construction again or retain an application node in cached metadata.
  const wrapper = root.ownerDocument.createElement('template');
  const pristine = wrapper.content.ownerDocument.importNode(root, true);
  // One step per packed target: the node at a path, or a new empty Text before
  // an end anchor (1) or inside a text host (2).
  const paths = [], creates = [];
  for (let i = 0; i < plan.textOffset; i++) {
    paths.push(pathFrom(root, nodes[i]));
    creates.push(0);
  }
  for (let i = 0; i < plan.textIds.length; i++) {
    const slot = plan.textOffset + i * 3, text = nodes[slot + 2];
    paths.push(pathFrom(root, text ?? nodes[slot + 1]));
    creates.push(text ? 0 : 1);
  }
  for (let i = 0; i < plan.hostCount; i++) {
    const slot = plan.hostOffset + i * 2, text = nodes[slot + 1];
    paths.push(pathFrom(root, text ?? nodes[slot]));
    creates.push(text ? 0 : 2);
  }
  for (let i = 0; i < plan.mountIds.length; i++) {
    const slot = plan.mountOffset + i * 2;
    paths.push(pathFrom(root, nodes[slot]), pathFrom(root, nodes[slot + 1]));
    creates.push(0, 0);
  }
  plan.bindingCache = { pristine, paths, creates };
}

// An equal clone of the validated inert certificate has the same slots and
// node interfaces at every path: inert template documents never upgrade.
// `extra` trailing entries are left for the caller.
function certifiedBindings(certificate, root, extra) {
  const { paths, creates } = certificate, count = paths.length;
  const nodes = new Array(count + extra);
  // Resolve every location before insertion can shift a later native path.
  for (let i = 0; i < count; i++) nodes[i] = followPath(root, paths[i]);
  // Match finish_resolution's global document rather than root.ownerDocument.
  for (let i = 0; i < count; i++) {
    const create = creates[i];
    if (create === 0) continue;
    const text = document.createTextNode(''), target = nodes[i];
    if (create === 1) target.parentNode.insertBefore(text, target);
    else target.appendChild(text);
    nodes[i] = text;
  }
  return nodes;
}

function scannedBindings(plan, root, fragStart, fragEnd, hydrating, cached) {
  const nodes = resolveNodes(plan, root, fragStart, fragEnd, hydrating);
  validateBundleTypes(plan, nodes);
  if (cached) {
    // Optional cache construction must not make a validated mount fail.
    try { rememberBundle(plan, root, nodes); } catch (_) {}
  }
  // The complete scan, shape checks and typed casts have finished. Keep the
  // exact original targets through user construction and synchronous callbacks.
  // Match finish_resolution's global document rather than root.ownerDocument.
  for (let i = 0; i < plan.textIds.length; i++) {
    const slot = plan.textOffset + i * 3;
    const start = nodes[slot], end = nodes[slot + 1];
    let text = nodes[slot + 2];
    if (text === null) {
      text = document.createTextNode('');
      const parent = start.parentNode;
      if (!parent) mismatch('detached text anchor');
      parent.insertBefore(text, end);
    }
    nodes[plan.textOffset + i] = text;
  }
  const hostDest = plan.textOffset + plan.textIds.length;
  for (let i = 0; i < plan.hostCount; i++) {
    const slot = plan.hostOffset + i * 2, host = nodes[slot];
    let text = nodes[slot + 1];
    if (text === null) { text = document.createTextNode(''); host.appendChild(text); }
    nodes[hostDest + i] = text;
  }
  const mountDest = hostDest + plan.hostCount;
  for (let i = 0; i < plan.mountIds.length * 2; i++) {
    nodes[mountDest + i] = nodes[plan.mountOffset + i];
  }
  nodes.length = mountDest + plan.mountIds.length * 2;
  return nodes;
}

function identityOf(library, index) {
  return library ? `${library}-${index}` : `${index}`;
}

function queryComponentRoot(identity, version) {
  const roots = document.querySelectorAll(`[data-fusor-component="${identity}"]`);
  if (roots.length !== 1) mismatch(`component ${identity} requires exactly one root, found ${roots.length}`);
  const root = roots[0];
  if (root.getAttribute('data-fusor-version') !== `${version}`) {
    mismatch('HTML schema version differs from Wasm; rebuild the application');
  }
  return root;
}

function templateSource(node) {
  if (!(node instanceof HTMLTemplateElement)) mismatch('expected an HTML template');
  const content = node.content;
  if (content.childElementCount !== 1) throw 'fusor: a row template needs exactly one root element';
  return content.firstElementChild;
}

export function resolveBindings(plan, root, cached, library, index, versionOk) {
  return resolveTyped(plan, root, null, null, false, cached, library, index, versionOk);
}

export function resolveTyped(plan, root, fragStart, fragEnd, hydrating, cached, library, index, versionOk) {
  if (!versionOk) mismatch('unsupported descriptor version; rebuild the application');
  const certificate = cached && !hydrating && !fragStart && plan.bindingCache;
  const nodes = certificate && root.isEqualNode(certificate.pristine)
    ? certifiedBindings(certificate, root, 0)
    : scannedBindings(plan, root, fragStart, fragEnd, hydrating, cached);
  root.setAttribute('data-fusor-instance', identityOf(library, index));
  return nodes;
}

// The document-template mount of a flat bundled descriptor in one native call.
// Same checks, clone source, errors and order as the typed Rust sequence:
// unique root, schema, template kind, one root element, descriptor version,
// then complete validation before instance marking. The root follows the
// binding targets in the returned bundle.
export function mountTemplate(plan, library, index, version, versionOk) {
  const identity = identityOf(library, index);
  const source = templateSource(queryComponentRoot(identity, version));
  if (!versionOk) mismatch('unsupported descriptor version; rebuild the application');
  const certificate = plan.bindingCache;
  // A template equal to its certificate clones the certificate's mounted form,
  // which already holds the created text nodes and the instance mark.
  if (certificate && source.isEqualNode(certificate.pristine)) {
    let mounted = certificate.mounted;
    if (mounted === undefined || mounted.identity !== identity) {
      mounted = certificate.mounted = mountedForm(certificate, identity);
    }
    return mountedBindings(mounted);
  }
  const root = source.cloneNode(true);
  const nodes = scannedBindings(plan, root, null, null, false, true);
  nodes.push(root);
  root.setAttribute('data-fusor-instance', identity);
  return nodes;
}

// A clone of the mounted form, with its binding targets and then its root.
function mountedBindings(mounted) {
  const root = mounted.root.cloneNode(true), paths = mounted.paths, count = paths.length;
  const nodes = new Array(count + 1);
  for (let i = 0; i < count; i++) nodes[i] = followPath(root, paths[i]);
  nodes[count] = root;
  return nodes;
}

// The certified template as a certified mount leaves it: an inert copy of the
// pristine snapshot with its created text nodes and instance mark, and the
// path of every binding target within it.
function mountedForm(certificate, identity) {
  const root = certificate.pristine.cloneNode(true);
  const targets = certifiedBindings(certificate, root, 0);
  root.setAttribute('data-fusor-instance', identity);
  return { identity, root, paths: targets.map((node) => pathFrom(root, node)) };
}

// Fallible entry points report success and keep their result or what they
// threw for `takeOutcome`, so neither host call needs an exception wrapper.
let outcome;
function capture(call) {
  try {
    outcome = call();
    return true;
  } catch (error) {
    outcome = error;
    return false;
  }
}
export function takeOutcome() {
  const value = outcome;
  outcome = undefined;
  return value;
}

// A server-rendered root of a flat bundled descriptor in one native call, in
// the typed Rust order: server identity, descriptor version, the complete
// protocol scan, then instance marking.
export function hydrateRoot(plan, root, library, index, version, versionOk) {
  checkServerIdentity(root, library, index, version);
  if (!versionOk) mismatch('unsupported descriptor version; rebuild the application');
  const nodes = scannedBindings(plan, root, null, null, false, false);
  root.setAttribute('data-fusor-instance', identityOf(library, index));
  return nodes;
}

export function mountTemplateOk(plan, library, index, version, versionOk) {
  return capture(() => mountTemplate(plan, library, index, version, versionOk));
}
export function hydrateRootOk(plan, root, library, index, version, versionOk) {
  return capture(() => hydrateRoot(plan, root, library, index, version, versionOk));
}
export function bindingText(nodes, index, value) {
  const text = nodes[index];
  if (text.data !== value) text.data = value;
}
export function bindingIntegerText(nodes, index, number) {
  const text = nodes[index], value = "" + number;
  if (text.data !== value) text.data = value;
}
export function bindingSetAttributeOk(nodes, index, name, value) {
  return capture(() => nodes[index].setAttribute(name, value));
}
export function bindingSetIntegerAttributeOk(nodes, index, name, number) {
  return capture(() => nodes[index].setAttribute(name, "" + number));
}
export function bindingRemoveAttributeOk(nodes, index, name) {
  return capture(() => nodes[index].removeAttribute(name));
}
export function bindingElement(nodes, index) { return nodes[index]; }

function verifyEmptyTree(root) {
  let node = root;
  while (node) {
    if (node.nodeType === 1) {
      if (node.getAttribute('data-fusor-text') !== null) mismatch('unexpected text elements');
      if (node.getAttribute('data-fusor-node') !== null) mismatch('unexpected element identifiers');
    } else if (node.nodeType === 8) {
      const value = node.nodeValue || '';
      if (value.startsWith(START) || value.startsWith(END)) mismatch('unexpected text or component identifiers');
    }
    node = following(node, root, false);
  }
}

export function findDocumentRoot(library, index, version, kind) {
  if (typeof document === 'undefined' || !(document instanceof Document)) {
    throw 'fusor requires a browser document';
  }
  const root = queryComponentRoot(identityOf(library, index), version);
  if (kind === 0) {
    if (root instanceof HTMLTemplateElement) mismatch('expected an existing element, found a template');
    return root;
  }
  if (kind === 1) return templateSource(root).cloneNode(true);
  mismatch('fragment templates require range mounting');
}

export function checkServerIdentity(root, library, index, version) {
  const identity = identityOf(library, index);
  const schema = `${version}`;
  if (root.getAttribute('data-fusor-version') !== schema || root.getAttribute('data-fusor-component') !== identity) {
    mismatch('server root identity differs from the browser template');
  }
}

export function mountStatic(library, index, version, versionOk, kind) {
  const root = findDocumentRoot(library, index, version, kind);
  if (!versionOk) mismatch('unsupported descriptor version; rebuild the application');
  verifyEmptyTree(root);
  root.setAttribute('data-fusor-instance', identityOf(library, index));
  return root;
}

export function hydrateStatic(root, library, index, version, versionOk) {
  checkServerIdentity(root, library, index, version);
  if (!versionOk) mismatch('unsupported descriptor version; rebuild the application');
  verifyEmptyTree(root);
  root.setAttribute('data-fusor-instance', identityOf(library, index));
}
