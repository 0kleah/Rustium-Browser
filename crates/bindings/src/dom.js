// Rustium's DOM library. It runs before any page script and talks to the engine through `h`.
(function (h, global) {
'use strict';
const ids = new WeakMap(), wrappers = new Map(), listeners = new WeakMap();
const id = n => { const i = ids.get(n); if (i === undefined) throw new TypeError('Illegal invocation'); return i; };
const def = (o, p) => { for (const k of Object.keys(p)) Object.defineProperty(o, k, { value: p[k], writable: true, configurable: true, enumerable: false }); };
const report = e => { let m; try { m = e && e.stack ? e + '\n' + e.stack : String(e); } catch (_) { m = 'unknown error'; } h('log', 'error', 'Uncaught ' + m); };
class DOMException extends Error { constructor(m, n) { super(m); this.name = n || 'Error'; } }

// ---- Events ----
class Event {
  constructor(type, o) {
    o = o || {};
    this.type = String(type); this.bubbles = !!o.bubbles; this.cancelable = !!o.cancelable; this.composed = !!o.composed;
    this.defaultPrevented = false; this.target = null; this.currentTarget = null; this.eventPhase = 0; this.timeStamp = performance.now(); this.isTrusted = false;
    def(this, { _stop: false, _now: false });
  }
  preventDefault() { if (this.cancelable) this.defaultPrevented = true; }
  stopPropagation() { this._stop = true; }
  stopImmediatePropagation() { this._stop = this._now = true; }
  get returnValue() { return !this.defaultPrevented; } set returnValue(v) { if (!v) this.preventDefault(); }
  get cancelBubble() { return this._stop; } set cancelBubble(v) { if (v) this._stop = true; }
  get srcElement() { return this.target; }
  composedPath() { return this._path ? this._path.slice() : []; }
  initEvent(t, b, c) { this.type = t; this.bubbles = !!b; this.cancelable = !!c; }
}
const eventClass = (Base, defaults) => class extends Base { constructor(t, o) { super(t, o); for (const k in defaults) this[k] = o && k in o ? o[k] : defaults[k]; } };
const CustomEvent = eventClass(Event, { detail: null });
CustomEvent.prototype.initCustomEvent = function (t, b, c, d) { this.initEvent(t, b, c); this.detail = d; };
const UIEvent = eventClass(Event, { detail: 0, view: null });
const MouseEvent = eventClass(UIEvent, { clientX: 0, clientY: 0, pageX: 0, pageY: 0, screenX: 0, screenY: 0, offsetX: 0, offsetY: 0, button: 0, buttons: 0, ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, relatedTarget: null });
const PointerEvent = eventClass(MouseEvent, { pointerId: 1, pointerType: 'mouse', isPrimary: true });
const WheelEvent = eventClass(MouseEvent, { deltaX: 0, deltaY: 0, deltaMode: 0 });
const KeyboardEvent = eventClass(UIEvent, { key: '', code: '', keyCode: 0, which: 0, ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, repeat: false, isComposing: false });
const InputEvent = eventClass(UIEvent, { data: null, inputType: '' });
const FocusEvent = eventClass(UIEvent, { relatedTarget: null });
const MessageEvent = eventClass(Event, { data: null, origin: '', source: null });
const ProgressEvent = eventClass(Event, { loaded: 0, total: 0, lengthComputable: false });
const PopStateEvent = eventClass(Event, { state: null });
const HashChangeEvent = eventClass(Event, { oldURL: '', newURL: '' });
const StorageEvent = eventClass(Event, { key: null, newValue: null, oldValue: null });
const ErrorEvent = eventClass(Event, { message: '', error: null });
const SubmitEvent = eventClass(Event, { submitter: null });

const inlineHandler = (t, type) => {
  const own = t['on' + type];
  if (typeof own === 'function') return own;
  if (t instanceof Element || t === global) {
    const el = t === global ? document.body : t;
    if (t === global && type !== 'load' && type !== 'hashchange' && type !== 'resize') return null;
    if (t !== global && type === 'load' && el.localName === 'body') return null;
    const code = el && el.getAttribute('on' + type);
    if (code) { const c = cacheOf(el); const k = 'on' + type; if (!c[k] || c[k].code !== code) { try { c[k] = { code, f: new Function('event', code) }; } catch (e) { report(e); c[k] = { code, f: null }; } } return c[k].f; }
  }
  return null;
};
const caches = new WeakMap();
const cacheOf = n => { let c = caches.get(n); if (!c) caches.set(n, c = {}); return c; };
function invoke(t, ev, capture) {
  ev.currentTarget = t;
  const l = listeners.get(t);
  if (l) for (const r of l.slice()) {
    if (ev._now) return;
    if (r.type !== ev.type || r.removed || (capture !== null && r.capture !== capture)) continue;
    if (r.once) remove(t, r.type, r.fn, r.capture);
    try { typeof r.fn === 'function' ? r.fn.call(t, ev) : r.fn.handleEvent(ev); } catch (e) { report(e); }
  }
  if (capture !== true && !ev._now) {
    const f = inlineHandler(t, ev.type);
    if (f) try { if (f.call(t, ev) === false) ev.preventDefault(); } catch (e) { report(e); }
  }
}
function remove(t, type, fn, capture) {
  const l = listeners.get(t); if (!l) return;
  const i = l.findIndex(r => r.type === type && r.fn === fn && r.capture === capture);
  if (i >= 0) { l[i].removed = true; l.splice(i, 1); }
}
function dispatch(t, ev) {
  const path = [t], targets = [t];
  if (t instanceof Node) {
    // Outside a shadow tree the event appears to come from its host.
    let p = t, seen = t;
    for (;;) {
      let up = p.parentNode;
      if (!up) { if (!(p instanceof ShadowRoot) || !ev.composed) break; up = seen = p.host; }
      else if (up.shadowRoot && p.nodeType !== 11) { const s = p.assignedSlot; if (s) for (let q = s; q; q = q.parentNode) { path.push(q); targets.push(seen); } }
      path.push(up); targets.push(seen); p = up;
    }
    if (path[path.length - 1] === document && ev.type !== 'load') { path.push(global); targets.push(targets[targets.length - 1]); } }
  def(ev, { _path: path });
  for (let i = path.length - 1; i > 0 && !ev._stop; i--) { ev.eventPhase = 1; ev.target = targets[i]; invoke(path[i], ev, true); }
  ev.eventPhase = 2; ev.target = t;
  if (!ev._stop) invoke(t, ev, null);
  if (ev.bubbles) for (let i = 1; i < path.length && !ev._stop; i++) { ev.target = targets[i]; ev.eventPhase = targets[i] === path[i] ? 2 : 3; invoke(path[i], ev, false); }
  else for (let i = 1; i < path.length && !ev._stop; i++) if (targets[i] === path[i]) { ev.target = path[i]; ev.eventPhase = 2; invoke(path[i], ev, false); }
  ev.target = targets[targets.length - 1]; ev.eventPhase = 0; ev.currentTarget = null;
  return !ev.defaultPrevented;
}
class EventTarget {
  addEventListener(type, fn, o) {
    if (!fn) return;
    const t = this === undefined ? global : this, capture = typeof o === 'object' && o ? !!o.capture : !!o;
    let l = listeners.get(t); if (!l) listeners.set(t, l = []);
    if (l.some(r => r.type === type && r.fn === fn && r.capture === capture)) return;
    l.push({ type: String(type), fn, capture, once: !!(o && o.once) });
    if (o && o.signal) o.signal.addEventListener('abort', () => remove(t, type, fn, capture));
  }
  removeEventListener(type, fn, o) { remove(this === undefined ? global : this, type, fn, typeof o === 'object' && o ? !!o.capture : !!o); }
  dispatchEvent(ev) { return dispatch(this === undefined ? global : this, ev); }
}

// ---- Nodes ----
let pending = null; // node id being upgraded to a custom element
class Node extends EventTarget {
  constructor() { super(); if (pending !== null) { const i = pending; pending = null; ids.set(this, i); wrappers.set(i, this); } }
  get nodeType() { return h('type', id(this)); }
  get nodeName() { const t = this.nodeType; return t === 1 ? this.tagName : t === 3 ? '#text' : t === 8 ? '#comment' : t === 9 ? '#document' : t === 11 ? '#document-fragment' : h('tag', id(this)); }
  get parentNode() { return wrap(h('parent', id(this))); }
  get parentElement() { const p = this.parentNode; return p && p.nodeType === 1 ? p : null; }
  get childNodes() { return list(h('children', id(this))); }
  get firstChild() { return wrap(h('child', id(this), 0)); }
  get lastChild() { return wrap(h('child', id(this), -1)); }
  get nextSibling() { return wrap(h('sibling', id(this), 1)); }
  get previousSibling() { return wrap(h('sibling', id(this), -1)); }
  get ownerDocument() { return this === document ? null : document; }
  get isConnected() { return h('connected', id(this)); }
  get textContent() { return this.nodeType === 9 ? null : h('text', id(this)); }
  set textContent(v) { const old = observers.length ? this.childNodes : null; h('setText', id(this), v === null || v === undefined ? '' : String(v)); if (old) record(this, { type: 'childList', addedNodes: this.childNodes, removedNodes: old }); }
  get nodeValue() { const t = this.nodeType; return t === 3 || t === 8 ? this.textContent : null; }
  set nodeValue(v) { const t = this.nodeType; if (t === 3 || t === 8) this.textContent = v; }
  hasChildNodes() { return this.firstChild !== null; }
  getRootNode(o) { let n = this, p; while ((p = n.parentNode || (o && o.composed && n instanceof ShadowRoot ? n.host : null))) n = p; return n; }
  get assignedSlot() { const p = this.parentNode; return p && p.nodeType === 1 ? wrap(h('slotOf', id(this))) : null; }
  contains(o) { while (o) { if (o === this) return true; o = o.parentNode; } return false; }
  isSameNode(o) { return o === this; }
  isEqualNode(o) { return !!o && this.nodeType === o.nodeType && (this.outerHTML || this.textContent) === (o.outerHTML || o.textContent); }
  compareDocumentPosition(o) { if (o === this) return 0; if (this.contains(o)) return 20; if (o.contains(this)) return 10; return h('before', id(this), id(o)) ? 4 : 2; }
  insertBefore(n, ref) {
    if (!(n instanceof Node)) throw new TypeError('parameter 1 is not of type Node');
    const added = n.nodeType === 11 ? n.childNodes : [n];
    if (!h('insert', id(this), id(n), ref ? id(ref) : -1)) throw new DOMException('The new child element contains the parent.', 'HierarchyRequestError');
    if (observers.length) record(this, { type: 'childList', addedNodes: added, removedNodes: list([]) });
    for (const a of added) connected(a);
    return n;
  }
  appendChild(n) { return this.insertBefore(n, null); }
  removeChild(n) {
    if (!n || n.parentNode !== this) throw new DOMException('The node to be removed is not a child of this node.', 'NotFoundError');
    h('detach', id(n));
    if (observers.length) record(this, { type: 'childList', addedNodes: list([]), removedNodes: [n] });
    disconnected(n);
    return n;
  }
  replaceChild(n, old) { const next = old.nextSibling === n ? n.nextSibling : old.nextSibling; this.removeChild(old); this.insertBefore(n, next); return old; }
  cloneNode(deep) { return wrap(h('clone', id(this), !!deep)); }
  normalize() {}
}
[['ELEMENT_NODE', 1], ['ATTRIBUTE_NODE', 2], ['TEXT_NODE', 3], ['COMMENT_NODE', 8], ['DOCUMENT_NODE', 9], ['DOCUMENT_TYPE_NODE', 10], ['DOCUMENT_FRAGMENT_NODE', 11]].forEach(([k, v]) => { Node[k] = v; Node.prototype[k] = v; });

class NodeList extends Array { item(i) { return this[i] || null; } namedItem(n) { return this.find(e => e.id === n || e.name === n) || null; } }
Object.defineProperty(NodeList, Symbol.species, { get: () => Array });
const list = a => { const l = new NodeList(); for (const i of a) l.push(wrap(i)); return l; };
const toNode = v => v instanceof Node ? v : document.createTextNode(String(v));
const query = (n, s, all) => { const r = h('query', id(n), String(s), all); if (r === null) throw new DOMException(`'${s}' is not a valid selector`, 'SyntaxError'); return r; };

const parentMixin = {
  querySelector(s) { const r = query(this, s, false); return r.length ? wrap(r[0]) : null; },
  querySelectorAll(s) { return list(query(this, s, true)); },
  append(...n) { for (const x of n) this.appendChild(toNode(x)); },
  prepend(...n) { const f = this.firstChild; for (const x of n) this.insertBefore(toNode(x), f); },
  replaceChildren(...n) { this.textContent = ''; this.append(...n); },
  getElementsByTagName(t) { return list(h('byTag', id(this), String(t).toLowerCase())); },
  getElementsByClassName(c) { const s = String(c).trim().split(/\s+/).filter(Boolean); return s.length ? this.querySelectorAll(s.map(x => '.' + CSS.escape(x)).join('')) : list([]); },
};
const parentGetters = {
  children: { get() { return new NodeList(...[]).concat2(this.childNodes.filter(n => n.nodeType === 1)); }, configurable: true },
  firstElementChild: { get() { return this.childNodes.find(n => n.nodeType === 1) || null; }, configurable: true },
  lastElementChild: { get() { return this.childNodes.filter(n => n.nodeType === 1).pop() || null; }, configurable: true },
  childElementCount: { get() { return this.childNodes.filter(n => n.nodeType === 1).length; }, configurable: true },
};
def(NodeList.prototype, { concat2(a) { for (const x of a) this.push(x); return this; } });
const childMixin = {
  remove() { const p = this.parentNode; if (p) p.removeChild(this); },
  before(...n) { const p = this.parentNode; if (p) for (const x of n) p.insertBefore(toNode(x), this); },
  after(...n) { const p = this.parentNode, r = this.nextSibling; if (p) for (const x of n) p.insertBefore(toNode(x), r); },
  replaceWith(...n) { const p = this.parentNode, r = this.nextSibling; if (p) { p.removeChild(this); for (const x of n) p.insertBefore(toNode(x), r); } },
};
const siblingGetters = {
  nextElementSibling: { get() { let n = this; while ((n = n.nextSibling)) if (n.nodeType === 1) return n; return null; }, configurable: true },
  previousElementSibling: { get() { let n = this; while ((n = n.previousSibling)) if (n.nodeType === 1) return n; return null; }, configurable: true },
};

class DOMTokenList {
  constructor(el, attr) { def(this, { _e: el, _a: attr }); }
  _get() { return (this._e.getAttribute(this._a) || '').split(/\s+/).filter(Boolean); }
  _set(a) { this._e.setAttribute(this._a, a.join(' ')); }
  get length() { return this._get().length; } get value() { return this._e.getAttribute(this._a) || ''; } set value(v) { this._e.setAttribute(this._a, v); }
  item(i) { return this._get()[i] || null; }
  contains(c) { return this._get().includes(String(c)); }
  add(...c) { const a = this._get(); let ch = false; for (const x of c) if (!a.includes(String(x))) { a.push(String(x)); ch = true; } if (ch) this._set(a); }
  remove(...c) { const a = this._get(), b = a.filter(x => !c.map(String).includes(x)); if (a.length !== b.length) this._set(b); }
  toggle(c, f) { const has = this.contains(c), on = f === undefined ? !has : !!f; if (on) this.add(c); else this.remove(c); return on; }
  replace(a, b) { const l = this._get(), i = l.indexOf(a); if (i < 0) return false; l[i] = b; this._set(l); return true; }
  supports() { return true; }
  forEach(f, t) { this._get().forEach(f, t); } [Symbol.iterator]() { return this._get()[Symbol.iterator](); } toString() { return this.value; }
  entries() { return this._get().entries(); } keys() { return this._get().keys(); } values() { return this._get().values(); }
}

const kebab = k => k.startsWith('--') ? k : k === 'cssFloat' ? 'float' : k.replace(/[A-Z]/g, m => '-' + m.toLowerCase()).replace(/^(webkit|moz|ms)-/, '-$1-');
const parseStyle = t => { const m = new Map(); for (const [k, v, i] of h('decls', t || '')) m.set(k, [v, i]); return m; };
class CSSStyleDeclaration {
  constructor(el) { def(this, { _e: el }); }
  _map() { return parseStyle(this._e.getAttribute('style')); }
  _save(m) { this._e.setAttribute('style', [...m].map(([k, [v, i]]) => `${k}: ${v}${i ? ' !important' : ''};`).join(' ')); }
  getPropertyValue(k) { const v = this._map().get(String(k).toLowerCase()) || this._map().get(String(k)); return v ? v[0] : ''; }
  getPropertyPriority(k) { const v = this._map().get(k); return v && v[1] ? 'important' : ''; }
  setProperty(k, v, p) { v = v === null || v === undefined ? '' : String(v); if (!v) return void this.removeProperty(k); const m = this._map(); m.set(k.startsWith('--') ? k : k.toLowerCase(), [v, p === 'important']); this._save(m); }
  removeProperty(k) { const m = this._map(), o = m.get(k); if (m.delete(k)) this._save(m); return o ? o[0] : ''; }
  get cssText() { return this._e.getAttribute('style') || ''; } set cssText(v) { this._e.setAttribute('style', v); }
  get length() { return this._map().size; } item(i) { return [...this._map().keys()][i] || ''; }
}
const styleProxy = el => new Proxy(new CSSStyleDeclaration(el), {
  get(t, k) { if (typeof k === 'symbol' || k in t) { const v = Reflect.get(t, k, t); return typeof v === 'function' ? v.bind(t) : v; } return t.getPropertyValue(kebab(k)); },
  set(t, k, v) { if (k === 'cssText') t.cssText = v; else t.setProperty(kebab(k), v); return true; },
  has(t, k) { return k in t || (typeof k === 'string' && h('supported', kebab(k))); },
});

class Element extends Node {
  get tagName() { const t = this.localName; return this._svg ? t : t.toUpperCase(); }
  get localName() { return h('tag', id(this)); }
  get namespaceURI() { return this._svg ? 'http://www.w3.org/2000/svg' : 'http://www.w3.org/1999/xhtml'; }
  getAttribute(n) { return h('attr', id(this), String(n).toLowerCase()); }
  getAttributeNS(_, n) { return this.getAttribute(n); }
  setAttribute(n, v) {
    n = String(n).toLowerCase(); v = String(v);
    const custom = this.constructor.observedAttributes, old = observers.length || custom ? this.getAttribute(n) : null;
    h('setAttr', id(this), n, v);
    if (observers.length) record(this, { type: 'attributes', attributeName: n, oldValue: old });
    if (custom && custom.includes(n) && this.attributeChangedCallback) try { this.attributeChangedCallback(n, old, v); } catch (e) { report(e); }
  }
  setAttributeNS(_, n, v) { this.setAttribute(n, v); }
  removeAttribute(n) { n = String(n).toLowerCase(); const old = this.getAttribute(n); if (old === null) return; h('delAttr', id(this), n); if (observers.length) record(this, { type: 'attributes', attributeName: n, oldValue: old }); }
  removeAttributeNS(_, n) { this.removeAttribute(n); }
  hasAttribute(n) { return this.getAttribute(n) !== null; }
  hasAttributes() { return h('attrs', id(this)).length > 0; }
  toggleAttribute(n, f) { const on = f === undefined ? !this.hasAttribute(n) : !!f; if (on) { if (!this.hasAttribute(n)) this.setAttribute(n, ''); } else this.removeAttribute(n); return on; }
  getAttributeNames() { return h('attrs', id(this)); }
  get attributes() { const a = this.getAttributeNames().map(n => ({ name: n, localName: n, nodeName: n, value: this.getAttribute(n), specified: true })); a.getNamedItem = n => a.find(x => x.name === n) || null; a.item = i => a[i] || null; return a; }
  getAttributeNode(n) { return this.attributes.getNamedItem(n); }
  get id() { return this.getAttribute('id') || ''; } set id(v) { this.setAttribute('id', v); }
  get className() { return this.getAttribute('class') || ''; } set className(v) { this.setAttribute('class', v); }
  get classList() { const c = cacheOf(this); return c.classList || (c.classList = new DOMTokenList(this, 'class')); } set classList(v) { this.className = v; }
  get slot() { return this.getAttribute('slot') || ''; } set slot(v) { this.setAttribute('slot', v); }
  get innerHTML() { return h('html', id(this)); }
  set innerHTML(v) { const old = observers.length ? this.childNodes : null; h('setHtml', id(this), v === null ? '' : String(v)); if (old) record(this, { type: 'childList', addedNodes: this.childNodes, removedNodes: old }); if (registry.size) connected(this, true); }
  get outerHTML() { return h('outer', id(this)); }
  set outerHTML(v) { const t = document.createElement('template'); t.innerHTML = v; this.replaceWith(...t.childNodes); }
  insertAdjacentHTML(pos, html) { const f = wrap(h('fragment', String(html))); this._adj(pos, f); }
  insertAdjacentElement(pos, e) { this._adj(pos, e); return e; }
  insertAdjacentText(pos, t) { this._adj(pos, document.createTextNode(t)); }
  _adj(pos, n) { switch (String(pos).toLowerCase()) { case 'beforebegin': this.before(n); break; case 'afterbegin': this.prepend(n); break; case 'beforeend': this.append(n); break; case 'afterend': this.after(n); break; default: throw new DOMException('Invalid position', 'SyntaxError'); } }
  matches(s) { const r = h('matches', id(this), String(s)); if (r === null) throw new DOMException(`'${s}' is not a valid selector`, 'SyntaxError'); return r; }
  closest(s) { let n = this; while (n && n.nodeType === 1) { if (n.matches(s)) return n; n = n.parentNode; } return null; }
  getBoundingClientRect() { const [x, y, w, t] = h('rect', id(this)); return new DOMRect(x, y, w, t); }
  getClientRects() { const r = this.getBoundingClientRect(); return r.width || r.height ? [r] : []; }
  get offsetWidth() { return Math.round(this.getBoundingClientRect().width); } get offsetHeight() { return Math.round(this.getBoundingClientRect().height); }
  get offsetTop() { const p = this.offsetParent; return Math.round(this.getBoundingClientRect().top - (p ? p.getBoundingClientRect().top : 0)); }
  get offsetLeft() { const p = this.offsetParent; return Math.round(this.getBoundingClientRect().left - (p ? p.getBoundingClientRect().left : 0)); }
  get offsetParent() { let n = this.parentElement; while (n && n !== document.body) { if (getComputedStyle(n).position !== 'static') return n; n = n.parentElement; } return this === document.body ? null : document.body; }
  get clientWidth() { return this === document.documentElement ? global.innerWidth : this.offsetWidth; } get clientHeight() { return this === document.documentElement ? global.innerHeight : this.offsetHeight; }
  get clientTop() { return 0; } get clientLeft() { return 0; }
  get scrollWidth() { return this.clientWidth; } get scrollHeight() { return h('scrollHeight', id(this)); }
  get scrollTop() { return this === document.documentElement ? global.scrollY : h('scrollTop', id(this)); } set scrollTop(v) { if (this === document.documentElement || this === document.body) global.scrollTo(0, v); else h('setScrollTop', id(this), +v || 0); }
  get scrollLeft() { return 0; } set scrollLeft(_) {}
  scrollIntoView(o) {
    const nearest = o && typeof o === 'object' && o.block === 'nearest';
    for (let p = this.parentElement; p && p !== document.body && p !== document.documentElement; p = p.parentElement) {
      if (getComputedStyle(p).overflowY !== 'auto' || p.scrollHeight <= p.offsetHeight) continue;
      // Inside a scrolling panel, move the panel and leave the page alone.
      const r = this.getBoundingClientRect(), q = p.getBoundingClientRect(), y = r.top - q.top;
      if (!nearest || y < p.scrollTop || y + r.height > p.scrollTop + q.height) p.scrollTop = y;
      return;
    }
    const r = this.getBoundingClientRect();
    if (!nearest || r.top < 0 || r.bottom > global.innerHeight) h('scrollTo', r.top + global.scrollY);
  }
  scrollTo(x, y) { this.scrollTop = typeof x === 'object' ? x.top || 0 : y; } scrollBy(x, y) { this.scrollTop += typeof x === 'object' ? x.top || 0 : y; } scroll(x, y) { this.scrollTo(x, y); }
  animate() { return { finished: Promise.resolve(), cancel() {}, play() {}, pause() {}, finish() {}, addEventListener() {}, onfinish: null }; }
  getAnimations() { return []; }
  attachShadow(o) { const r = wrap(h('attachShadow', id(this))); if (r.firstChild) r.textContent = ''; def(r, { _mode: (o && o.mode) || 'open' }); return r; }
  get shadowRoot() { const r = wrap(h('shadow', id(this))); return r && r.mode === 'open' ? r : null; }
  attachInternals() { const el = this; return { get shadowRoot() { return wrap(h('shadow', id(el))); }, get form() { return el.closest('form'); }, states: new Set(), setFormValue() {}, setValidity() {}, checkValidity: () => true, reportValidity: () => true, validity: { valid: true }, validationMessage: '', labels: [] }; }
  setPointerCapture() {} releasePointerCapture() {} hasPointerCapture() { return false; } requestFullscreen() { return Promise.reject(new TypeError('Not supported')); }
}
Element.prototype.matches && (Element.prototype.webkitMatchesSelector = Element.prototype.msMatchesSelector = Element.prototype.matches);
Object.assign(Element.prototype, {});
def(Element.prototype, parentMixin); def(Element.prototype, childMixin);
Object.defineProperties(Element.prototype, parentGetters); Object.defineProperties(Element.prototype, siblingGetters);

class CharacterData extends Node { get data() { return this.textContent; } set data(v) { this.textContent = v; } get length() { return this.data.length; } appendData(s) { this.data += s; } substringData(a, n) { return this.data.substr(a, n); } deleteData(a, n) { this.replaceData(a, n, ''); } insertData(a, s) { this.replaceData(a, 0, s); } replaceData(a, n, s) { const d = this.data; this.data = d.slice(0, a) + s + d.slice(a + n); } }
def(CharacterData.prototype, childMixin); Object.defineProperties(CharacterData.prototype, siblingGetters);
class Text extends CharacterData { constructor(t) { super(); if (!ids.has(this)) return document.createTextNode(t === undefined ? '' : t); } get wholeText() { return this.data; } splitText(i) { const d = this.data, n = document.createTextNode(d.slice(i)); this.data = d.slice(0, i); if (this.parentNode) this.parentNode.insertBefore(n, this.nextSibling); return n; } }
class Comment extends CharacterData {}
class DocumentType extends Node { get name() { return 'html'; } }
class DocumentFragment extends Node { constructor() { super(); if (!ids.has(this)) return document.createDocumentFragment(); } getElementById(i) { return this.querySelector('#' + CSS.escape(i)); } }
def(DocumentFragment.prototype, parentMixin); Object.defineProperties(DocumentFragment.prototype, parentGetters);

class HTMLElement extends Element {
  constructor() { const p = pending; if (p === null) { const n = registryNames.get(new.target); if (!n) throw new TypeError('Illegal constructor'); pending = h('create', n); } super(); }
  get style() { const c = cacheOf(this); return c.style || (c.style = styleProxy(this)); } set style(v) { this.setAttribute('style', v); }
  get dataset() {
    const el = this, key = k => 'data-' + k.replace(/[A-Z]/g, m => '-' + m.toLowerCase());
    return new Proxy({}, {
      get: (_, k) => { if (typeof k !== 'string') return undefined; const v = el.getAttribute(key(k)); return v === null ? undefined : v; },
      set: (_, k, v) => { el.setAttribute(key(k), v); return true; }, has: (_, k) => typeof k === 'string' && el.hasAttribute(key(k)), deleteProperty: (_, k) => { el.removeAttribute(key(k)); return true; },
      ownKeys: () => el.getAttributeNames().filter(n => n.startsWith('data-')).map(n => n.slice(5).replace(/-([a-z])/g, (_, c) => c.toUpperCase())),
      getOwnPropertyDescriptor: (_, k) => { const v = el.getAttribute(key(k)); return v === null ? undefined : { value: v, enumerable: true, configurable: true, writable: true }; },
    });
  }
  get innerText() { return h('innerText', id(this)); } set innerText(v) { this.textContent = v; }
  get outerText() { return this.innerText; }
  get isContentEditable() { return false; }
  get tabIndex() { const t = this.getAttribute('tabindex'); return t === null ? (/^(a|button|input|select|textarea)$/.test(this.localName) ? 0 : -1) : parseInt(t) || 0; } set tabIndex(v) { this.setAttribute('tabindex', v); }
  get popover() { return this.getAttribute('popover'); } set popover(v) { if (v === null) this.removeAttribute('popover'); else this.setAttribute('popover', v); }
  _pop(on) { const o = { oldState: on ? 'closed' : 'open', newState: on ? 'open' : 'closed' }, ev = t => Object.assign(new Event(t, { cancelable: on && t === 'beforetoggle' }), o); if (h('popoverOpen', id(this)) === on || !dispatch(this, ev('beforetoggle'))) return; h('popover', id(this), on); Promise.resolve().then(() => dispatch(this, ev('toggle'))); }
  showPopover() { this._pop(true); } hidePopover() { this._pop(false); } togglePopover(f) { const on = f === undefined ? !h('popoverOpen', id(this)) : !!f; this._pop(on); return on; }
  click() { if (this.disabled) return; if (dispatch(this, new MouseEvent('click', { bubbles: true, cancelable: true }))) h('activate', id(this)); }
  focus() { h('focus', id(this)); } blur() { h('blur', id(this)); }
}
const reflect = (C, strs, bools, nums) => {
  for (const s of strs || []) { const [p, a] = s.split(':'); Object.defineProperty(C.prototype, p, { get() { return this.getAttribute(a || p.toLowerCase()) || ''; }, set(v) { this.setAttribute(a || p.toLowerCase(), v); }, configurable: true }); }
  for (const s of bools || []) { const [p, a] = s.split(':'); Object.defineProperty(C.prototype, p, { get() { return this.hasAttribute(a || p.toLowerCase()); }, set(v) { this.toggleAttribute(a || p.toLowerCase(), !!v); }, configurable: true }); }
  for (const p of nums || []) Object.defineProperty(C.prototype, p, { get() { return parseInt(this.getAttribute(p.toLowerCase())) || 0; }, set(v) { this.setAttribute(p.toLowerCase(), v); }, configurable: true });
};
const urls = (C, ...ps) => { for (const p of ps) Object.defineProperty(C.prototype, p, { get() { const v = this.getAttribute(p); return v === null ? '' : h('resolve', v) || v; }, set(v) { this.setAttribute(p, v); }, configurable: true }); };
reflect(HTMLElement, ['title', 'lang', 'dir', 'accessKey', 'role', 'ariaLabel:aria-label', 'ariaExpanded:aria-expanded', 'ariaHidden:aria-hidden', 'nonce', 'inputMode'], ['hidden', 'inert', 'autofocus']);
const classes = { HTMLElement };
const html = (name, tags, setup, Base) => { const C = { [name]: class extends (Base || HTMLElement) {} }[name]; classes[name] = C; for (const t of tags.split(' ')) if (t) byTag[t] = C; if (setup) setup(C); return C; };
const byTag = Object.create(null);
const HTMLMediaElement = html('HTMLMediaElement', '', C => { urls(C, 'src'); reflect(C, ['preload'], ['autoplay', 'loop', 'muted', 'controls']); def(C.prototype, { play() { return Promise.reject(new DOMException('Media playback is not supported.', 'NotSupportedError')); }, pause() {}, load() {}, canPlayType() { return ''; }, paused: true, currentTime: 0, duration: NaN, volume: 1, readyState: 0 }); });
html('HTMLVideoElement', 'video', C => { urls(C, 'poster'); reflect(C, [], [], ['width', 'height']); }, HTMLMediaElement); html('HTMLAudioElement', 'audio', null, HTMLMediaElement);
html('HTMLDivElement', 'div'); html('HTMLSpanElement', 'span'); html('HTMLParagraphElement', 'p'); html('HTMLHeadingElement', 'h1 h2 h3 h4 h5 h6'); html('HTMLUListElement', 'ul'); html('HTMLOListElement', 'ol'); html('HTMLLIElement', 'li');
html('HTMLBodyElement', 'body'); html('HTMLHeadElement', 'head'); html('HTMLHtmlElement', 'html'); html('HTMLBRElement', 'br'); html('HTMLHRElement', 'hr'); html('HTMLPreElement', 'pre'); html('HTMLUnknownElement', '');
html('HTMLMetaElement', 'meta', C => reflect(C, ['name', 'content', 'httpEquiv:http-equiv'])); html('HTMLTitleElement', 'title', C => Object.defineProperty(C.prototype, 'text', { get() { return this.textContent; }, set(v) { this.textContent = v; } }));
html('HTMLDialogElement', 'dialog', C => { reflect(C, [], ['open']); def(C.prototype, { returnValue: '', show() { this.open = true; }, showModal() { this.open = true; }, close(v) { if (!this.open) return; this.open = false; if (v !== undefined) this.returnValue = v; dispatch(this, new Event('close')); } }); });
html('HTMLDetailsElement', 'details', C => reflect(C, [], ['open'])); html('HTMLStyleElement', 'style', C => { reflect(C, ['media', 'type']); Object.defineProperty(C.prototype, 'sheet', { get() { return sheetOf(this); } }); });
html('HTMLLinkElement', 'link', C => { reflect(C, ['rel', 'type', 'media', 'as', 'crossOrigin', 'integrity', 'sizes'], ['disabled']); urls(C, 'href'); Object.defineProperty(C.prototype, 'relList', { get() { return new DOMTokenList(this, 'rel'); } }); Object.defineProperty(C.prototype, 'sheet', { get() { return null; } }); });
html('HTMLScriptElement', 'script', C => { reflect(C, ['type', 'charset', 'crossOrigin', 'integrity'], ['async', 'defer', 'noModule']); urls(C, 'src'); Object.defineProperty(C.prototype, 'text', { get() { return this.textContent; }, set(v) { this.textContent = v; } }); });
html('HTMLImageElement', 'img', C => {
  reflect(C, ['alt', 'srcset', 'sizes', 'loading', 'decoding', 'crossOrigin', 'useMap', 'referrerPolicy'], ['isMap']); urls(C, 'src');
  const size = i => ({ get() { return h('imageSize', id(this))[i]; }, configurable: true });
  Object.defineProperties(C.prototype, { naturalWidth: size(0), naturalHeight: size(1), complete: { get() { return !this.hasAttribute('src') || h('imageSize', id(this))[2]; } }, currentSrc: { get() { return this.src; } }, x: { get() { return this.offsetLeft; } }, y: { get() { return this.offsetTop; } },
    width: { get() { return this.offsetWidth || parseInt(this.getAttribute('width')) || 0; }, set(v) { this.setAttribute('width', v); } }, height: { get() { return this.offsetHeight || parseInt(this.getAttribute('height')) || 0; }, set(v) { this.setAttribute('height', v); } } });
  def(C.prototype, { decode() { return Promise.resolve(); } });
});
const linkParts = C => { urls(C, 'href'); for (const p of ['protocol', 'host', 'hostname', 'port', 'pathname', 'search', 'hash', 'origin']) Object.defineProperty(C.prototype, p, { get() { try { return new URL(this.href)[p]; } catch (_) { return ''; } }, set(v) { try { const u = new URL(this.href); u[p] = v; this.href = u.href; } catch (_) {} } }); def(C.prototype, { toString() { return this.href; } }); };
html('HTMLAnchorElement', 'a', C => { reflect(C, ['target', 'rel', 'download', 'type', 'hreflang']); linkParts(C); Object.defineProperty(C.prototype, 'text', { get() { return this.textContent; } }); }); html('HTMLAreaElement', 'area', linkParts);
html('HTMLIFrameElement', 'iframe', C => { reflect(C, ['name', 'sandbox', 'allow', 'width', 'height']); urls(C, 'src'); def(C.prototype, { contentWindow: null, contentDocument: null }); });
html('HTMLTemplateElement', 'template', C => Object.defineProperty(C.prototype, 'content', { get() { const c = cacheOf(this); if (!c.content) { c.content = document.createDocumentFragment(); for (const n of this.childNodes) c.content.appendChild(n); } return c.content; } }));
html('HTMLSlotElement', 'slot', C => { reflect(C, ['name']); def(C.prototype, { assignedNodes(o) { const a = list(h('assigned', id(this))); return a.length || !(o && o.flatten) ? a : this.childNodes; }, assignedElements(o) { return this.assignedNodes(o).filter(n => n.nodeType === 1); }, assign() {} }); });
html('HTMLCanvasElement', 'canvas', C => { reflect(C, [], [], ['width', 'height']); def(C.prototype, { getContext() { return null; }, toDataURL() { return 'data:,'; } }); });
html('HTMLTableElement', 'table', C => { Object.defineProperties(C.prototype, { rows: { get() { return this.querySelectorAll('tr'); } }, tBodies: { get() { return this.querySelectorAll('tbody'); } }, tHead: { get() { return this.querySelector('thead'); } } }); def(C.prototype, { insertRow(i) { const b = this.querySelector('tbody') || this.appendChild(document.createElement('tbody')), r = document.createElement('tr'); b.insertBefore(r, i === undefined || i < 0 ? null : b.children[i] || null); return r; }, deleteRow(i) { const r = this.rows; (r[i < 0 ? r.length - 1 : i]).remove(); } }); });
html('HTMLTableSectionElement', 'tbody thead tfoot', C => Object.defineProperty(C.prototype, 'rows', { get() { return this.querySelectorAll('tr'); } }));
html('HTMLTableRowElement', 'tr', C => { Object.defineProperties(C.prototype, { cells: { get() { return this.children; } }, rowIndex: { get() { const t = this.closest('table'); return t ? t.rows.indexOf(this) : -1; } } }); def(C.prototype, { insertCell(i) { const c = document.createElement('td'); this.insertBefore(c, i === undefined || i < 0 ? null : this.children[i] || null); return c; } }); });
html('HTMLTableCellElement', 'td th', C => { reflect(C, [], [], ['colSpan', 'rowSpan']); Object.defineProperty(C.prototype, 'cellIndex', { get() { return this.parentNode ? this.parentNode.children.indexOf(this) : -1; } }); });

// ---- Forms ----
const formOf = { get() { const f = this.getAttribute('form'); return f ? document.getElementById(f) : this.closest('form'); }, configurable: true };
const validity = C => { def(C.prototype, { checkValidity() { return !(this.required && !this.disabled && !(this.type === 'checkbox' || this.type === 'radio' ? this.checked : this.value)); }, reportValidity() { return this.checkValidity(); }, setCustomValidity() {}, validationMessage: '' }); Object.defineProperties(C.prototype, { validity: { get() { const v = this.checkValidity(); return { valid: v, valueMissing: !v }; } }, form: formOf, labels: { get() { return this.id ? document.querySelectorAll(`label[for="${this.id}"]`) : list([]); } } }); };
const value = { get() { return h('value', id(this)); }, set(v) { h('setValue', id(this), v === null ? '' : String(v)); }, configurable: true };
const selection = C => def(C.prototype, { select() { this.focus(); }, setSelectionRange() {}, selectionStart: 0, selectionEnd: 0, setRangeText(t) { this.value = t; } });
html('HTMLInputElement', 'input', C => {
  reflect(C, ['name', 'placeholder', 'accept', 'autocomplete', 'pattern', 'min', 'max', 'step', 'alt', 'defaultValue:value', 'formAction'], ['disabled', 'readOnly', 'required', 'multiple', 'defaultChecked:checked'], ['maxLength', 'size']); urls(C, 'src'); validity(C); selection(C);
  Object.defineProperties(C.prototype, { value, type: { get() { return (this.getAttribute('type') || 'text').toLowerCase(); }, set(v) { this.setAttribute('type', v); } }, checked: { get() { return h('checked', id(this)); }, set(v) { h('setChecked', id(this), !!v); } }, valueAsNumber: { get() { return parseFloat(this.value); }, set(v) { this.value = v; } }, files: { get() { return []; } }, list: { get() { return null; } } });
});
html('HTMLTextAreaElement', 'textarea', C => { reflect(C, ['name', 'placeholder'], ['disabled', 'readOnly', 'required'], ['rows', 'cols', 'maxLength']); validity(C); selection(C); Object.defineProperties(C.prototype, { value, type: { get() { return 'textarea'; } }, defaultValue: { get() { return this.textContent; }, set(v) { this.textContent = v; } } }); });
html('HTMLButtonElement', 'button', C => { reflect(C, ['name', 'value'], ['disabled']); validity(C); Object.defineProperty(C.prototype, 'type', { get() { return (this.getAttribute('type') || 'submit').toLowerCase(); }, set(v) { this.setAttribute('type', v); } }); });
html('HTMLOptionElement', 'option', C => { reflect(C, [], ['disabled', 'defaultSelected:selected']); Object.defineProperties(C.prototype, { value: { get() { return h('value', id(this)); }, set(v) { this.setAttribute('value', v); } }, text: { get() { return this.textContent.trim(); }, set(v) { this.textContent = v; } }, label: { get() { return this.getAttribute('label') || this.text; } }, index: { get() { const s = this.closest('select'); return s ? s.options.indexOf(this) : 0; } }, selected: { get() { const s = this.closest('select'); return !!s && s.options[s.selectedIndex] === this; }, set(v) { const s = this.closest('select'); if (s && v) s.selectedIndex = this.index; } } }); });
html('HTMLSelectElement', 'select', C => {
  reflect(C, ['name'], ['disabled', 'required', 'multiple'], ['size']); validity(C);
  Object.defineProperties(C.prototype, { options: { get() { const o = this.querySelectorAll('option'); o.add = x => this.add(x); return o; } }, length: { get() { return this.options.length; } }, type: { get() { return 'select-one'; } }, selectedIndex: { get() { return h('selected', id(this)); }, set(v) { h('select', id(this), +v); } }, selectedOptions: { get() { const o = this.options[this.selectedIndex]; return o ? [o] : []; } },
    value: { get() { return h('value', id(this)); }, set(v) { h('select', id(this), this.options.findIndex(o => o.value === String(v))); } } });
  def(C.prototype, { add(o, b) { this.insertBefore(o, b instanceof Node ? b : null); }, item(i) { return this.options[i] || null; } });
});
html('HTMLLabelElement', 'label', C => { reflect(C, ['htmlFor:for']); Object.defineProperty(C.prototype, 'control', { get() { return this.htmlFor ? document.getElementById(this.htmlFor) : this.querySelector('input,select,textarea,button'); } }); });
html('HTMLFieldSetElement', 'fieldset', C => reflect(C, ['name'], ['disabled']));
html('HTMLFormElement', 'form', C => {
  reflect(C, ['name', 'target', 'enctype', 'acceptCharset:accept-charset', 'autocomplete'], ['noValidate']);
  Object.defineProperties(C.prototype, { action: { get() { return h('resolve', this.getAttribute('action') || '') || ''; }, set(v) { this.setAttribute('action', v); } }, method: { get() { return (this.getAttribute('method') || 'get').toLowerCase(); }, set(v) { this.setAttribute('method', v); } }, elements: { get() { const l = this.querySelectorAll('input,select,textarea,button,fieldset'); for (const e of l.slice()) { const n = e.name || e.id; if (n && !(n in l)) l[n] = e; } return l; } }, length: { get() { return this.elements.length; } } });
  def(C.prototype, { submit() { h('submit', id(this), -1); }, requestSubmit(b) { if (dispatch(this, new SubmitEvent('submit', { bubbles: true, cancelable: true, submitter: b || null }))) h('submit', id(this), b ? id(b) : -1); }, reset() { if (dispatch(this, new Event('reset', { bubbles: true, cancelable: true }))) h('reset', id(this)); }, checkValidity() { return this.elements.every(e => !e.checkValidity || e.checkValidity()); }, reportValidity() { return this.checkValidity(); } });
});
class SVGElement extends Element { get _svg() { return true; } get style() { const c = cacheOf(this); return c.style || (c.style = styleProxy(this)); } get ownerSVGElement() { return this.closest('svg'); } getBBox() { const r = this.getBoundingClientRect(); return { x: 0, y: 0, width: r.width, height: r.height }; } focus() {} blur() {} }
Object.defineProperty(SVGElement.prototype, 'dataset', Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'dataset'));
const svgTags = new Set('svg g path circle rect line polyline polygon ellipse text tspan defs use symbol lineargradient radialgradient stop clippath mask pattern filter'.split(' '));

// ---- Modules ----
// Only full addresses of already fetched modules reach the engine's own import().
const nativeImport = u => import(u), importing = new Map(); let nextImport = 1;
const importHook = base => spec => new Promise((ok, no) => { const i = nextImport++; spec = String(spec); importing.set(i, [ok, no]); h('import', i, base, spec); });

// ---- Shadow DOM and constructed stylesheets ----
class ShadowRoot extends DocumentFragment {
  get host() { return wrap(h('host', id(this))); } get mode() { return this._mode || 'open'; }
  get activeElement() { const a = wrap(h('active')); return a && a.getRootNode() === this ? a : null; } get styleSheets() { return this.querySelectorAll('style').map(sheetOf); }
  elementFromPoint(x, y) { const n = wrap(h('fromPoint', x, y)); return n && n.getRootNode() === this ? n : this.host; } elementsFromPoint(x, y) { const n = this.elementFromPoint(x, y); return n ? [n] : []; }
  getSelection() { return getSelection(); }
}
Object.defineProperty(ShadowRoot.prototype, 'innerHTML', Object.getOwnPropertyDescriptor(Element.prototype, 'innerHTML'));
class CSSStyleSheet {
  constructor() { def(this, { _t: '', _n: -1, _roots: new Set() }); this.disabled = false; this.ownerNode = null; }
  replaceSync(t) { this._t = String(t); this._n = -1; for (const r of this._roots) adopt(r); } replace(t) { this.replaceSync(t); return Promise.resolve(this); }
  insertRule(r) { this.replaceSync(this._t + '\n' + r); return 0; } deleteRule() {} get cssRules() { return []; } get rules() { return []; }
}
const adoptions = new WeakMap();
const adopt = r => h('adopt', id(r), (adoptions.get(r) || []).filter(s => !s.disabled).map(s => s._n < 0 ? (s._n = h('sheet', s._t)) : s._n));
// Pages both assign this list and push to it.
const adopted = { get() { let l = adoptions.get(this); if (!l) adoptions.set(this, l = []); return new Proxy(l, { set: (t, k, v) => { t[k] = v; if (v instanceof CSSStyleSheet) v._roots.add(this); adopt(this); return true; } }); }, set(v) { const l = [...v]; adoptions.set(this, l); l.forEach(s => s._roots.add(this)); adopt(this); }, configurable: true };
const slotChanged = s => Promise.resolve().then(() => { if (s.isConnected) dispatch(s, new Event('slotchange', { bubbles: true })); });

// ---- Custom elements ----
const registry = new Map(), registryNames = new Map(), waiting = new Map();
const customElements = {
  define(name, C) {
    if (registry.has(name)) throw new DOMException(`'${name}' is already defined`, 'NotSupportedError');
    registry.set(name, C); registryNames.set(C, name);
    for (const i of h('composed', 0, name)) { const n = upgrade(i, C); if (n) connected(n); }
    const w = waiting.get(name); if (w) w.forEach(f => f(C));
  },
  get: n => registry.get(n), getName: c => registryNames.get(c) || null, upgrade() {},
  whenDefined: n => registry.has(n) ? Promise.resolve(registry.get(n)) : new Promise(r => { waiting.set(n, (waiting.get(n) || []).concat(r)); }),
};
function upgrade(i, C) {
  const old = wrappers.get(i); if (old instanceof C) return old;
  wrappers.delete(i); pending = i;
  try { const n = new C(); for (const a of C.observedAttributes || []) { const v = n.getAttribute(a); if (v !== null && n.attributeChangedCallback) n.attributeChangedCallback(a, null, v); } return n; }
  catch (e) { report(e); if (!wrappers.has(i)) { pending = null; make(i, HTMLElement); } return null; } finally { pending = null; }
}
function each(n, f) { if (n.nodeType !== 11) f(n); for (const c of h('composed', id(n), '*')) f(wrap(c)); }
// Elements whose connectedCallback has run, so that overlapping insertions report each one once.
const live = new WeakSet();
const join = x => { if (x.connectedCallback && !live.has(x)) { live.add(x); try { x.connectedCallback(); } catch (e) { report(e); } } };
function connected(n, childrenOnly) {
  if (n.nodeType === 1 && n.localName === 'script' && !childrenOnly) h('script', id(n));
  else if (n.nodeType !== 3 && !childrenOnly) for (const s of h('byTag', id(n), 'script')) h('script', s);
  const host = n.parentNode;
  if (host && host.nodeType === 1 && n.nodeType !== 8 && n.assignedSlot) slotChanged(n.assignedSlot);
  if (registry.size && n.isConnected) for (const s of h('byTag', id(n), 'slot')) if (wrap(s).getRootNode() instanceof ShadowRoot) slotChanged(wrap(s));
  if (registry.size && n.isConnected) each(n, x => { if (x !== n || !childrenOnly) join(x); });
}
function disconnected(n) { if (registry.size) each(n, x => { live.delete(x); if (x.disconnectedCallback) try { x.disconnectedCallback(); } catch (e) { report(e); } }); }

function make(i, C) { const n = Object.create(C.prototype); ids.set(n, i); wrappers.set(i, n); return n; }
function wrap(i) {
  if (i === null || i === undefined || i < 0) return null;
  const w = wrappers.get(i); if (w) return w;
  switch (h('type', i)) {
    case 3: return make(i, Text); case 8: return make(i, Comment); case 9: return make(i, Document); case 10: return make(i, DocumentType); case 11: return make(i, h('host', i) === null ? DocumentFragment : ShadowRoot);
    default: { const t = h('tag', i); if (registry.has(t)) return upgrade(i, registry.get(t)) || wrappers.get(i); return make(i, byTag[t] || (svgTags.has(t) ? SVGElement : HTMLElement)); }
  }
}

// ---- Traversal ----
class TreeWalker {
  constructor(root, what, filter) { this.root = root; this.whatToShow = what === undefined || what === null ? 0xffffffff : what >>> 0; this.filter = filter || null; this.currentNode = root; }
  // 1 accepts, 2 rejects the whole subtree, 3 skips just this node.
  _test(n) { if (!((this.whatToShow >>> (n.nodeType - 1)) & 1)) return 3; const f = this.filter; return !f ? 1 : typeof f === 'function' ? f(n) : f.acceptNode(n); }
  nextNode() {
    let n = this.currentNode, r = 1;
    for (;;) {
      let c;
      while (r !== 2 && (c = n.firstChild)) { n = c; r = this._test(n); if (r === 1) return this.currentNode = n; }
      let t = n; c = null;
      while (t && t !== this.root && !(c = t.nextSibling)) t = t.parentNode;
      if (!c) return null;
      n = c; r = this._test(n); if (r === 1) return this.currentNode = n;
    }
  }
  previousNode() {
    let n = this.currentNode;
    while (n && n !== this.root) {
      let s = n.previousSibling;
      if (s) { n = s; let r = this._test(n), c; while (r !== 2 && (c = n.lastChild)) { n = c; r = this._test(n); } if (r === 1) return this.currentNode = n; continue; }
      n = n.parentNode;
      if (n && this._test(n) === 1) return this.currentNode = n;
    }
    return null;
  }
  parentNode() { let n = this.currentNode; while (n && n !== this.root) { n = n.parentNode; if (n && this._test(n) === 1) return this.currentNode = n; } return null; }
  _child(first) { const go = n => { for (let c = first ? n.firstChild : n.lastChild; c; c = first ? c.nextSibling : c.previousSibling) { const r = this._test(c); if (r === 1) return c; if (r === 3) { const d = go(c); if (d) return d; } } return null; }; const n = go(this.currentNode); if (n) this.currentNode = n; return n; }
  firstChild() { return this._child(true); } lastChild() { return this._child(false); }
  _side(k) { let n = this.currentNode; if (n === this.root) return null; while ((n = n[k])) if (this._test(n) === 1) return this.currentNode = n; return null; }
  nextSibling() { return this._side('nextSibling'); } previousSibling() { return this._side('previousSibling'); }
}
class NodeIterator {
  constructor(root, what, filter) { const w = new TreeWalker(root, what, filter); def(this, { _w: w, _s: false }); this.root = root; }
  nextNode() { if (!this._s) { this._s = true; if (this._w._test(this.root) === 1) return this.root; } return this._w.nextNode(); } previousNode() { return this._w.previousNode(); } detach() {}
}

// ---- Document ----
class Document extends Node {
  get documentElement() { return wrap(h('byTag', 0, 'html')[0]); } get head() { return wrap(h('byTag', 0, 'head')[0]); }
  get body() { return wrap(h('byTag', 0, 'body')[0]); } set body(v) { this.body.replaceWith(v); }
  get title() { const t = this.querySelector('title'); return t ? t.textContent.trim() : ''; } set title(v) { let t = this.querySelector('title'); if (!t) t = this.head.appendChild(this.createElement('title')); t.textContent = v; }
  createElement(t) { t = String(t).toLowerCase(); if (!/^[a-z][^\s>\/]*$/.test(t)) throw new DOMException('Invalid tag name', 'InvalidCharacterError'); return wrap(h('create', t)); }
  createElementNS(ns, t) { return wrap(h('create', String(t).replace(/^.*:/, '').toLowerCase())); }
  createTextNode(t) { return wrap(h('createText', String(t))); } createComment(t) { return wrap(h('createComment', String(t))); } createDocumentFragment() { return wrap(h('fragment', '')); }
  createEvent(t) { const C = { CustomEvent, MouseEvent, MouseEvents: MouseEvent, KeyboardEvent, UIEvent }[t] || Event; return new C(''); }
  createRange() { return { setStart() {}, setEnd() {}, selectNodeContents() {}, collapse() {}, getBoundingClientRect: () => new DOMRect(0, 0, 0, 0), getClientRects: () => [], createContextualFragment: s => wrap(h('fragment', String(s))), commonAncestorContainer: document.body }; }
createTreeWalker(root, what, filter) { return new TreeWalker(root, what, filter); } createNodeIterator(root, what, filter) { return new NodeIterator(root, what, filter); }
  getElementById(i) { return wrap(h('byId', String(i))); } getElementsByName(n) { return this.querySelectorAll(`[name="${String(n).replace(/"/g, '\\"')}"]`); }
  importNode(n, d) { return n.cloneNode(d); } adoptNode(n) { if (n.parentNode) n.remove(); return n; }
  get cookie() { return h('cookie'); } set cookie(v) { h('setCookie', String(v)); }
  get URL() { return location.href; } get documentURI() { return location.href; } get baseURI() { return h('resolve', '') || location.href; } get domain() { return location.hostname; } get location() { return location; } set location(v) { location.href = v; }
  get forms() { return this.getElementsByTagName('form'); } get images() { return this.getElementsByTagName('img'); } get links() { return this.querySelectorAll('a[href],area[href]'); } get scripts() { return this.getElementsByTagName('script'); } get styleSheets() { return this.querySelectorAll('style').map(sheetOf); }
  get activeElement() { return wrap(h('active')) || this.body; } hasFocus() { return true; } get scrollingElement() { return this.documentElement; }
  write(...s) { h('write', s.join('')); } writeln(...s) { this.write(...s, '\n'); } open() { return this; } close() {}
  elementFromPoint(x, y) { let n = wrap(h('fromPoint', x, y)), r; while (n && (r = n.getRootNode()) instanceof ShadowRoot) n = r.host; return n; } elementsFromPoint(x, y) { const r = []; let n = this.elementFromPoint(x, y); while (n && n.nodeType === 1) { r.push(n); n = n.parentNode; } return r; }
  get implementation() { return { hasFeature: () => true, createHTMLDocument: () => new DOMParser().parseFromString('', 'text/html') }; } execCommand() { return false; } getSelection() { return getSelection(); }
  get doctype() { return this.childNodes.find(n => n.nodeType === 10) || null; } get compatMode() { return h('quirks') ? 'BackCompat' : 'CSS1Compat'; }
}
Object.defineProperty(Document.prototype, 'adoptedStyleSheets', adopted); Object.defineProperty(ShadowRoot.prototype, 'adoptedStyleSheets', adopted);
def(Document.prototype, parentMixin); Object.defineProperties(Document.prototype, parentGetters);
Object.assign(Document.prototype, { readyState: 'loading', characterSet: 'UTF-8', charset: 'UTF-8', contentType: 'text/html', referrer: '', hidden: false, visibilityState: 'visible', currentScript: null, designMode: 'off', fullscreenElement: null, defaultView: global, fonts: { ready: Promise.resolve(), load: () => Promise.resolve([]), check: () => true, addEventListener() {}, add() {} } });
const document = make(0, Document);
const sheetOf = el => ({ ownerNode: el, cssRules: [], disabled: false, insertRule(r) { el.appendChild(document.createTextNode('\n' + r)); return 0; }, deleteRule() {}, addRule(s, r) { this.insertRule(`${s}{${r}}`); } });
class DOMParser { parseFromString(s) { const root = wrap(h('fragment', String(s))), q = t => root.querySelector(t); def(root, { createElement: t => document.createElement(t), getElementsByTagName: t => root.querySelectorAll(t) }); Object.defineProperties(root, { body: { get: () => q('body') || root }, head: { get: () => q('head') || root }, documentElement: { get: () => q('html') || root }, title: { get: () => (q('title') || { textContent: '' }).textContent } }); return root; } }
class XMLSerializer { serializeToString(n) { return n.outerHTML || n.innerHTML || n.textContent; } }
class DOMRect { constructor(x, y, w, t) { this.x = x || 0; this.y = y || 0; this.width = w || 0; this.height = t || 0; } get left() { return this.x; } get top() { return this.y; } get right() { return this.x + this.width; } get bottom() { return this.y + this.height; } toJSON() { return { x: this.x, y: this.y, width: this.width, height: this.height, top: this.top, left: this.left, right: this.right, bottom: this.bottom }; } }

// ---- Observers ----
const observers = [];
class MutationObserver {
  constructor(f) { def(this, { _f: f, _t: [], _q: [] }); }
  observe(t, o) { this._t.push([t, o || {}]); if (!observers.includes(this)) observers.push(this); }
  disconnect() { this._t.length = 0; this._q.length = 0; const i = observers.indexOf(this); if (i >= 0) observers.splice(i, 1); }
  takeRecords() { return this._q.splice(0); }
}
function record(target, r) {
  r = Object.assign({ target, addedNodes: list([]), removedNodes: list([]), attributeName: null, oldValue: null, previousSibling: null, nextSibling: null }, r);
  for (const o of observers) if (o._t.some(([t, p]) => (r.type === 'attributes' ? (p.attributes || p.attributeFilter || p.attributeOldValue) && (!p.attributeFilter || p.attributeFilter.includes(r.attributeName)) : p.childList) && (t === target || (p.subtree && t.contains(target))))) {
    if (!o._q.length) Promise.resolve().then(() => { const q = o.takeRecords(); if (q.length) try { o._f(q, o); } catch (e) { report(e); } });
    o._q.push(r);
  }
}
// Everything counts as visible, so lazily loaded content appears.
class IntersectionObserver {
  constructor(f) { def(this, { _f: f }); this.root = null; this.rootMargin = '0px'; this.thresholds = [0]; }
  observe(t) { setTimeout(() => { const r = t.getBoundingClientRect(); this._f([{ target: t, isIntersecting: true, intersectionRatio: 1, boundingClientRect: r, intersectionRect: r, rootBounds: null, time: performance.now() }], this); }, 0); }
  unobserve() {} disconnect() {} takeRecords() { return []; }
}
class ResizeObserver { constructor(f) { def(this, { _f: f }); } observe(t) { setTimeout(() => { const r = t.getBoundingClientRect(), b = [{ inlineSize: r.width, blockSize: r.height }]; this._f([{ target: t, contentRect: r, borderBoxSize: b, contentBoxSize: b }], this); }, 0); } unobserve() {} disconnect() {} }
class PerformanceObserver { observe() {} disconnect() {} takeRecords() { return []; } }
PerformanceObserver.supportedEntryTypes = [];

// ---- Timers ----
const timers = new Map(); let nextTimer = 1, rafs = [];
const addTimer = (f, ms, args, repeat) => { const i = nextTimer++; ms = Math.max(+ms || 0, repeat ? 4 : 0); timers.set(i, { at: h('now') + ms, f, args, every: repeat ? ms : null, seq: i }); return i; };
const setTimeout = (f, ms, ...a) => addTimer(f, ms, a, false), setInterval = (f, ms, ...a) => addTimer(f, ms, a, true), clearTimeout = i => { timers.delete(i); };
const requestAnimationFrame = f => { const i = nextTimer++; rafs.push([i, f]); return i; }, cancelAnimationFrame = i => { rafs = rafs.filter(r => r[0] !== i); };
function tick() {
  const now = h('now'), due = [...timers].filter(([, t]) => t.at <= now).sort((a, b) => a[1].at - b[1].at || a[1].seq - b[1].seq);
  for (const [i, t] of due) { if (timers.get(i) !== t) continue; if (t.every === null) timers.delete(i); else t.at = now + t.every; try { typeof t.f === 'function' ? t.f.apply(global, t.args) : (0, eval)(String(t.f)); } catch (e) { report(e); } }
  const r = rafs; rafs = []; for (const [, f] of r) try { f(now); } catch (e) { report(e); }
  return nextDue();
}
// Milliseconds timestamp of the next timer, or -1 when idle.
function nextDue() { if (rafs.length) return h('now') + 16; let m = -1; for (const t of timers.values()) if (m < 0 || t.at < m) m = t.at; return m; }

// ---- URLs ----
const enc = s => encodeURIComponent(s).replace(/%20/g, '+').replace(/[!'()~]/g, c => '%' + c.charCodeAt(0).toString(16).toUpperCase()), dec = s => { s = s.replace(/\+/g, ' '); try { return decodeURIComponent(s); } catch (_) { return s; } };
class URLSearchParams {
  constructor(i) { let l = []; if (typeof i === 'string') l = i.replace(/^\?/, '').split('&').filter(Boolean).map(p => { const k = p.indexOf('='); return k < 0 ? [dec(p), ''] : [dec(p.slice(0, k)), dec(p.slice(k + 1))]; }); else if (i && typeof i[Symbol.iterator] === 'function') l = [...i].map(([a, b]) => [String(a), String(b)]); else if (i) l = Object.entries(i).map(([a, b]) => [a, String(b)]); def(this, { _l: l, _u: null }); }
  _ch() { if (this._u) this._u.search = this.toString(); }
  get(k) { const e = this._l.find(e => e[0] === k); return e ? e[1] : null; } getAll(k) { return this._l.filter(e => e[0] === k).map(e => e[1]); } has(k) { return this._l.some(e => e[0] === k); }
  append(k, v) { this._l.push([String(k), String(v)]); this._ch(); } delete(k) { this._l = this._l.filter(e => e[0] !== k); this._ch(); }
  set(k, v) { const e = this._l.find(e => e[0] === k); if (e) { e[1] = String(v); this._l = this._l.filter(x => x === e || x[0] !== k); this._ch(); } else this.append(k, v); }
  sort() { this._l.sort((a, b) => a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0); this._ch(); } get size() { return this._l.length; }
  forEach(f, t) { for (const [k, v] of this._l) f.call(t, v, k, this); } entries() { return this._l[Symbol.iterator](); } keys() { return this._l.map(e => e[0])[Symbol.iterator](); } values() { return this._l.map(e => e[1])[Symbol.iterator](); } [Symbol.iterator]() { return this.entries(); }
  toString() { return this._l.map(([k, v]) => enc(k) + '=' + enc(v)).join('&'); }
}
const urlKeys = ['href', 'origin', 'protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'hash'];
class URL {
  constructor(u, b) { const p = h('url', String(u), b === undefined ? null : String(b)); if (!p) throw new TypeError('Invalid URL'); def(this, { _p: p, _s: null }); }
  get searchParams() { if (!this._s) { this._s = new URLSearchParams(this.search); this._s._u = this; } return this._s; }
  toString() { return this.href; } toJSON() { return this.href; }
  static canParse(u, b) { return !!h('url', String(u), b === undefined ? null : String(b)); } static createObjectURL() { return 'blob:unsupported'; } static revokeObjectURL() {}
}
urlKeys.forEach((k, i) => Object.defineProperty(URL.prototype, k, { get() { return this._p[i]; }, set(v) { const p = h('urlSet', this._p[0], k, String(v)); if (p) this._p = p; }, enumerable: true, configurable: true }));
const location = {};
urlKeys.forEach((k, i) => Object.defineProperty(location, k, { get: () => h('url', h('href'), null)[i], set: v => { if (k === 'href') h('navigate', String(v), false); else { const p = h('urlSet', h('href'), k, String(v)); if (p) h('navigate', p[0], false); } }, enumerable: true }));
def(location, { assign: u => h('navigate', String(u), false), replace: u => h('navigate', String(u), true), reload: () => h('reload'), toString: () => location.href, ancestorOrigins: [] });
let state = null;
const history = { get length() { return 1; }, get state() { return state; }, scrollRestoration: 'auto', pushState(s, _, u) { state = s; h('pushState', u === undefined || u === null ? '' : String(u), false); }, replaceState(s, _, u) { state = s; h('pushState', u === undefined || u === null ? '' : String(u), true); }, back: () => h('go', -1), forward: () => h('go', 1), go: n => n ? h('go', n) : h('reload') };

// ---- Network ----
class Headers {
  constructor(i) { def(this, { _m: new Map() }); if (i instanceof Headers) i.forEach((v, k) => this.append(k, v)); else if (Array.isArray(i)) i.forEach(([k, v]) => this.append(k, v)); else if (i) for (const k of Object.keys(i)) this.append(k, i[k]); }
  append(k, v) { k = String(k).toLowerCase(); this._m.set(k, this._m.has(k) ? this._m.get(k) + ', ' + v : String(v)); } set(k, v) { this._m.set(String(k).toLowerCase(), String(v)); } get(k) { const v = this._m.get(String(k).toLowerCase()); return v === undefined ? null : v; } has(k) { return this._m.has(String(k).toLowerCase()); } delete(k) { this._m.delete(String(k).toLowerCase()); }
  forEach(f, t) { this._m.forEach((v, k) => f.call(t, v, k, this)); } entries() { return this._m.entries(); } keys() { return this._m.keys(); } values() { return this._m.values(); } [Symbol.iterator]() { return this._m.entries(); }
}
class FormData {
  constructor(f) { def(this, { _l: f ? h('formData', id(f)).map(e => [e[0], e[1]]) : [] }); }
  append(k, v) { this._l.push([String(k), String(v)]); } set(k, v) { this.delete(k); this.append(k, v); } get(k) { const e = this._l.find(e => e[0] === k); return e ? e[1] : null; } getAll(k) { return this._l.filter(e => e[0] === k).map(e => e[1]); } has(k) { return this._l.some(e => e[0] === k); } delete(k) { this._l = this._l.filter(e => e[0] !== k); }
  forEach(f) { this._l.forEach(([k, v]) => f(v, k, this)); } entries() { return this._l[Symbol.iterator](); } keys() { return this._l.map(e => e[0])[Symbol.iterator](); } values() { return this._l.map(e => e[1])[Symbol.iterator](); } [Symbol.iterator]() { return this.entries(); }
}
class Blob { constructor(p, o) { def(this, { _t: (p || []).map(x => x instanceof Blob ? x._t : String(x)).join('') }); this.type = (o && o.type) || ''; } get size() { return utf8(this._t).length; } text() { return Promise.resolve(this._t); } }
const bodyOf = (b, hd) => {
  if (b === undefined || b === null) return null;
  const type = t => { if (!hd.has('content-type')) hd.set('content-type', t); };
  if (b instanceof URLSearchParams) { type('application/x-www-form-urlencoded;charset=UTF-8'); return b.toString(); }
  if (b instanceof FormData) { const m = '----RustiumFormBoundary' + Math.random().toString(36).slice(2); hd.set('content-type', 'multipart/form-data; boundary=' + m); return b._l.map(([k, v]) => `--${m}\r\nContent-Disposition: form-data; name="${k.replace(/"/g, '%22')}"\r\n\r\n${v}\r\n`).join('') + `--${m}--\r\n`; }
  if (b instanceof Blob) { if (b.type) type(b.type); return b._t; }
  type('text/plain;charset=UTF-8'); return ArrayBuffer.isView(b) || b instanceof ArrayBuffer ? new TextDecoder().decode(b) : String(b);
};
const calls = new Map(); let nextCall = 1;
const send = (method, url, hd, body, done) => { const i = nextCall++; calls.set(i, done); h('fetch', i, method, url, [...hd].flat(), body); return i; };
class Response {
  constructor(b, o) { o = o || {}; this.status = o.status === undefined ? 200 : o.status; this.statusText = o.statusText || ''; this.headers = new Headers(o.headers); this.url = o.url || ''; this.ok = this.status >= 200 && this.status < 300; this.redirected = false; this.type = 'basic'; this.bodyUsed = false; this.body = null; def(this, { _b: b === undefined || b === null ? '' : String(b), _r: o.raw || null }); }
  _use() { if (this.bodyUsed) return Promise.reject(new TypeError('body stream already read')); this.bodyUsed = true; return Promise.resolve(this._b); }
  text() { return this._use(); } json() { return this._use().then(JSON.parse); } arrayBuffer() { return this._use().then(t => (this._r ? new Uint8Array(this._r) : utf8(t)).buffer); } blob() { return this._use().then(t => new Blob([t], { type: this.headers.get('content-type') || '' })); }
  clone() { return new Response(this._b, { status: this.status, statusText: this.statusText, headers: this.headers, url: this.url, raw: this._r }); } static json(d, o) { return new Response(JSON.stringify(d), o); } static error() { return new Response('', { status: 0 }); }
}
class Request { constructor(u, o) { o = o || {}; const r = u instanceof Request ? u : null; this.url = r ? r.url : h('resolve', String(u)); this.method = (o.method || (r && r.method) || 'GET').toUpperCase(); this.headers = new Headers(o.headers || (r && r.headers)); this.signal = o.signal || (r && r.signal) || null; def(this, { _body: o.body === undefined ? r && r._body : o.body }); } clone() { return new Request(this); } }
const fetch = (u, o) => new Promise((ok, no) => {
  const r = new Request(u, o);
  if (!r.url) return no(new TypeError('Failed to parse URL'));
  const abort = () => no((r.signal && r.signal.reason) || new DOMException('The operation was aborted.', 'AbortError'));
  if (r.signal) { if (r.signal.aborted) return abort(); r.signal.addEventListener('abort', abort); }
  const body = bodyOf(r._body, r.headers);
  send(r.method, r.url, r.headers, body, (err, status, headers, text, url, raw) => err ? no(new TypeError('Failed to fetch: ' + err)) : ok(new Response(text, { status, headers, url, raw })));
});
class MessagePort extends EventTarget {
  constructor() { super(); def(this, { _to: null, _open: false, _q: [] }); this.onmessage = null; }
  postMessage(d) { const t = this._to, data = structuredClone(d); if (t) setTimeout(() => t._get(data), 0); }
  _get(data) { if (this._open || this.onmessage) dispatch(this, new MessageEvent('message', { data })); else this._q.push(data); }
  start() { this._open = true; this._q.splice(0).forEach(d => this._get(d)); } close() { if (this._to) this._to._to = null; this._to = null; }
}
class MessageChannel { constructor() { this.port1 = new MessagePort(); this.port2 = new MessagePort(); this.port1._to = this.port2; this.port2._to = this.port1; } }
class AbortSignal extends EventTarget { constructor() { super(); this.aborted = false; this.reason = undefined; this.onabort = null; } throwIfAborted() { if (this.aborted) throw this.reason; } static abort(r) { const c = new AbortController(); c.abort(r); return c.signal; } static timeout(ms) { const c = new AbortController(); setTimeout(() => c.abort(new DOMException('The operation timed out.', 'TimeoutError')), ms); return c.signal; } }
class AbortController { constructor() { this.signal = new AbortSignal(); } abort(r) { const s = this.signal; if (s.aborted) return; s.aborted = true; s.reason = r === undefined ? new DOMException('The operation was aborted.', 'AbortError') : r; dispatch(s, new Event('abort')); } }
class XMLHttpRequest extends EventTarget {
  constructor() { super(); Object.assign(this, { readyState: 0, status: 0, statusText: '', responseText: '', response: '', responseType: '', responseURL: '', timeout: 0, withCredentials: false, onreadystatechange: null, onload: null, onerror: null, onloadend: null, upload: new EventTarget() }); def(this, { _h: new Headers(), _r: null, _i: 0 }); }
  open(m, u) { this._m = String(m).toUpperCase(); this._u = h('resolve', String(u)); this._h = new Headers(); this._st(1); }
  setRequestHeader(k, v) { this._h.append(k, v); } getResponseHeader(k) { return this._r ? this._r.get(k) : null; } getAllResponseHeaders() { return this._r ? [...this._r].map(([k, v]) => `${k}: ${v}\r\n`).join('') : ''; } overrideMimeType() {}
  _st(s) { this.readyState = s; dispatch(this, new Event('readystatechange')); }
  abort() { calls.delete(this._i); }
  send(b) {
    const body = bodyOf(b, this._h);
    this._i = send(this._m, this._u, this._h, body, (err, status, headers, text, url, raw) => {
      const end = t => { dispatch(this, new ProgressEvent(t)); dispatch(this, new ProgressEvent('loadend')); };
      if (err) { this._st(4); return end('error'); }
      this._r = new Headers(headers); this.status = status; this.responseURL = url;
      if (this.responseType === 'json') { try { this.response = JSON.parse(text); } catch (_) { this.response = null; } } else if (this.responseType === 'arraybuffer') this.response = new Uint8Array(raw || []).buffer; else { this.responseText = text; this.response = text; }
      this._st(2); this._st(3); this._st(4); end('load');
    });
  }
}
[['UNSENT', 0], ['OPENED', 1], ['HEADERS_RECEIVED', 2], ['LOADING', 3], ['DONE', 4]].forEach(([k, v]) => { XMLHttpRequest[k] = v; XMLHttpRequest.prototype[k] = v; });

// ---- Storage, text and everything else ----
const storage = kind => {
  let m = null; const load = () => m || (m = new Map(Object.entries(JSON.parse(h('store', kind) || '{}')))), save = () => h('setStore', kind, JSON.stringify(Object.fromEntries(m)));
  const api = { getItem: k => { const v = load().get(String(k)); return v === undefined ? null : v; }, setItem: (k, v) => { load().set(String(k), String(v)); save(); }, removeItem: k => { if (load().delete(String(k))) save(); }, clear: () => { load().clear(); save(); }, key: i => [...load().keys()][i] || null };
  return new Proxy(api, { get: (t, k) => k === 'length' ? load().size : k in t ? t[k] : typeof k === 'string' ? load().get(k) : undefined, set: (t, k, v) => { t.setItem(k, v); return true; }, deleteProperty: (t, k) => { t.removeItem(k); return true; }, has: (t, k) => k in t || load().has(k), ownKeys: () => [...load().keys()], getOwnPropertyDescriptor: (t, k) => load().has(k) ? { value: load().get(k), enumerable: true, configurable: true, writable: true } : undefined });
};
const utf8 = s => { const e = unescape(encodeURIComponent(s)), a = new Uint8Array(e.length); for (let i = 0; i < e.length; i++) a[i] = e.charCodeAt(i); return a; };
class TextEncoder { get encoding() { return 'utf-8'; } encode(s) { return utf8(s === undefined ? '' : String(s)); } }
class TextDecoder { get encoding() { return 'utf-8'; } decode(b) { if (!b) return ''; const a = b instanceof ArrayBuffer ? new Uint8Array(b) : new Uint8Array(b.buffer, b.byteOffset, b.byteLength); let s = ''; for (const c of a) s += String.fromCharCode(c); try { return decodeURIComponent(escape(s)); } catch (_) { return s; } } }
const b64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
const btoa = s => { s = String(s); let o = ''; for (let i = 0; i < s.length; i += 3) { const c = [s.charCodeAt(i), s.charCodeAt(i + 1), s.charCodeAt(i + 2)]; if (c.some(x => x > 255)) throw new DOMException('Invalid character', 'InvalidCharacterError'); const n = c[0] << 16 | (c[1] || 0) << 8 | (c[2] || 0); o += b64[n >> 18] + b64[n >> 12 & 63] + (i + 1 < s.length ? b64[n >> 6 & 63] : '=') + (i + 2 < s.length ? b64[n & 63] : '='); } return o; };
const atob = s => { s = String(s).replace(/[\s=]/g, ''); let o = '', n = 0, k = 0; for (const c of s) { const v = b64.indexOf(c); if (v < 0) throw new DOMException('Invalid character', 'InvalidCharacterError'); n = n << 6 | v; k += 6; if (k >= 8) { k -= 8; o += String.fromCharCode(n >> k & 255); n &= (1 << k) - 1; } } return o; };
const show = (v, d) => { try { if (typeof v === 'string') return v; if (v instanceof Error) return v + (v.stack ? '\n' + v.stack : ''); if (v instanceof Element) return `<${v.localName}>`; if (typeof v === 'object' && v !== null) return JSON.stringify(v); return String(v); } catch (_) { return Object.prototype.toString.call(v); } };
const console = {}; for (const l of ['log', 'info', 'warn', 'error', 'debug', 'trace', 'dir', 'table']) console[l] = (...a) => h('log', l, a.map(show).join(' ')); for (const l of ['group', 'groupCollapsed', 'groupEnd', 'time', 'timeEnd', 'timeLog', 'count', 'countReset', 'clear', 'profile', 'profileEnd']) console[l] = () => {}; console.assert = (c, ...a) => { if (!c) console.error('Assertion failed:', ...a); };
const performance = { now: () => h('now'), timeOrigin: Date.now() - h('now'), mark() {}, measure() {}, clearMarks() {}, clearMeasures() {}, getEntriesByType: () => [], getEntriesByName: () => [], getEntries: () => [], timing: { navigationStart: Date.now() }, navigation: { type: 0 } };
const navigator = { userAgent: h('ua'), appName: 'Netscape', appVersion: '5.0', product: 'Gecko', platform: 'Win32', vendor: '', language: 'en-US', languages: Object.freeze(['en-US', 'en']), onLine: true, cookieEnabled: true, hardwareConcurrency: 4, maxTouchPoints: 0, doNotTrack: null, webdriver: false, plugins: [], mimeTypes: [], sendBeacon: (u, b) => { fetch(u, { method: 'POST', body: b }).catch(() => {}); return true; }, javaEnabled: () => false };
const matchMedia = q => ({ matches: h('media', String(q)), media: String(q), onchange: null, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {}, dispatchEvent: () => true });
const getComputedStyle = el => new Proxy({}, { get: (_, k) => k === 'getPropertyValue' ? p => h('computed', id(el), String(p)) : typeof k === 'string' ? h('computed', id(el), kebab(k)) : undefined });
const getSelection = () => ({ rangeCount: 0, isCollapsed: true, anchorNode: null, focusNode: null, type: 'None', toString: () => '', removeAllRanges() {}, addRange() {}, getRangeAt: () => document.createRange(), empty() {} });
const CSS = { escape: s => String(s).replace(/^\d|[^\w\u0080-￿-]/g, (c, i) => i === 0 && /\d/.test(c) ? '\\3' + c + ' ' : '\\' + c), supports: (p, v) => v === undefined ? h('cssSupports', String(p)) : h('cssSupports', `(${p}:${v})`) };
const crypto = { getRandomValues: a => { const b = new Uint8Array(a.buffer, a.byteOffset, a.byteLength), r = h('random', b.length); for (let i = 0; i < b.length; i++) b[i] = r[i]; return a; }, randomUUID: () => { const r = h('random', 16); r[6] = r[6] & 15 | 64; r[8] = r[8] & 63 | 128; const x = r.map(b => b.toString(16).padStart(2, '0')).join(''); return `${x.slice(0, 8)}-${x.slice(8, 12)}-${x.slice(12, 16)}-${x.slice(16, 20)}-${x.slice(20)}`; } };
function Image(w, t) { const i = document.createElement('img'); if (w !== undefined) i.width = w; if (t !== undefined) i.height = t; return i; }
Image.prototype = classes.HTMLImageElement.prototype;
function Option(t, v) { const o = document.createElement('option'); if (t !== undefined) o.text = t; if (v !== undefined) o.value = v; return o; }
const structuredClone = v => { const seen = new Map(), c = x => { if (typeof x !== 'object' || x === null) { if (typeof x === 'function') throw new DOMException('could not be cloned', 'DataCloneError'); return x; } if (seen.has(x)) return seen.get(x); if (x instanceof Date) return new Date(x); let o; if (x instanceof Map) { o = new Map(); seen.set(x, o); x.forEach((v, k) => o.set(c(k), c(v))); return o; } if (x instanceof Set) { o = new Set(); seen.set(x, o); x.forEach(v => o.add(c(v))); return o; } if (ArrayBuffer.isView(x)) return x.slice(); o = Array.isArray(x) ? [] : {}; seen.set(x, o); for (const k of Object.keys(x)) o[k] = c(x[k]); return o; }; return c(v); };
const scrollTo = (x, y) => h('scrollTo', +(typeof x === 'object' && x ? x.top : y) || 0);

def(global, classes);
def(global, { __rustium_import: importHook });
def(global, { DOMException, Event, CustomEvent, UIEvent, MouseEvent, PointerEvent, WheelEvent, KeyboardEvent, InputEvent, FocusEvent, MessageEvent, ProgressEvent, PopStateEvent, HashChangeEvent, StorageEvent, ErrorEvent, SubmitEvent, EventTarget, Node, NodeList, HTMLCollection: NodeList, Element, CharacterData, Text, Comment, DocumentType, DocumentFragment, ShadowRoot, CSSStyleSheet, StyleSheet: CSSStyleSheet, reportError: report, TreeWalker, NodeIterator, Document, HTMLDocument: Document, SVGElement, DOMTokenList, CSSStyleDeclaration, DOMParser, XMLSerializer, DOMRect, MutationObserver, IntersectionObserver, ResizeObserver, PerformanceObserver,
  setTimeout, setInterval, clearTimeout, clearInterval: clearTimeout, requestAnimationFrame, cancelAnimationFrame, requestIdleCallback: f => setTimeout(() => f({ didTimeout: false, timeRemaining: () => 10 }), 1), cancelIdleCallback: clearTimeout, queueMicrotask: f => { Promise.resolve().then(f).catch(report); },
  URL, URLSearchParams, Headers, Request, Response, FormData, Blob, fetch, AbortController, AbortSignal, MessageChannel, MessagePort, XMLHttpRequest, TextEncoder, TextDecoder, btoa, atob, Image, Option, structuredClone, matchMedia, getComputedStyle, getSelection, CSS, crypto, customElements, NodeFilter: { SHOW_ALL: 0xffffffff, SHOW_ELEMENT: 1, SHOW_TEXT: 4, SHOW_COMMENT: 128, FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3 },
  alert: m => h('alert', String(m)), confirm: m => { h('alert', String(m)); return false; }, prompt: () => null, print() {}, stop() {}, focus() {}, blur() {}, close() {}, open: u => { if (u) h('open', String(u)); return null; }, postMessage: (d) => { setTimeout(() => dispatch(global, new MessageEvent('message', { data: d, origin: location.origin, source: global })), 0); },
  scrollTo, scroll: scrollTo, scrollBy: (x, y) => scrollTo(0, global.scrollY + (+(typeof x === 'object' && x ? x.top : y) || 0)), console, performance, navigator, document, history, localStorage: storage('local'), sessionStorage: storage('session'), name: '', closed: false, opener: null, frames: global, length: 0, devicePixelRatio: 1, isSecureContext: true, origin: location.origin, screenX: 0, screenY: 0 });
def(global, { addEventListener: EventTarget.prototype.addEventListener.bind(global), removeEventListener: EventTarget.prototype.removeEventListener.bind(global), dispatchEvent: e => dispatch(global, e) });
for (const n of ['window', 'self', 'parent', 'top']) Object.defineProperty(global, n, { value: global, configurable: n !== 'window', writable: true });
Object.defineProperty(global, 'location', { get: () => location, set: v => { location.href = v; }, configurable: false });
for (const [n, i] of [['innerWidth', 0], ['innerHeight', 1], ['outerWidth', 0], ['outerHeight', 1], ['scrollX', 2], ['scrollY', 3], ['pageXOffset', 2], ['pageYOffset', 3]]) Object.defineProperty(global, n, { get: () => h('view')[i], configurable: true });
Object.defineProperty(global, 'screen', { get: () => { const v = h('view'); return { width: v[0], height: v[1], availWidth: v[0], availHeight: v[1], colorDepth: 24, pixelDepth: 24, orientation: { type: 'landscape-primary', angle: 0 } }; }, configurable: true });
for (const n of ['onload', 'onerror', 'onresize', 'onscroll', 'onhashchange', 'onpopstate', 'onbeforeunload', 'onunhandledrejection']) global[n] = null;

const eventTypes = { click: PointerEvent, mousedown: MouseEvent, mouseup: MouseEvent, mouseover: MouseEvent, mouseout: MouseEvent, mousemove: MouseEvent, keydown: KeyboardEvent, keyup: KeyboardEvent, input: InputEvent, focus: FocusEvent, blur: FocusEvent, focusin: FocusEvent, focusout: FocusEvent, submit: SubmitEvent, popstate: PopStateEvent };
return {
  // `target` is a node id, or -1 for the window.
  dispatch(target, type, init) { init = JSON.parse(init); if (typeof init.submitter === 'number') init.submitter = wrap(init.submitter); if (type in eventTypes && type !== 'submit') init.composed = true; const e = new (eventTypes[type] || Event)(type, init); e.isTrusted = true; if (type === 'popstate') state = null; return dispatch(target < 0 ? global : wrap(target), e); },
  tick, nextDue, ready(s) { document.readyState = s; dispatch(document, new Event('readystatechange')); }, script(i) { document.currentScript = i < 0 ? null : wrap(i); },
  module(u) { nativeImport(u).catch(report); },
  imported(i, u, err) { const [ok, no] = importing.get(i); importing.delete(i); if (err !== null) no(new TypeError(err)); else nativeImport(u).then(ok, no); },
  fetched(i, ...r) { const f = calls.get(i); calls.delete(i); if (f) try { f(...r); } catch (e) { report(e); } },
};
})
