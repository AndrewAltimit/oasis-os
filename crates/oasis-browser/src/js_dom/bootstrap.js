(function() {
  "use strict";

  if (typeof globalThis.DOMException === 'undefined') {
    globalThis.DOMException = function DOMException(message, name) {
      var e = new Error(message);
      e.name = name || 'Error';
      Object.setPrototypeOf(e, DOMException.prototype);
      return e;
    };
    DOMException.prototype = Object.create(Error.prototype);
    DOMException.prototype.constructor = DOMException;
  }

  // -- Wrapper cache -------------------------------------------------
  // One wrapper object per node id, so identity comparisons
  // (`a.parentNode === b`) and expando properties work. Entries are
  // evicted when the Rust side frees a node's arena slot (innerHTML /
  // textContent writes), because the slot may be reused for a new node.
  // A wrapper the script still holds is retired at the same time (its id
  // becomes -1, which every binding treats as a dead node), so it can
  // never alias the node that later reuses the slot.
  var __cache = Object.create(null);
  // Event listeners: key (node id, or 'w' for window) -> type -> entries.
  var __listeners = Object.create(null);
  var __ROOT = __oasis_root();

  function __wrap(nid) {
    if (typeof nid !== 'number' || nid < 0) return null;
    var w = __cache[nid];
    if (w !== undefined) return w;
    var proto;
    switch (__oasis_node_type(nid)) {
      case 1: proto = __element_proto(__oasis_tagname(nid)); break;
      case 3: proto = Text.prototype; break;
      case 8: proto = Comment.prototype; break;
      case 9: return document;
      case 11: proto = DocumentFragment.prototype; break;
      default: return null;
    }
    w = Object.create(proto);
    // Configurable so `__sync_freed` can retire it.
    Object.defineProperty(w, '__oasis_node_id', {value: nid, configurable: true});
    __cache[nid] = w;
    return w;
  }

  // -- Mutation records -----------------------------------------------
  // Changes go through these stand-ins for the host's functions, which
  // tell the `MutationObserver`s (window.js), if there are any.
  var __observe = {active: false, note: null};
  function __noting(change, note) {
    return function(a, b, c) {
      if (!__observe.active) return change(a, b, c);
      return note(change, a, b, c);
    };
  }
  var __children_changed = function(change, nid, b, c) {
    var before = __oasis_child_nodes(nid).map(__wrap);
    var r = change(nid, b, c);
    // (A new node can have the place of a freed one.)
    __sync_freed();
    var after = __oasis_child_nodes(nid).map(__wrap);
    __observe.note('childList', nid, {
      addedNodes: after.filter(function(n) { return before.indexOf(n) < 0; }),
      removedNodes: before.filter(function(n) { return after.indexOf(n) < 0; })
    });
    return r;
  };
  var __attribute_changed = function(change, nid, name, value) {
    var old = __oasis_getattr(nid, name);
    var r = change(nid, name, value);
    __observe.note('attributes', nid, {
      attributeName: name, oldValue: old === undefined ? null : old
    });
    return r;
  };
  var __oasis_setattr = __noting(globalThis.__oasis_setattr, __attribute_changed);
  var __oasis_rmattr = __noting(globalThis.__oasis_rmattr, __attribute_changed);
  var __oasis_append = __noting(globalThis.__oasis_append, __children_changed);
  var __oasis_insertbefore = __noting(globalThis.__oasis_insertbefore, __children_changed);
  var __oasis_settext = __noting(globalThis.__oasis_settext, __children_changed);
  var __oasis_set_inner_html = __noting(globalThis.__oasis_set_inner_html, __children_changed);
  var __oasis_remove = __noting(globalThis.__oasis_remove, function(change, nid) {
    var parent = __oasis_parent_node(nid);
    if (parent < 0) return change(nid);
    return __children_changed(function() { return change(nid); }, parent);
  });
  var __oasis_set_node_value = __noting(globalThis.__oasis_set_node_value,
    function(change, nid, value) {
      var old = __oasis_node_value(nid);
      change(nid, value);
      __observe.note('characterData', nid, {oldValue: old});
    });

  // Array subclass standing in for NodeList / HTMLCollection.
  var NodeListProto = Object.create(Array.prototype);
  Object.defineProperty(NodeListProto, 'item', {
    value: function(i) { var n = this[i]; return n === undefined ? null : n; }
  });
  function __wrap_all(ids) {
    var out = [];
    for (var i = 0; i < ids.length; i++) {
      var w = __wrap(ids[i]);
      if (w) out.push(w);
    }
    Object.setPrototypeOf(out, NodeListProto);
    return out;
  }

  // Drop wrappers and listeners for arena slots the Rust side freed.
  function __sync_freed() {
    var ids = __oasis_take_freed();
    for (var i = 0; i < ids.length; i++) {
      var stale = __cache[ids[i]];
      if (stale !== undefined && stale !== document) {
        Object.defineProperty(stale, '__oasis_node_id', {value: -1});
      }
      delete __cache[ids[i]];
      delete __listeners[ids[i]];
      delete __inline[ids[i]];
      if (__oasis_focus() === ids[i]) __oasis_focus_set(-1);
    }
  }

  // -- Element classes ------------------------------------------------
  // `HTMLInputElement` and the others, by tag. They add nothing to
  // `Element`, but scripts test for them, and libraries take the `value`
  // property from their prototypes.
  var __classes = Object.create(null);
  function __element_class(name, tags) {
    var C = function() { throw new TypeError('Illegal constructor'); };
    Object.defineProperty(C, 'name', {value: name});
    C.prototype = Object.create(HTMLElement.prototype);
    Object.defineProperty(C.prototype, 'constructor', {value: C, writable: true});
    tags.forEach(function(t) { __classes[t.toUpperCase()] = C.prototype; });
    globalThis[name] = C;
    return C;
  }
  function __element_proto(tag) { return __classes[tag] || HTMLElement.prototype; }

  function __id(n) {
    if (!n || typeof n.__oasis_node_id !== 'number') {
      throw new TypeError("parameter is not of type 'Node'");
    }
    return n.__oasis_node_id;
  }

  function __check(rc) {
    if (rc === -1) {
      throw new DOMException(
        'The new child element contains the parent.', 'HierarchyRequestError');
    }
    if (rc === -2) throw new DOMException('Invalid node.', 'NotFoundError');
    if (rc === -3) {
      throw new DOMException(
        'The insertion would exceed the maximum DOM depth.', 'HierarchyRequestError');
    }
  }

  // Node-creating bindings return -1 once the document is at the
  // script node cap (`MAX_SCRIPT_DOM_NODES`) or its text / attribute
  // byte cap (`MAX_SCRIPT_DOM_BYTES`).
  function __new_id(nid) {
    if (nid < 0) {
      throw new DOMException('The document is too large.', 'QuotaExceededError');
    }
    return nid;
  }
  function __created(nid) { return __wrap(__new_id(nid)); }

  function __as_node(n) {
    if (n && typeof n.__oasis_node_id === 'number') return n;
    return document.createTextNode(String(n));
  }

  function __props(proto, map) {
    for (var k in map) {
      var d = map[k];
      d.enumerable = true;
      d.configurable = true;
      Object.defineProperty(proto, k, d);
    }
  }

  // -- Node hierarchy -------------------------------------------------
  // Constructors resolve to the cached wrapper, so the legacy
  // `new Element(nid)` form still yields the canonical object.
  function Node(nid) { return __wrap(nid); }
  function CharacterData(nid) { return __wrap(nid); }
  function Text(nid) { return __wrap(nid); }
  function Comment(nid) { return __wrap(nid); }
  function Element(nid) { return __wrap(nid); }
  function HTMLElement(nid) { return __wrap(nid); }
  function DocumentFragment(nid) { return __wrap(nid); }
  function Document(nid) { return __wrap(nid); }
  function EventTarget() {}
  Node.prototype = Object.create(EventTarget.prototype);
  CharacterData.prototype = Object.create(Node.prototype);
  Text.prototype = Object.create(CharacterData.prototype);
  Comment.prototype = Object.create(CharacterData.prototype);
  Element.prototype = Object.create(Node.prototype);
  HTMLElement.prototype = Object.create(Element.prototype);
  DocumentFragment.prototype = Object.create(Node.prototype);
  Document.prototype = Object.create(Node.prototype);
  [Node, CharacterData, Text, Comment, Element, HTMLElement, DocumentFragment, Document].forEach(function(C) {
    Object.defineProperty(C.prototype, 'constructor', {value: C, writable: true});
  });

  var NODE_CONSTS = {
    ELEMENT_NODE: 1, ATTRIBUTE_NODE: 2, TEXT_NODE: 3, COMMENT_NODE: 8,
    DOCUMENT_NODE: 9, DOCUMENT_TYPE_NODE: 10, DOCUMENT_FRAGMENT_NODE: 11
  };
  for (var nk in NODE_CONSTS) {
    Node[nk] = NODE_CONSTS[nk];
    Node.prototype[nk] = NODE_CONSTS[nk];
  }

  __props(Node.prototype, {
    nodeType: {
      get: function() { return __oasis_node_type(this.__oasis_node_id); }
    },
    nodeName: {
      get: function() {
        switch (this.nodeType) {
          case 1: return __oasis_tagname(this.__oasis_node_id);
          case 3: return '#text';
          case 8: return '#comment';
          case 9: return '#document';
          case 11: return '#document-fragment';
        }
        return '';
      }
    },
    nodeValue: {
      get: function() {
        var v = __oasis_node_value(this.__oasis_node_id);
        return v === undefined ? null : v;
      },
      set: function(v) {
        var t = this.nodeType;
        if (t === 3 || t === 8) {
          __oasis_set_node_value(this.__oasis_node_id, v == null ? '' : String(v));
        }
      }
    },
    textContent: {
      get: function() {
        var t = this.nodeType;
        if (t === 9) return null;
        if (t === 3 || t === 8) return this.nodeValue;
        return __oasis_text(this.__oasis_node_id);
      },
      set: function(v) {
        if (this.nodeType === 9) return;
        __oasis_settext(this.__oasis_node_id, v == null ? '' : String(v));
        __sync_freed();
      }
    },
    parentNode: {
      get: function() { return __wrap(__oasis_parent_node(this.__oasis_node_id)); }
    },
    parentElement: {
      get: function() {
        var p = __oasis_parent_node(this.__oasis_node_id);
        return p >= 0 && __oasis_node_type(p) === 1 ? __wrap(p) : null;
      }
    },
    childNodes: {
      get: function() { return __wrap_all(__oasis_child_nodes(this.__oasis_node_id)); }
    },
    firstChild: {
      get: function() {
        var ids = __oasis_child_nodes(this.__oasis_node_id);
        return ids.length ? __wrap(ids[0]) : null;
      }
    },
    lastChild: {
      get: function() {
        var ids = __oasis_child_nodes(this.__oasis_node_id);
        return ids.length ? __wrap(ids[ids.length - 1]) : null;
      }
    },
    nextSibling: {
      get: function() { return __wrap(__oasis_sibling(this.__oasis_node_id, 1, false)); }
    },
    previousSibling: {
      get: function() { return __wrap(__oasis_sibling(this.__oasis_node_id, -1, false)); }
    },
    isConnected: {
      get: function() { return __oasis_is_connected(this.__oasis_node_id); }
    },
    ownerDocument: {
      get: function() { return this === document ? null : document; }
    }
  });

  Node.prototype.hasChildNodes = function() {
    return __oasis_child_nodes(this.__oasis_node_id).length > 0;
  };
  Node.prototype.appendChild = function(child) {
    __check(__oasis_append(this.__oasis_node_id, __id(child)));
    return child;
  };
  Node.prototype.insertBefore = function(newNode, refNode) {
    var refId = refNode ? __id(refNode) : -1;
    __check(__oasis_insertbefore(this.__oasis_node_id, __id(newNode), refId));
    return newNode;
  };
  Node.prototype.removeChild = function(child) {
    if (__oasis_parent_node(__id(child)) !== this.__oasis_node_id) {
      throw new DOMException(
        'The node to be removed is not a child of this node.', 'NotFoundError');
    }
    __oasis_remove(child.__oasis_node_id);
    return child;
  };
  Node.prototype.replaceChild = function(newChild, oldChild) {
    if (__oasis_parent_node(__id(oldChild)) !== this.__oasis_node_id) {
      throw new DOMException(
        'The node to be replaced is not a child of this node.', 'NotFoundError');
    }
    if (newChild === oldChild) return oldChild;
    this.insertBefore(newChild, oldChild);
    __oasis_remove(oldChild.__oasis_node_id);
    return oldChild;
  };
  Node.prototype.cloneNode = function(deep) {
    return __created(__oasis_clone(this.__oasis_node_id, !!deep));
  };
  Node.prototype.contains = function(other) {
    if (!other || typeof other.__oasis_node_id !== 'number') return false;
    var target = this.__oasis_node_id;
    var n = other.__oasis_node_id;
    while (n >= 0) {
      if (n === target) return true;
      n = __oasis_parent_node(n);
    }
    return false;
  };
  Node.prototype.isSameNode = function(other) { return this === other; };
  Node.prototype.getRootNode = function() {
    var n = this.__oasis_node_id;
    var p = __oasis_parent_node(n);
    while (p >= 0) { n = p; p = __oasis_parent_node(n); }
    return __wrap(n);
  };

  // -- CharacterData (Text / Comment) ----------------------------------
  __props(CharacterData.prototype, {
    data: {
      get: function() { return this.nodeValue; },
      set: function(v) { this.nodeValue = v; }
    },
    length: {
      get: function() { return this.nodeValue.length; }
    }
  });
  __props(Text.prototype, {
    wholeText: { get: function() { return this.nodeValue; } }
  });

  // -- ChildNode mixin (Element, Text, Comment) ------------------------
  var ChildNodeMixin = {
    remove: function() { __oasis_remove(this.__oasis_node_id); },
    before: function() {
      var parent = this.parentNode;
      if (!parent) return;
      for (var i = 0; i < arguments.length; i++) {
        parent.insertBefore(__as_node(arguments[i]), this);
      }
    },
    after: function() {
      var parent = this.parentNode;
      if (!parent) return;
      var ref = this.nextSibling;
      for (var i = 0; i < arguments.length; i++) {
        var n = __as_node(arguments[i]);
        if (n === ref) { ref = ref.nextSibling; continue; }
        parent.insertBefore(n, ref);
      }
    },
    replaceWith: function() {
      var parent = this.parentNode;
      if (!parent) return;
      var ref = this.nextSibling;
      var self = this;
      var keep = false;
      for (var i = 0; i < arguments.length; i++) {
        var n = __as_node(arguments[i]);
        if (n === self) { keep = true; continue; }
        if (n === ref) { ref = ref.nextSibling; continue; }
        parent.insertBefore(n, ref);
      }
      if (!keep) __oasis_remove(self.__oasis_node_id);
    }
  };
  var ChildNodeProps = {
    nextElementSibling: {
      get: function() { return __wrap(__oasis_sibling(this.__oasis_node_id, 1, true)); }
    },
    previousElementSibling: {
      get: function() { return __wrap(__oasis_sibling(this.__oasis_node_id, -1, true)); }
    }
  };
  [Element.prototype, CharacterData.prototype].forEach(function(p) {
    for (var k in ChildNodeMixin) p[k] = ChildNodeMixin[k];
    __props(p, {
      nextElementSibling: ChildNodeProps.nextElementSibling,
      previousElementSibling: ChildNodeProps.previousElementSibling
    });
  });

  // -- ParentNode mixin (Element, Document, DocumentFragment) ----------
  var ParentNodeMixin = {
    querySelector: function(sel) {
      return __wrap(__oasis_query_selector(this.__oasis_node_id, String(sel)));
    },
    querySelectorAll: function(sel) {
      return __wrap_all(__oasis_query_selector_all(this.__oasis_node_id, String(sel)));
    },
    getElementsByTagName: function(tag) {
      return __wrap_all(__oasis_by_tag(this.__oasis_node_id, String(tag)));
    },
    getElementsByClassName: function(names) {
      return __wrap_all(__oasis_by_class(this.__oasis_node_id, String(names)));
    },
    append: function() {
      for (var i = 0; i < arguments.length; i++) this.appendChild(__as_node(arguments[i]));
    },
    prepend: function() {
      var ref = this.firstChild;
      for (var i = 0; i < arguments.length; i++) {
        var n = __as_node(arguments[i]);
        if (n === ref) { ref = ref.nextSibling; continue; }
        this.insertBefore(n, ref);
      }
    },
    replaceChildren: function() {
      var kids = __oasis_child_nodes(this.__oasis_node_id);
      for (var k = 0; k < kids.length; k++) __oasis_remove(kids[k]);
      this.append.apply(this, arguments);
    }
  };
  var ParentNodeProps = {
    children: {
      get: function() { return __wrap_all(__oasis_children(this.__oasis_node_id)); }
    },
    firstElementChild: {
      get: function() {
        var ids = __oasis_children(this.__oasis_node_id);
        return ids.length ? __wrap(ids[0]) : null;
      }
    },
    lastElementChild: {
      get: function() {
        var ids = __oasis_children(this.__oasis_node_id);
        return ids.length ? __wrap(ids[ids.length - 1]) : null;
      }
    },
    childElementCount: {
      get: function() { return __oasis_children(this.__oasis_node_id).length; }
    }
  };
  [Element.prototype, Document.prototype, DocumentFragment.prototype].forEach(function(p) {
    for (var k in ParentNodeMixin) p[k] = ParentNodeMixin[k];
    __props(p, {
      children: ParentNodeProps.children,
      firstElementChild: ParentNodeProps.firstElementChild,
      lastElementChild: ParentNodeProps.lastElementChild,
      childElementCount: ParentNodeProps.childElementCount
    });
  });

  // -- DOMTokenList (classList) ----------------------------------------
  function DOMTokenList(el) {
    Object.defineProperty(this, '_nid', {value: el.__oasis_node_id});
  }
  function __tok_check(t) {
    t = String(t);
    if (t === '') throw new DOMException('The token provided must not be empty.', 'SyntaxError');
    if (/\s/.test(t)) {
      throw new DOMException(
        "The token provided ('" + t + "') contains whitespace.", 'InvalidCharacterError');
    }
    return t;
  }
  DOMTokenList.prototype._get = function() {
    var c = __oasis_getattr(this._nid, 'class');
    if (!c) return [];
    // (One class, the usual case, needs no splitting.)
    if (!/\s/.test(c)) return [c];
    return c.split(/\s+/).filter(function(x) { return x.length > 0; });
  };
  DOMTokenList.prototype._set = function(tokens) {
    __oasis_setattr(this._nid, 'class', tokens.join(' '));
  };
  DOMTokenList.prototype.contains = function(t) {
    return this._get().indexOf(String(t)) !== -1;
  };
  DOMTokenList.prototype.add = function() {
    var toks = this._get(), changed = false;
    for (var i = 0; i < arguments.length; i++) {
      var t = __tok_check(arguments[i]);
      if (toks.indexOf(t) === -1) { toks.push(t); changed = true; }
    }
    if (changed) this._set(toks);
  };
  DOMTokenList.prototype.remove = function() {
    var toks = this._get(), before = toks.length;
    for (var i = 0; i < arguments.length; i++) {
      var t = __tok_check(arguments[i]);
      toks = toks.filter(function(x) { return x !== t; });
    }
    if (toks.length !== before) this._set(toks);
  };
  DOMTokenList.prototype.toggle = function(t, force) {
    t = __tok_check(t);
    var toks = this._get(), has = toks.indexOf(t) !== -1;
    var want = force === undefined ? !has : !!force;
    if (want === has) return has;
    if (want) toks.push(t);
    else toks = toks.filter(function(x) { return x !== t; });
    this._set(toks);
    return want;
  };
  DOMTokenList.prototype.replace = function(oldT, newT) {
    oldT = __tok_check(oldT);
    newT = __tok_check(newT);
    var toks = this._get();
    var idx = toks.indexOf(oldT);
    if (idx === -1) return false;
    if (toks.indexOf(newT) !== -1 && newT !== oldT) toks.splice(idx, 1);
    else toks[idx] = newT;
    this._set(toks);
    return true;
  };
  DOMTokenList.prototype.item = function(i) {
    var t = this._get()[i];
    return t === undefined ? null : t;
  };
  DOMTokenList.prototype.forEach = function(cb, thisArg) {
    this._get().forEach(cb, thisArg);
  };
  DOMTokenList.prototype.toString = function() { return this.value; };
  DOMTokenList.prototype[Symbol.iterator] = function() {
    return this._get()[Symbol.iterator]();
  };
  __props(DOMTokenList.prototype, {
    length: { get: function() { return this._get().length; } },
    value: {
      get: function() { return __oasis_getattr(this._nid, 'class') || ''; },
      set: function(v) { __oasis_setattr(this._nid, 'class', String(v)); }
    }
  });

  // -- Element ---------------------------------------------------------
  function __data_attr(prop) {
    return 'data-' + prop.replace(/[A-Z]/g, function(m) { return '-' + m.toLowerCase(); });
  }
  function __data_prop(attr) {
    return attr.slice(5).replace(/-([a-z])/g, function(m, c) { return c.toUpperCase(); });
  }
  function __make_dataset(el) {
    var nid = el.__oasis_node_id;
    function read(p) {
      if (typeof p !== 'string') return undefined;
      return __oasis_getattr(nid, __data_attr(p));
    }
    return new Proxy({}, {
      get: function(t, p) { return read(p); },
      set: function(t, p, v) {
        if (typeof p === 'string') el.setAttribute(__data_attr(p), v);
        return true;
      },
      has: function(t, p) { return read(p) !== undefined; },
      deleteProperty: function(t, p) {
        if (typeof p === 'string') el.removeAttribute(__data_attr(p));
        return true;
      },
      ownKeys: function() {
        var a = __oasis_attrs(nid), keys = [];
        for (var i = 0; i < a.length; i += 2) {
          if (a[i].indexOf('data-') === 0) keys.push(__data_prop(a[i]));
        }
        return keys;
      },
      getOwnPropertyDescriptor: function(t, p) {
        var v = read(p);
        if (v === undefined) return undefined;
        return {value: v, writable: true, enumerable: true, configurable: true};
      }
    });
  }

  function __make_style(nid) {
    // Proxy-like object: direct property access (e.g. .color)
    // maps to CSS property names via camelCase-to-kebab conversion.
    function kebab(prop) {
      return prop.replace(/[A-Z]/g, function(m) { return '-' + m.toLowerCase(); });
    }
    return new Proxy({
      setProperty: function(p, v, priority) {
        __oasis_style_set(nid, p, String(v) + (priority === 'important' ? ' !important' : ''));
      },
      removeProperty: function(p) {
        var old = __oasis_style_get(nid, p);
        __oasis_style_set(nid, p, '');
        return old;
      },
      getPropertyValue: function(p) { return __oasis_style_get(nid, p); }
    }, {
      set: function(target, prop, value) {
        if (prop === 'cssText') __oasis_style_set_text(nid, String(value));
        else if (prop === 'cssFloat') __oasis_style_set(nid, 'float', String(value));
        else if (typeof prop === 'string') {
          __oasis_style_set(nid, kebab(prop), value === null ? '' : String(value));
        }
        return true;
      },
      get: function(target, prop) {
        if (typeof target[prop] === 'function') return target[prop];
        if (prop === 'cssText') return __oasis_style_text(nid);
        if (typeof prop === 'string') return __oasis_style_get(nid, kebab(prop));
        return undefined;
      }
    });
  }

  // Cached helper objects (classList / dataset / style) are stashed on
  // the wrapper as non-enumerable properties so `el.classList ===
  // el.classList`.
  function __stash(el, key, make) {
    var v = el[key];
    if (v === undefined) {
      v = make();
      Object.defineProperty(el, key, {value: v});
    }
    return v;
  }

  function __local(el) { return __oasis_tagname(el.__oasis_node_id).toLowerCase(); }

  function __options(el) { return el.getElementsByTagName('option'); }

  __props(Element.prototype, {
    tagName: {
      get: function() { return __oasis_tagname(this.__oasis_node_id); }
    },
    localName: { get: function() { return __local(this); } },
    id: {
      get: function() { return __oasis_getattr(this.__oasis_node_id, 'id') || ''; },
      set: function(v) {
        if (v) __oasis_setattr(this.__oasis_node_id, 'id', String(v));
        else __oasis_rmattr(this.__oasis_node_id, 'id');
      }
    },
    className: {
      get: function() { return __oasis_getattr(this.__oasis_node_id, 'class') || ''; },
      set: function(v) { __oasis_setattr(this.__oasis_node_id, 'class', String(v)); }
    },
    classList: {
      get: function() {
        var self = this;
        return __stash(this, '__oasis_class_list', function() { return new DOMTokenList(self); });
      }
    },
    dataset: {
      get: function() {
        var self = this;
        return __stash(this, '__oasis_dataset', function() { return __make_dataset(self); });
      }
    },
    style: {
      get: function() {
        var nid = this.__oasis_node_id;
        return __stash(this, '__oasis_style', function() { return __make_style(nid); });
      }
    },
    attributes: {
      get: function() {
        var a = __oasis_attrs(this.__oasis_node_id), out = [];
        for (var i = 0; i < a.length; i += 2) out.push({name: a[i], value: a[i + 1]});
        out.getNamedItem = function(n) {
          for (var j = 0; j < this.length; j++) if (this[j].name === n) return this[j];
          return null;
        };
        return out;
      }
    },
    innerHTML: {
      get: function() {
        return __oasis_inner_html((this.__oasis_content || this).__oasis_node_id);
      },
      set: function(v) {
        var nid = (this.__oasis_content || this).__oasis_node_id;
        __oasis_set_inner_html(nid, v == null ? '' : String(v));
        __sync_freed();
      }
    },
    outerHTML: {
      get: function() { return __oasis_outer_html(this.__oasis_node_id); },
      set: function(v) {
        var p = __oasis_parent_node(this.__oasis_node_id);
        if (p < 0) return;
        var frag = __new_id(__oasis_parse_fragment(String(v)));
        __check(__oasis_insertbefore(p, frag, this.__oasis_node_id));
        __oasis_discard_fragment(frag);
        __oasis_remove(this.__oasis_node_id);
        __sync_freed();
      }
    },
    innerText: {
      get: function() { return this.textContent; },
      set: function(v) { this.textContent = v; }
    },
    // -- Form controls --
    // What a control contains is kept by the host, apart from the
    // attributes, which say what it contains at first.
    value: {
      get: function() {
        var tag = __local(this);
        if (tag === 'select') {
          var i = __oasis_selected(this.__oasis_node_id)[0];
          return i === undefined ? '' : __options(this)[i].value;
        }
        if (tag === 'li' || tag === 'progress' || tag === 'meter') {
          return Number(this.getAttribute('value')) || 0;
        }
        if (tag === 'output') return this.textContent;
        return __oasis_value(this.__oasis_node_id) || '';
      },
      set: function(v) {
        v = v == null ? '' : String(v);
        var tag = __local(this);
        if (tag === 'select') {
          var opts = __options(this), found = -1;
          for (var i = 0; i < opts.length && found < 0; i++) if (opts[i].value === v) found = i;
          __oasis_select_option(this.__oasis_node_id, found, '');
        } else if (tag === 'input' || tag === 'textarea') {
          // (Setting what is there leaves the caret alone.)
          if (v !== this.value) __oasis_set_value(this.__oasis_node_id, 0, v);
        } else if (tag === 'output') {
          this.textContent = v;
        } else {
          this.setAttribute('value', v);
        }
      }
    },
    defaultValue: {
      get: function() {
        return __local(this) === 'textarea' ? this.textContent : this.getAttribute('value') || '';
      },
      set: function(v) {
        if (__local(this) === 'textarea') this.textContent = v;
        else this.setAttribute('value', v);
      }
    },
    valueAsNumber: {
      get: function() { return this.value === '' ? NaN : Number(this.value); },
      set: function(v) { this.value = String(v); }
    },
    selectedIndex: {
      get: function() {
        var i = __oasis_selected(this.__oasis_node_id)[0];
        return i === undefined ? -1 : i;
      },
      set: function(i) { __oasis_select_option(this.__oasis_node_id, i | 0, ''); }
    },
    selectedOptions: {
      get: function() {
        var opts = __options(this);
        return __oasis_selected(this.__oasis_node_id).map(function(i) { return opts[i]; });
      }
    },
    options: {
      get: function() {
        var opts = __options(this), select = this;
        Object.defineProperty(opts, 'selectedIndex', {
          get: function() { return select.selectedIndex; },
          set: function(i) { select.selectedIndex = i; }
        });
        return opts;
      }
    },
    checked: {
      get: function() { return !!__oasis_is_on(this.__oasis_node_id); },
      set: function(v) { __oasis_set_on(this.__oasis_node_id, v ? 1 : 0, ''); }
    },
    defaultChecked: {
      get: function() { return this.hasAttribute('checked'); },
      set: function(v) { this.toggleAttribute('checked', !!v); }
    },
    selected: {
      get: function() {
        var select = this.closest('select');
        if (!select) return !!__oasis_is_on(this.__oasis_node_id);
        return select.selectedOptions.indexOf(this) >= 0;
      },
      set: function(v) {
        var select = this.closest('select');
        if (v && select && !select.multiple) select.selectedIndex = this.index;
        else __oasis_set_on(this.__oasis_node_id, v ? 1 : 0, '');
      }
    },
    defaultSelected: { get: function() { return this.hasAttribute('selected'); } },
    index: {
      get: function() {
        var select = this.closest('select');
        return select ? __options(select).indexOf(this) : 0;
      }
    },
    text: {
      get: function() {
        return __local(this) === 'option' ? __oasis_label(this.__oasis_node_id) : this.textContent;
      },
      set: function(v) { this.textContent = v; }
    },
    label: {
      get: function() {
        return this.getAttribute('label') ||
          (__local(this) === 'option' ? __oasis_label(this.__oasis_node_id) : '');
      },
      set: function(v) { this.setAttribute('label', v); }
    },
    form: {
      get: function() {
        var f = __oasis_form(this.__oasis_node_id);
        return f === undefined ? null : __wrap(f);
      }
    },
    control: {
      get: function() {
        var c = __oasis_labeled(this.__oasis_node_id);
        return c === undefined ? null : __wrap(c);
      }
    },
    labels: {
      get: function() {
        var self = this;
        return document.getElementsByTagName('label').filter(function(l) {
          return l.control === self;
        });
      }
    },
    validationMessage: {
      get: function() { return __oasis_problem(this.__oasis_node_id) || ''; }
    },
    validity: {
      get: function() {
        var valid = this.validationMessage === '';
        return {
          valid: valid,
          valueMissing: !valid && this.required && this.value === '',
          customError: !valid && !!this.__oasis_custom
        };
      }
    },
    willValidate: {
      get: function() { return !__oasis_disabled(this.__oasis_node_id) && !this.readOnly; }
    },
    selectionStart: {
      get: function() { return __selection(this)[0]; },
      set: function(v) { this.setSelectionRange(v, Math.max(v, this.selectionEnd)); }
    },
    selectionEnd: {
      get: function() { return __selection(this)[1]; },
      set: function(v) { this.setSelectionRange(Math.min(this.selectionStart, v), v); }
    },
    // -- <template> --
    content: {
      get: function() {
        if (__local(this) !== 'template') return this.getAttribute('content') || '';
        var self = this;
        return __stash(this, '__oasis_content', function() {
          var frag = document.createDocumentFragment();
          while (self.firstChild) frag.appendChild(self.firstChild);
          return frag;
        });
      },
      set: function(v) { this.setAttribute('content', v); }
    },
    type: {
      get: function() {
        var t = this.getAttribute('type');
        if (t) return t.toLowerCase();
        var tag = __local(this);
        if (tag === 'input') return 'text';
        if (tag === 'button') return 'submit';
        if (tag === 'select') return this.hasAttribute('multiple') ? 'select-multiple' : 'select-one';
        if (tag === 'textarea') return 'textarea';
        return '';
      },
      set: function(v) { this.setAttribute('type', v); }
    },
    htmlFor: {
      get: function() { return this.getAttribute('for') || ''; },
      set: function(v) { this.setAttribute('for', v); }
    }
  });
  // The selection in a text control: known for the one with the focus.
  function __selection(el) {
    if (__oasis_focus() === el.__oasis_node_id) return __oasis_selection();
    var end = String(el.value).length;
    return [end, end];
  }
  Element.prototype.setSelectionRange = function(start, end) {
    if (__oasis_focus() !== this.__oasis_node_id) return;
    __oasis_select(Math.max(start | 0, 0), Math.max(end | 0, 0));
  };
  Element.prototype.select = function() {
    this.focus();
    this.setSelectionRange(0, String(this.value).length);
  };
  Element.prototype.setCustomValidity = function(message) {
    __stash(this, '__oasis_custom', function() { return true; });
    __oasis_set_problem(this.__oasis_node_id, 0, String(message));
  };
  function __controls(form) { return __wrap_all(__oasis_controls(form.__oasis_node_id) || []); }
  Element.prototype.checkValidity = function() {
    var all = __local(this) === 'form' ? __controls(this) : [this], ok = true;
    all.forEach(function(c) {
      if (!c.validationMessage) return;
      ok = false;
      __dispatch(c, new Event('invalid', {cancelable: true}));
    });
    return ok;
  };
  Element.prototype.reportValidity = function() {
    var ok = this.checkValidity();
    if (!ok) {
      var bad = __local(this) === 'form'
        ? __controls(this).filter(function(c) { return c.validationMessage; })[0] : this;
      if (bad) {
        bad.focus();
        __oasis_ask('notice', -1, bad.validationMessage);
      }
    }
    return ok;
  };
  Element.prototype.stepUp = function(n) {
    this.value = String((Number(this.value) || 0) +
      (n === undefined ? 1 : n) * (Number(this.getAttribute('step')) || 1));
  };
  Element.prototype.stepDown = function(n) { this.stepUp(n === undefined ? -1 : -n); };

  // An address in an attribute, made absolute.
  function __absolute(el, attr) {
    var v = el.getAttribute(attr);
    if (v === null) return '';
    var u = __oasis_url(v, document.baseURI);
    return u ? __join_url(u) : v;
  }
  function __join_url(u) {
    if (u[0] === 'javascript' || u[0] === 'data' || u[0] === 'mailto' || u[0] === 'about') {
      return u[0] + ':' + u[1] + u[3] + u[4] + u[5];
    }
    return u[0] + '://' + u[1] + (u[2] ? ':' + u[2] : '') + (u[3] || '/') + u[4] + u[5];
  }
  ['href', 'src', 'action'].forEach(function(attr) {
    var d = {};
    d[attr] = {
      get: function() { return __absolute(this, attr); },
      set: function(v) { this.setAttribute(attr, v); }
    };
    __props(Element.prototype, d);
  });
  // Number attributes.
  [['maxLength', 'maxlength', -1], ['minLength', 'minlength', -1], ['size', 'size', 20],
   ['rows', 'rows', 2], ['cols', 'cols', 20], ['colSpan', 'colspan', 1],
   ['rowSpan', 'rowspan', 1]].forEach(function(p) {
    var d = {};
    d[p[0]] = {
      get: function() { var n = parseInt(this.getAttribute(p[1]), 10); return isNaN(n) ? p[2] : n; },
      set: function(v) { this.setAttribute(p[1], v | 0); }
    };
    __props(Element.prototype, d);
  });
  __props(Element.prototype, {
    tabIndex: {
      get: function() {
        var n = parseInt(this.getAttribute('tabindex'), 10);
        if (!isNaN(n)) return n;
        return __oasis_focusable(this.__oasis_node_id) ? 0 : -1;
      },
      set: function(v) { this.setAttribute('tabindex', v | 0); }
    },
    contentEditable: { get: function() { return 'inherit'; }, set: function() {} },
    isContentEditable: { get: function() { return false; } }
  });
  // Plain string / boolean attribute reflection.
  ['name', 'title', 'alt', 'placeholder', 'rel', 'target', 'lang', 'method', 'role',
   'min', 'max', 'step', 'pattern', 'autocomplete', 'enctype', 'dir', 'scope'].forEach(function(attr) {
    var d = {};
    d[attr] = {
      get: function() { return this.getAttribute(attr) || ''; },
      set: function(v) { this.setAttribute(attr, v); }
    };
    __props(Element.prototype, d);
  });
  [['disabled', 'disabled'], ['hidden', 'hidden'], ['open', 'open'],
   ['required', 'required'], ['readOnly', 'readonly'], ['multiple', 'multiple'],
   ['autofocus', 'autofocus'], ['noValidate', 'novalidate'], ['draggable', 'draggable']
  ].forEach(function(pair) {
    var d = {};
    d[pair[0]] = {
      get: function() { return this.hasAttribute(pair[1]); },
      set: function(v) { this.toggleAttribute(pair[1], !!v); }
    };
    __props(Element.prototype, d);
  });

  Element.prototype.getAttribute = function(name) {
    var v = __oasis_getattr(this.__oasis_node_id, String(name));
    return v === undefined ? null : v;
  };
  Element.prototype.setAttribute = function(name, value) {
    __oasis_setattr(this.__oasis_node_id, String(name), String(value));
  };
  Element.prototype.removeAttribute = function(name) {
    __oasis_rmattr(this.__oasis_node_id, String(name));
  };
  Element.prototype.hasAttribute = function(name) {
    return __oasis_getattr(this.__oasis_node_id, String(name)) !== undefined;
  };
  Element.prototype.hasAttributes = function() {
    return __oasis_attrs(this.__oasis_node_id).length > 0;
  };
  Element.prototype.getAttributeNames = function() {
    var a = __oasis_attrs(this.__oasis_node_id), out = [];
    for (var i = 0; i < a.length; i += 2) out.push(a[i]);
    return out;
  };
  Element.prototype.toggleAttribute = function(name, force) {
    var has = this.hasAttribute(name);
    if (force === true || (force === undefined && !has)) {
      if (!has) this.setAttribute(name, '');
      return true;
    }
    if (has) this.removeAttribute(name);
    return false;
  };
  Element.prototype.matches = function(sel) {
    var r = __oasis_matches(this.__oasis_node_id, String(sel));
    if (r < 0) {
      throw new DOMException("'" + sel + "' is not a valid selector.", 'SyntaxError');
    }
    return r === 1;
  };
  Element.prototype.webkitMatchesSelector = Element.prototype.matches;
  Element.prototype.msMatchesSelector = Element.prototype.matches;
  Element.prototype.closest = function(sel) {
    sel = String(sel);
    var n = this.__oasis_node_id;
    while (n >= 0 && __oasis_node_type(n) === 1) {
      var r = __oasis_matches(n, sel);
      if (r < 0) {
        throw new DOMException("'" + sel + "' is not a valid selector.", 'SyntaxError');
      }
      if (r === 1) return __wrap(n);
      n = __oasis_parent_node(n);
    }
    return null;
  };
  function __adjacent(el, where, nodeId) {
    var nid = el.__oasis_node_id;
    var parent = __oasis_parent_node(nid);
    switch (String(where).toLowerCase()) {
      case 'beforebegin':
        if (parent < 0) return false;
        __check(__oasis_insertbefore(parent, nodeId, nid));
        return true;
      case 'afterbegin':
        var first = __oasis_child_nodes(nid);
        __check(__oasis_insertbefore(nid, nodeId, first.length ? first[0] : -1));
        return true;
      case 'beforeend':
        __check(__oasis_append(nid, nodeId));
        return true;
      case 'afterend':
        if (parent < 0) return false;
        __check(__oasis_insertbefore(parent, nodeId, __oasis_sibling(nid, 1, false)));
        return true;
    }
    throw new DOMException(
      "The value provided ('" + where + "') is not one of 'beforeBegin', 'afterBegin', " +
      "'beforeEnd', or 'afterEnd'.", 'SyntaxError');
  }
  Element.prototype.insertAdjacentHTML = function(where, html) {
    var frag = __new_id(__oasis_parse_fragment(String(html)));
    try {
      __adjacent(this, where, frag);
    } finally {
      __oasis_discard_fragment(frag);
      __sync_freed();
    }
  };
  Element.prototype.insertAdjacentElement = function(where, el) {
    return __adjacent(this, where, __id(el)) ? el : null;
  };
  Element.prototype.insertAdjacentText = function(where, text) {
    __adjacent(this, where, __id(document.createTextNode(String(text))));
  };
  // -- Clicks by script -------------------------------------------------
  // `el.click()` and dispatched `click` events do what a click by the user
  // does.
  function __is_box(el) {
    return __local(el) === 'input' && (el.type === 'checkbox' || el.type === 'radio');
  }
  function __click(el, evt) {
    if (__is_box(el)) {
      if (__oasis_disabled(el.__oasis_node_id)) return true;
      var was = el.checked, other = null;
      if (el.type === 'radio' && el.name) {
        other = (el.form || document).querySelectorAll('input').filter(function(r) {
          return r !== el && r.type === 'radio' && r.name === el.name && r.checked &&
            r.form === el.form;
        })[0];
      }
      el.checked = el.type === 'radio' || !was;
      if (!__dispatch(el, evt)) {
        el.checked = was;
        if (other) other.checked = true;
        return false;
      }
      if (el.checked !== was && el.isConnected) {
        __dispatch(el, new Event('input', {bubbles: true}));
        __dispatch(el, new Event('change', {bubbles: true}));
      }
      return true;
    }
    if (!__dispatch(el, evt)) return false;
    for (var n = el; n && n.nodeType === 1; n = n.parentNode) {
      var tag = __local(n);
      if (tag === 'a' && n.hasAttribute('href')) {
        location.assign(n.href);
        return true;
      }
      if (tag === 'button' || tag === 'input') {
        var form = n.form;
        if (!form || __oasis_disabled(n.__oasis_node_id)) return true;
        if (n.type === 'submit' || n.type === 'image') {
          HTMLFormElement.prototype.requestSubmit.call(form, n);
        } else if (n.type === 'reset') {
          HTMLFormElement.prototype.reset.call(form);
        }
        return true;
      }
      if (tag === 'label') {
        var c = n.control;
        if (c && c !== el) { c.focus(); c.click(); }
        return true;
      }
      if (tag === 'summary' && n.parentElement && __local(n.parentElement) === 'details') {
        n.parentElement.open = !n.parentElement.open;
        __dispatch(n.parentElement, new Event('toggle'));
        return true;
      }
      if (tag === 'select' || tag === 'textarea') return true;
    }
    return true;
  }
  Element.prototype.click = function() {
    if (__oasis_disabled(this.__oasis_node_id)) return;
    __click(this, new MouseEvent('click', {bubbles: true, cancelable: true, composed: true}));
  };

  // -- Focus --------------------------------------------------------------
  // Move the focus, telling the page. The host uses it too.
  function __move_focus(to) {
    var old = __oasis_focus();
    if (old === to) return;
    var from = __wrap(old), target = __wrap(to);
    __oasis_focus_set(to);
    if (from && from.isConnected) {
      __dispatch(from, new FocusEvent('blur', {relatedTarget: target}));
      __dispatch(from, new FocusEvent('focusout', {bubbles: true, relatedTarget: target}));
    }
    // (Unless a listener moved it on.)
    if (target && __oasis_focus() === to) {
      __dispatch(target, new FocusEvent('focus', {relatedTarget: from}));
      __dispatch(target, new FocusEvent('focusin', {bubbles: true, relatedTarget: from}));
    }
  }
  Element.prototype.focus = function() {
    if (this.isConnected && __oasis_focusable(this.__oasis_node_id)) {
      __move_focus(this.__oasis_node_id);
    }
  };
  Element.prototype.blur = function() {
    if (__oasis_focus() === this.__oasis_node_id) __move_focus(-1);
  };

  // -- Dialogs --------------------------------------------------------------
  Element.prototype.show = Element.prototype.showModal = function() {
    this.open = true;
    var first = this.querySelector('[autofocus], input, button, select, textarea, a[href]');
    if (first) first.focus();
  };
  Element.prototype.close = function(value) {
    if (!this.open) return;
    if (value !== undefined) this.returnValue = String(value);
    this.open = false;
    __dispatch(this, new Event('close'));
  };

  // -- Events ----------------------------------------------------------
  function Event(type, init) {
    init = init || {};
    this.type = String(type);
    this.bubbles = !!init.bubbles;
    this.cancelable = !!init.cancelable;
    this.composed = !!init.composed;
    this.defaultPrevented = false;
    this.target = null;
    this.srcElement = null;
    this.currentTarget = null;
    this.eventPhase = 0;
    this.isTrusted = false;
    this.cancelBubble = false;
    this.returnValue = true;
    this.timeStamp = Date.now();
    Object.defineProperty(this, '_stop', {value: false, writable: true});
    Object.defineProperty(this, '_stopImm', {value: false, writable: true});
    Object.defineProperty(this, '_path', {value: [], writable: true});
  }
  Event.NONE = 0;
  Event.CAPTURING_PHASE = 1;
  Event.AT_TARGET = 2;
  Event.BUBBLING_PHASE = 3;
  Event.prototype.stopPropagation = function() {
    this._stop = true;
    this.cancelBubble = true;
  };
  Event.prototype.stopImmediatePropagation = function() {
    this._stop = true;
    this._stopImm = true;
    this.cancelBubble = true;
  };
  Event.prototype.preventDefault = function() {
    if (this.cancelable) {
      this.defaultPrevented = true;
      this.returnValue = false;
    }
  };
  Event.prototype.composedPath = function() { return this._path.slice(); };
  Event.prototype.initEvent = function(type, bubbles, cancelable) {
    this.type = String(type);
    this.bubbles = !!bubbles;
    this.cancelable = !!cancelable;
  };

  // Event subclasses: copy recognised init-dict fields (with defaults).
  function __event_class(base, defaults) {
    function E(type, init) {
      base.call(this, type, init);
      init = init || {};
      for (var k in defaults) this[k] = init[k] !== undefined ? init[k] : defaults[k];
    }
    E.prototype = Object.create(base.prototype);
    E.prototype.constructor = E;
    return E;
  }
  var MODS = {ctrlKey: false, shiftKey: false, altKey: false, metaKey: false};
  function __with(a, b) {
    var o = {};
    for (var k in a) o[k] = a[k];
    for (var j in b) o[j] = b[j];
    return o;
  }
  var CustomEvent = __event_class(Event, {detail: null});
  CustomEvent.prototype.initCustomEvent = function(type, bubbles, cancelable, detail) {
    this.initEvent(type, bubbles, cancelable);
    this.detail = detail;
  };
  var UIEvent = __event_class(Event, {detail: 0, view: null});
  var MouseEvent = __event_class(UIEvent, __with(MODS, {
    clientX: 0, clientY: 0, screenX: 0, screenY: 0, pageX: 0, pageY: 0,
    offsetX: 0, offsetY: 0, button: 0, buttons: 0, relatedTarget: null
  }));
  var KeyboardEvent = __event_class(UIEvent, __with(MODS, {
    key: '', code: '', location: 0, repeat: false, isComposing: false
  }));
  var FocusEvent = __event_class(UIEvent, {relatedTarget: null});
  var InputEvent = __event_class(UIEvent, {data: null, inputType: '', isComposing: false});

  function __key(node) { return node === globalThis ? 'w' : node.__oasis_node_id; }
  // The listeners of a target by type: the window's and those of nodes are
  // in `__listeners` (wrappers come and go), others keep their own.
  function __listeners_of(target, create) {
    var key = __key(target);
    if (key !== undefined) {
      return __listeners[key] || (create ? __listeners[key] = Object.create(null) : undefined);
    }
    if (create && !target.__listeners) {
      Object.defineProperty(target, '__listeners', {value: Object.create(null)});
    }
    return target.__listeners;
  }

  function __parse_opts(opts) {
    var c = false, o = false, p = false;
    if (opts === true || opts === false) { c = opts; }
    else if (opts && typeof opts === 'object') {
      c = !!opts.capture; o = !!opts.once; p = !!opts.passive;
    }
    return {capture: c, once: o, passive: p};
  }

  function __add_listener(node, type, fn, opts) {
    if (!fn) return;
    var o = __parse_opts(opts);
    var map = __listeners_of(node, true);
    var arr = map[type] || (map[type] = []);
    __used[type] = true;
    for (var i = 0; i < arr.length; i++) {
      if (arr[i].fn === fn && arr[i].capture === o.capture) return;
    }
    var entry = {fn: fn, once: o.once, capture: o.capture, passive: o.passive, removed: false};
    arr.push(entry);
    if (opts && typeof opts === 'object' && opts.signal &&
        typeof opts.signal.addEventListener === 'function') {
      opts.signal.addEventListener('abort', function() {
        __remove_listener(node, type, fn, o.capture);
      });
    }
  }

  function __remove_listener(node, type, fn, capture) {
    var map = __listeners_of(node);
    var arr = map && map[type];
    if (!arr) return;
    for (var i = 0; i < arr.length; i++) {
      if (arr[i].fn === fn && arr[i].capture === capture) {
        arr[i].removed = true;
        arr.splice(i, 1);
        return;
      }
    }
  }

  function __report(err) {
    try {
      if (typeof console !== 'undefined' && console.error) {
        console.error('Uncaught ' + (err && err.stack ? err + '\n' + err.stack : err));
      }
    } catch (e) { /* ignore */ }
  }

  function __call(fn, self, evt) {
    try {
      if (typeof fn === 'function') return fn.call(self, evt);
      if (fn && typeof fn.handleEvent === 'function') return fn.handleEvent(evt);
    } catch (err) {
      // A throwing listener must not stop the others (matches browsers).
      // Watchdog interrupts are uncatchable and still propagate.
      __report(err);
    }
    return undefined;
  }

  // phase: 1 = capture, 2 = at target, 3 = bubble.
  function __invoke(node, evt, phase) {
    var map = __listeners_of(node);
    var arr = map && map[evt.type];
    evt.currentTarget = node;
    evt.eventPhase = phase;
    if (arr && arr.length) {
      var snap = arr.slice();
      for (var i = 0; i < snap.length; i++) {
        var e = snap[i];
        if (e.removed) continue;
        if ((phase === 1 && !e.capture) || (phase === 3 && e.capture)) continue;
        if (e.once) __remove_listener(node, evt.type, e.fn, e.capture);
        __call(e.fn, node, evt);
        if (evt._stopImm) return;
      }
    }
    // `el.onclick = fn` / `window.onload = fn` / `onclick="..."` handlers.
    if (phase !== 1) {
      var h = node['on' + evt.type];
      if (typeof h === 'function' && __call(h, node, evt) === false) evt.preventDefault();
    }
  }

  // -- Event handler attributes and properties ----------------------------
  // key -> attribute name -> {fn, source}: `source` is that of the
  // attribute it was compiled from, undefined for one set by a script.
  var __inline = Object.create(null);
  function __body_is_window(node) {
    return node !== globalThis && __oasis_tagname(node.__oasis_node_id) === 'BODY';
  }
  function __handler(node, name) {
    var key = __key(node), map = __inline[key], entry = map && map[name];
    if (entry && entry.source === undefined) return entry.fn;
    if (node === globalThis) return null;
    var source = __oasis_getattr(node.__oasis_node_id, name);
    if (source === undefined) return null;
    if (!entry || entry.source !== source) {
      // Set by a script after the page was loaded.
      globalThis.__oasis_compiled = null;
      try {
        __oasis_handler(node.__oasis_node_id, name);
      } catch (e) {
        __report(e);
      }
      entry = {fn: globalThis.__oasis_compiled, source: source};
      map = map || (__inline[key] = Object.create(null));
      map[name] = entry;
    }
    return entry.fn;
  }
  function __set_handler(node, name, fn) {
    var key = __key(node), map = __inline[key] || (__inline[key] = Object.create(null));
    fn = typeof fn === 'function' ? fn : null;
    map[name] = {fn: fn, source: undefined};
    if (fn) __used[name.slice(2)] = true;
  }
  // The host compiled the attribute `name` of a parsed element.
  globalThis.__oasis_inline = function(nid, name) {
    var fn = globalThis.__oasis_compiled;
    var node = __wrap(nid);
    // `<body onload>` and the like are handlers of the window.
    if (__body_is_window(node) && /^on(load|scroll|resize|hashchange|popstate)$/.test(name)) {
      if (!__handler(globalThis, name)) __set_handler(globalThis, name, fn);
      fn = null;
    }
    var map = __inline[nid] || (__inline[nid] = Object.create(null));
    if (map[name] && map[name].source === undefined) return;
    map[name] = {fn: fn, source: __oasis_getattr(nid, name)};
    __used[name.slice(2)] = true;
  };
  // Event types someone listens to, for those that come often.
  var __used = Object.create(null);
  ('abort animationend blur cancel change click close contextmenu dblclick error focus ' +
   'focusin focusout hashchange input invalid keydown keypress keyup load message mousedown ' +
   'mouseenter mouseleave mousemove mouseout mouseover mouseup pointerdown pointerup popstate ' +
   'reset resize scroll select submit toggle touchend touchstart transitionend wheel'
  ).split(' ').forEach(function(type) {
    [HTMLElement.prototype, Document.prototype, globalThis].forEach(function(target) {
      Object.defineProperty(target, 'on' + type, {
        get: function() { return __handler(this === undefined ? globalThis : this, 'on' + type); },
        set: function(fn) { __set_handler(this === undefined ? globalThis : this, 'on' + type, fn); },
        configurable: true
      });
    });
  });

  function __dispatch(target, evt) {
    evt.target = target;
    evt.srcElement = target;
    evt._stop = false;
    evt._stopImm = false;
    // Ancestors, nearest first; connected nodes end at document, window.
    var path = [];
    if (target.__oasis_node_id !== undefined) {
      var p = __oasis_parent_node(target.__oasis_node_id);
      while (p >= 0) {
        var w = __wrap(p);
        if (w) path.push(w);
        p = __oasis_parent_node(p);
      }
      var top = path.length ? path[path.length - 1] : target;
      if (top === document && evt.type !== 'load') path.push(globalThis);
    }
    evt._path = [target].concat(path);
    var i;
    for (i = path.length - 1; i >= 0 && !evt._stop; i--) __invoke(path[i], evt, 1);
    if (!evt._stop) __invoke(target, evt, 2);
    if (evt.bubbles) {
      for (i = 0; i < path.length && !evt._stop; i++) __invoke(path[i], evt, 3);
    }
    evt.currentTarget = null;
    evt.eventPhase = 0;
    return !evt.defaultPrevented;
  }

  // Accept real Events, bare type strings and legacy `{type: ...}`
  // objects (given Event behaviour in place).
  function __as_event(evt) {
    if (typeof evt === 'string') return new Event(evt);
    if (!evt || typeof evt.type !== 'string') {
      throw new TypeError("Failed to execute 'dispatchEvent': parameter 1 is not an Event.");
    }
    if (!(evt instanceof Event)) {
      var proto = Event.prototype;
      ['stopPropagation', 'stopImmediatePropagation', 'preventDefault', 'composedPath']
        .forEach(function(m) { if (typeof evt[m] !== 'function') evt[m] = proto[m]; });
      if (evt.defaultPrevented === undefined) evt.defaultPrevented = false;
      if (evt.cancelable === undefined) evt.cancelable = true;
    }
    return evt;
  }

  // (Called without a target, these are the window's.)
  EventTarget.prototype.addEventListener = function(type, fn, opts) {
    __add_listener(this || globalThis, String(type), fn, opts);
  };
  EventTarget.prototype.removeEventListener = function(type, fn, opts) {
    __remove_listener(this || globalThis, String(type), fn, __parse_opts(opts).capture);
  };
  EventTarget.prototype.dispatchEvent = function(evt) {
    return __dispatch(this || globalThis, __as_event(evt));
  };
  Node.prototype.dispatchEvent = function(evt) {
    evt = __as_event(evt);
    if (evt.type === 'click' && this.nodeType === 1) return __click(this, evt);
    return __dispatch(this, evt);
  };

  function __host_event(type, init) {
    if (/^(click|dblclick|contextmenu|mouse|pointer)/.test(type)) {
      return new MouseEvent(type, init);
    }
    if (/^key/.test(type)) return new KeyboardEvent(type, init);
    if (type === 'input') return new InputEvent(type, init);
    return new Event(type, init);
  }

  // Target-only (non-bubbling) dispatch helper for Rust callers.
  globalThis.__oasis_dispatch_event = function(nid, type, detail) {
    var target = __wrap(nid);
    if (!target) return false;
    var evt = __host_event(type, {cancelable: true});
    evt.isTrusted = true;
    evt.detail = detail === undefined ? null : detail;
    __dispatch(target, evt);
    return evt.defaultPrevented;
  };

  // Dispatch with capture, target, and bubble phases. Returns whether
  // the default action was prevented, so the Rust side can skip
  // follow-up behaviours like link navigation when the page says
  // "return false" from an inline onclick handler.
  globalThis.__oasis_dispatch_with_bubbling = function(nid, type, detail) {
    var target = __wrap(nid);
    if (!target) return false;
    var init = {bubbles: true, cancelable: true};
    if (detail && typeof detail === 'object') {
      for (var k in detail) {
        if (Object.prototype.hasOwnProperty.call(detail, k)) init[k] = detail[k];
      }
    }
    var evt = __host_event(type, init);
    evt.isTrusted = true;
    if (detail && typeof detail === 'object') {
      for (var j in detail) {
        if (Object.prototype.hasOwnProperty.call(detail, j)) evt[j] = detail[j];
      }
    }
    if (evt.detail === undefined || evt.detail === 0) evt.detail = detail || null;
    __dispatch(target, evt);
    return evt.defaultPrevented;
  };

  // The host's entry point for what the user does: `init` is JSON.
  var QUIET = /^(focus|blur|mouseenter|mouseleave|toggle|close|invalid|load|cancel)$/;
  var FINAL = /^(input|change|toggle|close|scroll|load|mouseenter|mouseleave)$/;
  // Whether the user is doing something right now.
  globalThis.__oasis_fire = function(nid, type, init) {
    var target = nid < 0 ? globalThis : __wrap(nid);
    if (!target) return false;
    init = JSON.parse(init);
    init.bubbles = !QUIET.test(type);
    init.cancelable = !FINAL.test(type);
    if (init.clientX !== undefined) {
      var view = __oasis_view();
      init.pageX = init.clientX + view[2];
      init.pageY = init.clientY + view[3];
      if (target.nodeType === 1) {
        var box = __oasis_box(nid);
        init.offsetX = init.pageX - box[0];
        init.offsetY = init.pageY - box[1];
      }
    }
    var evt;
    if (type === 'submit') {
      evt = new Event(type, init);
      evt.submitter = __wrap(init.submitter);
    } else {
      evt = __host_event(type, init);
    }
    evt.isTrusted = true;
    return !__dispatch(target, evt);
  };
  globalThis.__oasis_set_focus = function(nid) { __move_focus(nid); return false; };

  // The pointer is over `nid` (-1: over nothing).
  var __pointer = null;
  globalThis.__oasis_pointer = function(nid, x, y) {
    var to = __wrap(nid), from = __pointer;
    if (from && !(from.__oasis_node_id >= 0)) from = null;
    if (to === from && !__used.mousemove) return false;
    var send = function(node, type, related, bubbles) {
      var evt = new MouseEvent(type, {
        bubbles: bubbles, cancelable: bubbles, clientX: x, clientY: y, relatedTarget: related
      });
      evt.isTrusted = true;
      __dispatch(node, evt);
    };
    if (to !== from) {
      __pointer = to;
      if (from) {
        send(from, 'mouseout', to, true);
        for (var a = from; a && a.nodeType === 1 && !(to && a.contains(to)); a = a.parentNode) {
          send(a, 'mouseleave', to, false);
        }
      }
      if (to) {
        send(to, 'mouseover', from, true);
        var entered = [];
        for (var b = to; b && b.nodeType === 1 && !(from && b.contains(from)); b = b.parentNode) {
          entered.unshift(b);
        }
        entered.forEach(function(n) { send(n, 'mouseenter', from, false); });
      }
    }
    if (to && __used.mousemove) send(to, 'mousemove', null, true);
    return false;
  };

  // -- document ----------------------------------------------------------
  var __ready_state = 'loading';
  var document = Object.create(Document.prototype);
  Object.defineProperty(document, '__oasis_node_id', {value: __ROOT});
  __cache[__ROOT] = document;

  document.getElementById = function(id) {
    return __wrap(__oasis_getbyid(String(id)));
  };
  document.getElementsByName = function(name) {
    name = String(name);
    return this.getElementsByTagName('*').filter(function(el) {
      return el.getAttribute('name') === name;
    });
  };
  document.createElement = function(tag) {
    return __created(__oasis_create(String(tag).toLowerCase()));
  };
  document.createElementNS = function(ns, qname) {
    var local = String(qname);
    var colon = local.indexOf(':');
    if (colon >= 0) local = local.slice(colon + 1);
    return __created(__oasis_create(local.toLowerCase()));
  };
  document.createTextNode = function(text) {
    return __created(__oasis_createtext(String(text)));
  };
  document.createComment = function(text) {
    return __created(__oasis_create_comment(String(text)));
  };
  document.createDocumentFragment = function() {
    return __created(__oasis_create_fragment());
  };
  document.createEvent = function(kind) {
    var k = String(kind).toLowerCase();
    if (k === 'customevent') return new CustomEvent('');
    if (k === 'mouseevent' || k === 'mouseevents') return new MouseEvent('');
    if (k === 'keyboardevent') return new KeyboardEvent('');
    return new Event('');
  };
  document.hasFocus = function() { return true; };

  __props(document, {
    documentElement: {
      get: function() {
        var ids = __oasis_children(__ROOT);
        return ids.length ? __wrap(ids[0]) : null;
      }
    },
    head: { get: function() { return __wrap(__oasis_head()); } },
    body: { get: function() { return __wrap(__oasis_body()); } },
    activeElement: {
      get: function() {
        var el = __wrap(__oasis_focus());
        return el && el.isConnected ? el : this.body;
      }
    },
    baseURI: {
      get: function() {
        var base = this.querySelector('base[href]'), here = __oasis_location();
        var u = base && __oasis_url(base.getAttribute('href'), here);
        return u ? __join_url(u) : here;
      }
    },
    title: {
      get: function() { return __oasis_title(); },
      set: function(v) {
        __oasis_settitle(String(v));
        __sync_freed();
      }
    },
    readyState: { get: function() { return __ready_state; } },
    URL: { get: function() { return __oasis_location(); } },
    documentURI: { get: function() { return __oasis_location(); } },
    location: {
      get: function() { return globalThis.location; },
      set: function(v) { __oasis_location_assign(String(v)); }
    },
    defaultView: { get: function() { return globalThis; } },
    characterSet: { get: function() { return 'UTF-8'; } },
    compatMode: { get: function() { return 'CSS1Compat'; } },
    visibilityState: { get: function() { return 'visible'; } },
    hidden: { get: function() { return false; } }
  });

  // Page lifecycle, called by the host once parser-inserted scripts
  // have run: readystatechange(interactive) -> DOMContentLoaded
  // (bubbles to window) -> readystatechange(complete) -> window load.
  globalThis.__oasis_fire_lifecycle = function() {
    if (__ready_state !== 'loading') return;
    __ready_state = 'interactive';
    __dispatch(document, new Event('readystatechange'));
    __dispatch(document, new Event('DOMContentLoaded', {bubbles: true}));
    __ready_state = 'complete';
    __dispatch(document, new Event('readystatechange'));
    __dispatch(globalThis, new Event('load'));
  };

  globalThis.document = document;
  globalThis.EventTarget = EventTarget;
  globalThis.Node = Node;
  globalThis.CharacterData = CharacterData;
  globalThis.Text = Text;
  globalThis.Comment = Comment;
  globalThis.Element = Element;
  globalThis.HTMLElement = HTMLElement;
  globalThis.DocumentFragment = DocumentFragment;
  globalThis.Document = Document;
  globalThis.HTMLDocument = Document;
  globalThis.DOMTokenList = DOMTokenList;
  globalThis.Event = Event;
  globalThis.CustomEvent = CustomEvent;
  globalThis.UIEvent = UIEvent;
  globalThis.MouseEvent = MouseEvent;
  globalThis.KeyboardEvent = KeyboardEvent;
  globalThis.FocusEvent = FocusEvent;
  globalThis.InputEvent = InputEvent;
  globalThis.window = globalThis;
  globalThis.self = globalThis;

  // -- window as an event target ------------------------------------------
  ['addEventListener', 'removeEventListener', 'dispatchEvent'].forEach(function(name) {
    globalThis[name] = EventTarget.prototype[name];
  });

  // -- requestAnimationFrame (timer-backed, ~60 Hz) ------------------------
  var __time_origin = Date.now();
  if (typeof globalThis.performance === 'undefined') {
    globalThis.performance = {
      timeOrigin: __time_origin,
      now: function() { return Date.now() - __time_origin; }
    };
  }
  if (typeof setTimeout === 'function') {
    globalThis.requestAnimationFrame = function(cb) {
      return setTimeout(function() { cb(performance.now()); }, 16);
    };
    globalThis.cancelAnimationFrame = function(id) { clearTimeout(id); };
  }

  // -- fetch API --
  // `fetch` / `Response` / `Headers` come from oasis-js (real Promises);
  // js_dom/fetch.rs binds the page's origin-aware transport behind them.

  // -- localStorage / sessionStorage --
  // kind: 0 = localStorage, 1 = sessionStorage (separate, per-origin
  // backing stores). Missing keys come back as null; "" is a real value.
  var __make_storage = function(kind) {
    return {
      getItem: function(k) {
        var v = __oasis_storage_get(kind, String(k));
        return v === undefined ? null : v;
      },
      setItem: function(k, v) {
        if (!__oasis_storage_set(kind, String(k), String(v))) {
          throw new DOMException(
            "Failed to execute 'setItem' on 'Storage': quota exceeded",
            'QuotaExceededError');
        }
      },
      removeItem: function(k) { __oasis_storage_remove(kind, String(k)); },
      clear: function() { __oasis_storage_clear(kind); },
      key: function(i) {
        var k = __oasis_storage_key(kind, Number(i) | 0);
        return k === undefined ? null : k;
      },
      get length() { return __oasis_storage_length(kind); }
    };
  };
  globalThis.localStorage = __make_storage(0);
  globalThis.sessionStorage = __make_storage(1);

  // -- document.cookie --
  Object.defineProperty(document, 'cookie', {
    get: function() { return __oasis_cookie_get(); },
    set: function(v) { __oasis_cookie_set(String(v)); },
    configurable: true
  });

  // For window.js, which removes it.
  globalThis.__oasis_internals = {
    wrap: __wrap, wrapAll: __wrap_all, props: __props, dispatch: __dispatch, id: __id,
    observe: __observe, joinUrl: __join_url, elementClass: __element_class,
    eventClass: __event_class, controls: __controls, stash: __stash, local: __local
  };
})();
