export function setTextIfChanged(node, value) {
    if (node.data !== value) node.data = value;
}

export function setIntegerTextIfChanged(node, number) {
    setTextIfChanged(node, '' + number);
}

export function setIntegerAttribute(node, name, number) {
    node.setAttribute(name, '' + number);
}

function rowStart(cursor) {
    while (cursor) {
        const t = cursor.nodeType;
        if (t === 1) return cursor;
        if (t === 8) {
            const v = cursor.nodeValue || '';
            if (v.startsWith('fusor:') || v.startsWith('/fusor:')) return cursor;
        } else if (t === 3 && (cursor.nodeValue || '').trim().length > 0) {
            return cursor;
        }
        cursor = cursor.nextSibling;
    }
    return null;
}

function fragmentFromStart(start) {
    const marker = start.nodeType === 8 ? start.nodeValue : null;
    if (!marker || !marker.startsWith('fusor:fragment')) throw 'missing fragment start';
    const markers = [marker];
    let cursor = start.nextSibling;
    let firstEl = null;
    while (cursor) {
        const next = cursor.nextSibling;
        if (cursor.nodeType === 1 && !firstEl) firstEl = cursor;
        else if (cursor.nodeType === 8) {
            const v = cursor.nodeValue || '';
            if (v.startsWith('fusor:fragment')) markers.push(v);
            else if (v.startsWith('/fusor:fragment')) {
                if (markers.pop() !== v.slice(1)) throw 'mismatched fragment anchors';
                if (markers.length === 0) {
                    if (!firstEl) throw 'fragment row requires a native element';
                    return [firstEl, cursor];
                }
            }
        }
        cursor = next;
    }
    throw 'missing or unpaired fragment anchors';
}

function serverFragmentRows(container, name, encoded, count, complete) {
    const rows = new Array(count * 2);
    let cursor = container.firstChild;
    let pos = 0;
    for (let index = 0; index < count; index++) {
        const start = rowStart(cursor);
        if (!start) throw 'missing native row';
        const sep = encoded.indexOf(':', pos);
        const len = +encoded.slice(pos, sep);
        const key = encoded.slice(sep + 1, sep + 1 + len);
        pos = sep + 1 + len;
        let root, end, next;
        if (start.nodeType === 1) {
            root = start;
            end = undefined;
            next = start.nextSibling;
        } else {
            [root, end] = fragmentFromStart(start);
            next = end.nextSibling;
        }
        if (root.getAttribute(name) !== key) throw 'native row key mismatch';
        rows[index * 2] = start;
        rows[index * 2 + 1] = end;
        cursor = next;
    }
    const extra = rowStart(cursor);
    if (complete ? extra : !extra) {
        throw complete ? 'unexpected native row' : 'missing native row';
    }
    return rows;
}

export function serverRows(container, name, encoded, count, complete) {
    if (container.firstChild && container.firstChild.nodeType !== 1) {
        return serverFragmentRows(container, name, encoded, count, complete);
    }
    const rows = new Array(count);
    let node = container.firstElementChild;
    let pos = 0;
    for (let index = 0; index < count; index++) {
        if (!node) throw 'missing native row';
        const sep = encoded.indexOf(':', pos);
        const len = +encoded.slice(pos, sep);
        const key = encoded.slice(sep + 1, sep + 1 + len);
        pos = sep + 1 + len;
        if (node.getAttribute(name) !== key) throw 'native row key mismatch';
        rows[index] = node;
        node = node.nextElementSibling;
    }
    if (complete ? node : !node) {
        throw complete ? 'unexpected native row' : 'missing native row';
    }
    return rows;
}

const listeners = [];
let removal;

function ok(call) {
    try {
        call();
        return true;
    } catch (error) {
        removal = error;
        return false;
    }
}

export function takeRemovalFailure() {
    const error = removal;
    removal = undefined;
    return error;
}

function addListener(target, name, dispatch, slot, generation) {
    const listener = event => dispatch(slot, generation, event);
    target.addEventListener(name, listener);
    listeners[slot] = listener;
}

function removeListener(target, name, slot) {
    const listener = listeners[slot];
    listeners[slot] = undefined;
    target.removeEventListener(name, listener);
}

export function listenOk(target, name, dispatch, slot, generation) {
    return ok(() => addListener(target, name, dispatch, slot, generation));
}

export function unlistenOk(target, name, slot) {
    return ok(() => removeListener(target, name, slot));
}

export function listenBundleOk(nodes, index, name, dispatch, slot, generation) {
    return ok(() => addListener(nodes[index], name, dispatch, slot, generation));
}

export function unlistenBundleOk(nodes, index, name, slot) {
    return ok(() => removeListener(nodes[index], name, slot));
}

export function insertBeforeOk(parent, node, anchor) {
    return ok(() => parent.insertBefore(node, anchor));
}

export function browserDocument() {
    return typeof document === 'object' && document instanceof Document ? document : undefined;
}

export function captureFocus(container) {
    const el = document.activeElement;
    if (!(el instanceof HTMLElement) || !container.contains(el)) return undefined;
    let sel = null;
    if (el instanceof HTMLInputElement) {
        try {
            const s = el.selectionStart, e = el.selectionEnd, d = el.selectionDirection;
            if (s !== null && e !== null && d !== null) sel = [s, e, d];
        } catch (_) {}
    }
    return [el, sel];
}

export function restoreFocusOk(container, saved) {
    if (!saved) return true;
    const [el, sel] = saved;
    if (!container.contains(el) || document.activeElement === el) return true;
    return ok(() => {
        el.focus();
        if (sel) el.setSelectionRange(sel[0], sel[1], sel[2]);
    });
}
