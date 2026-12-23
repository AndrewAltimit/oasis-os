// The parts of the browser API around the DOM (bootstrap.js): element
// classes and collections, addresses and history, forms' data, observers,
// dialogs and other things of the window.
(function() {
  "use strict";

  var I = globalThis.__oasis_internals;
  delete globalThis.__oasis_internals;
  var define = function(name, value) {
    if (globalThis[name] === undefined) globalThis[name] = value;
  };
  // Make the instances of `C` event targets.
  function target(C) {
    C.prototype = Object.create(EventTarget.prototype);
    Object.defineProperty(C.prototype, 'constructor', {value: C, writable: true});
  }
  function later(fn) { Promise.resolve().then(fn); }

  // -- Element classes -------------------------------------------------
  // `value` and `checked` are also on the classes themselves, where
  // libraries look for them.
  function own(C, names) {
    names.forEach(function(n) {
      Object.defineProperty(C.prototype, n, Object.getOwnPropertyDescriptor(Element.prototype, n));
    });
  }
  own(I.elementClass('HTMLInputElement', ['input']), ['value', 'checked']);
  own(I.elementClass('HTMLTextAreaElement', ['textarea']), ['value']);
  own(I.elementClass('HTMLSelectElement', ['select']), ['value']);
  own(I.elementClass('HTMLOptionElement', ['option']), ['selected']);
  [['HTMLButtonElement', 'button'], ['HTMLAnchorElement', 'a'], ['HTMLLabelElement', 'label'],
   ['HTMLImageElement', 'img'], ['HTMLDivElement', 'div'], ['HTMLSpanElement', 'span'],
   ['HTMLParagraphElement', 'p'], ['HTMLUListElement', 'ul'], ['HTMLOListElement', 'ol'],
   ['HTMLLIElement', 'li'], ['HTMLTableElement', 'table'], ['HTMLTableRowElement', 'tr'],
   ['HTMLTableSectionElement', 'thead tbody tfoot'], ['HTMLTableCellElement', 'td th'],
   ['HTMLTemplateElement', 'template'], ['HTMLDialogElement', 'dialog'],
   ['HTMLDetailsElement', 'details'], ['HTMLCanvasElement', 'canvas'],
   ['HTMLScriptElement', 'script'], ['HTMLStyleElement', 'style'], ['HTMLLinkElement', 'link'],
   ['HTMLMetaElement', 'meta'], ['HTMLBodyElement', 'body'], ['HTMLHtmlElement', 'html'],
   ['HTMLHeadElement', 'head'], ['HTMLHeadingElement', 'h1 h2 h3 h4 h5 h6'],
   ['HTMLFieldSetElement', 'fieldset'], ['HTMLMediaElement', ''],
   ['HTMLIFrameElement', 'iframe'], ['SVGElement', 'svg path g circle rect line text']
  ].forEach(function(c) { I.elementClass(c[0], c[1].split(' ')); });
  define('NodeList', Array);
  define('HTMLCollection', Array);

  // -- <form> ------------------------------------------------------------
  // Its controls are properties of it, by name or id.
  var Form = I.elementClass('HTMLFormElement', ['form']);
  function named(form, name) {
    var found = I.controls(form).filter(function(c) {
      return c.getAttribute('name') === name || c.getAttribute('id') === name;
    });
    if (!found.length) return undefined;
    if (found.length === 1) return found[0];
    // Several radio buttons: the group has a value.
    var group = I.wrapAll(found.map(I.id));
    Object.defineProperty(group, 'value', {
      get: function() {
        var on = this.filter(function(r) { return r.type === 'radio' && r.checked; })[0];
        return on ? on.value : '';
      },
      set: function(v) {
        this.forEach(function(r) { if (r.value === String(v)) r.checked = true; });
      }
    });
    return group;
  }
  var formMembers = Object.create(HTMLElement.prototype);
  I.props(formMembers, {
    elements: {
      get: function() {
        var form = this, all = I.controls(form);
        all.namedItem = function(n) { var c = named(form, String(n)); return c === undefined ? null : c; };
        all.forEach(function(c) {
          [c.getAttribute('name'), c.getAttribute('id')].forEach(function(n) {
            if (n && !(n in all)) all[n] = named(form, n);
          });
        });
        return all;
      }
    },
    length: { get: function() { return I.controls(this).length; } }
  });
  formMembers.submit = function() { __oasis_ask('send', I.id(this), ''); };
  formMembers.requestSubmit = function(submitter) {
    __oasis_ask('submit', I.id(this), submitter ? String(I.id(submitter)) : '');
  };
  formMembers.reset = function() {
    if (I.dispatch(this, new Event('reset', {bubbles: true, cancelable: true}))) {
      __oasis_reset_form(I.id(this), 0, '');
    }
  };
  // (Internal code calls these on forms that may have a control of the name.)
  ['submit', 'requestSubmit', 'reset'].forEach(function(m) { Form.prototype[m] = formMembers[m]; });
  Object.setPrototypeOf(Form.prototype, new Proxy(formMembers, {
    get: function(target, name, form) {
      if (typeof name === 'string' && form !== Form.prototype && form.__oasis_node_id >= 0) {
        var c = /^\d+$/.test(name) ? I.controls(form)[name] : named(form, name);
        if (c !== undefined) return c;
      }
      return Reflect.get(target, name, form);
    }
  }));

  // -- <table> -----------------------------------------------------------
  function childrenOf(node, tags) {
    return Array.prototype.filter.call(node ? node.children : [], function(c) {
      return tags.indexOf(c.tagName) >= 0;
    });
  }
  function list(nodes) { return I.wrapAll(nodes.map(I.id)); }
  function insertAt(parent, tag, all, index) {
    if (index === undefined || index === -1) index = all.length;
    if (index < 0 || index > all.length) {
      throw new DOMException('The index is not in the allowed range.', 'IndexSizeError');
    }
    var node = document.createElement(tag);
    (all[index] ? all[index].parentNode : parent).insertBefore(node, all[index] || null);
    return node;
  }
  function removeAt(all, index) {
    var node = all[index === -1 ? all.length - 1 : index];
    if (node) node.remove();
  }
  var SECTIONS = ['THEAD', 'TBODY', 'TFOOT'];
  function rowsOf(table) {
    var body = [], rest = {THEAD: [], TFOOT: []};
    childrenOf(table, SECTIONS.concat('TR')).forEach(function(c) {
      if (c.tagName === 'TR') body.push(c);
      else (rest[c.tagName] || body).push.apply(rest[c.tagName] || body, childrenOf(c, ['TR']));
    });
    return list(rest.THEAD.concat(body, rest.TFOOT));
  }
  var Table = HTMLTableElement.prototype, Section = HTMLTableSectionElement.prototype;
  I.props(Table, {
    rows: { get: function() { return rowsOf(this); } },
    tBodies: { get: function() { return list(childrenOf(this, ['TBODY'])); } },
    tHead: { get: function() { return childrenOf(this, ['THEAD'])[0] || null; } },
    tFoot: { get: function() { return childrenOf(this, ['TFOOT'])[0] || null; } }
  });
  Table.insertRow = function(index) {
    var rows = this.rows, bodies = this.tBodies;
    var body = bodies[bodies.length - 1];
    if (!body) this.appendChild(body = document.createElement('tbody'));
    if (index === undefined || index === -1 || index === rows.length) return body.insertRow();
    return insertAt(body, 'tr', rows, index);
  };
  Section.insertRow = function(index) { return insertAt(this, 'tr', this.rows, index); };
  Table.deleteRow = Section.deleteRow = function(index) { removeAt(this.rows, index); };
  I.props(Section, { rows: { get: function() { return list(childrenOf(this, ['TR'])); } } });
  I.props(HTMLTableRowElement.prototype, {
    cells: { get: function() { return list(childrenOf(this, ['TD', 'TH'])); } },
    rowIndex: {
      get: function() { var t = this.closest('table'); return t ? t.rows.indexOf(this) : -1; }
    }
  });
  HTMLTableRowElement.prototype.insertCell = function(index) {
    return insertAt(this, 'td', this.cells, index);
  };
  HTMLTableRowElement.prototype.deleteCell = function(index) { removeAt(this.cells, index); };
  I.props(HTMLTableCellElement.prototype, {
    cellIndex: {
      get: function() { return childrenOf(this.parentNode, ['TD', 'TH']).indexOf(this); }
    }
  });

  // -- Collections of the document -----------------------------------------
  function collection(selector) {
    return {
      get: function() {
        var all = document.querySelectorAll(selector);
        all.forEach(function(el) {
          var n = el.getAttribute('name') || el.getAttribute('id');
          if (n && !(n in all)) all[n] = el;
        });
        return all;
      }
    };
  }
  I.props(document, {
    forms: collection('form'),
    images: collection('img'),
    links: collection('a[href]'),
    scripts: collection('script'),
    domain: { get: function() { return location.hostname; } },
    referrer: { get: function() { return ''; } },
    doctype: { get: function() { return null; } },
    scrollingElement: { get: function() { return this.documentElement; } }
  });
  document.importNode = function(node, deep) { return node.cloneNode(deep); };
  document.adoptNode = function(node) {
    if (node.parentNode) node.parentNode.removeChild(node);
    return node;
  };
  document.execCommand = function() { return false; };
  document.getSelection = globalThis.getSelection = function() {
    return {
      rangeCount: 0, isCollapsed: true, type: 'None',
      removeAllRanges: function() {}, addRange: function() {},
      toString: function() {
        var el = document.activeElement;
        return el && el.value !== undefined && /^(INPUT|TEXTAREA)$/.test(el.tagName)
          ? String(el.value).slice(el.selectionStart, el.selectionEnd) : '';
      }
    };
  };

  // The script being run, and where its `document.write()` goes.
  var script = null, written = null;
  Object.defineProperty(document, 'currentScript', {
    get: function() { return script; }, configurable: true
  });
  globalThis.__oasis_script = function(nid) { script = written = I.wrap(nid); };
  document.write = function() {
    var html = Array.prototype.join.call(arguments, '');
    if (!written || !written.parentNode) {
      console.warn('document.write() after the page was loaded is ignored');
      return;
    }
    var next = written.nextSibling;
    written.insertAdjacentHTML('afterend', html);
    // (What follows goes after it.)
    var last = next ? next.previousSibling : written.parentNode.lastChild;
    if (last) written = last.nodeType === 1 ? last : written;
  };
  document.writeln = function() {
    document.write(Array.prototype.join.call(arguments, '') + '\n');
  };

  // Elements are globals by their id, unless something else has the name.
  document.querySelectorAll('[id]').slice(0, 2000).forEach(function(el) {
    var id = el.id;
    if (!id || id in globalThis) return;
    Object.defineProperty(globalThis, id, {
      get: function() { return document.getElementById(id); },
      set: function(v) {
        Object.defineProperty(globalThis, id, {
          value: v, writable: true, enumerable: true, configurable: true
        });
      },
      configurable: true
    });
  });

  // -- URLSearchParams and URL ------------------------------------------------
  function decode(s) {
    s = s.replace(/\+/g, ' ');
    try { return decodeURIComponent(s); } catch (e) { return s; }
  }
  function encode(s) {
    return encodeURIComponent(s).replace(/%20/g, '+').replace(/[!'()~]/g, function(c) {
      return '%' + c.charCodeAt(0).toString(16).toUpperCase();
    });
  }
  // Names with values, in order: also what `FormData` is.
  function Pairs() {}
  function pairs(self, list) {
    Object.defineProperty(self, '_list', {value: list, writable: true});
    Object.defineProperty(self, '_changed', {value: null, writable: true});
  }
  function changed(self) { if (self._changed) self._changed(); }
  var P = Pairs.prototype;
  P.append = function(k, v) { this._list.push([String(k), String(v)]); changed(this); };
  P.set = function(k, v) {
    k = String(k);
    var at = this._list.findIndex(function(p) { return p[0] === k; });
    if (at < 0) return this.append(k, v);
    this._list = this._list.filter(function(p, i) { return i <= at || p[0] !== k; });
    this._list[at] = [k, String(v)];
    changed(this);
  };
  P.get = function(k) {
    k = String(k);
    var p = this._list.find(function(p) { return p[0] === k; });
    return p ? p[1] : null;
  };
  P.getAll = function(k) {
    k = String(k);
    return this._list.filter(function(p) { return p[0] === k; }).map(function(p) { return p[1]; });
  };
  P.has = function(k) { return this.get(k) !== null; };
  P['delete'] = function(k) {
    k = String(k);
    this._list = this._list.filter(function(p) { return p[0] !== k; });
    changed(this);
  };
  P.forEach = function(fn, self) {
    this._list.slice().forEach(function(p) { fn.call(self, p[1], p[0], this); }, this);
  };
  P.entries = P[Symbol.iterator] = function() {
    return this._list.map(function(p) { return p.slice(); })[Symbol.iterator]();
  };
  P.keys = function() { return this._list.map(function(p) { return p[0]; })[Symbol.iterator](); };
  P.values = function() { return this._list.map(function(p) { return p[1]; })[Symbol.iterator](); };

  function URLSearchParams(init) {
    var list = [];
    if (init !== null && typeof init === 'object') {
      if (typeof init[Symbol.iterator] === 'function') {
        Array.from(init).forEach(function(p) { list.push([String(p[0]), String(p[1])]); });
      } else {
        Object.keys(init).forEach(function(k) { list.push([k, String(init[k])]); });
      }
    } else if (init !== undefined && init !== null) {
      String(init).replace(/^\?/, '').split('&').forEach(function(p) {
        if (!p) return;
        var at = p.indexOf('=');
        list.push(at < 0 ? [decode(p), ''] : [decode(p.slice(0, at)), decode(p.slice(at + 1))]);
      });
    }
    pairs(this, list);
  }
  URLSearchParams.prototype = Object.create(Pairs.prototype);
  URLSearchParams.prototype.constructor = URLSearchParams;
  URLSearchParams.prototype.toString = function() {
    return this._list.map(function(p) { return encode(p[0]) + '=' + encode(p[1]); }).join('&');
  };
  URLSearchParams.prototype.sort = function() {
    this._list.sort(function(a, b) { return a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0; });
    changed(this);
  };
  Object.defineProperty(URLSearchParams.prototype, 'size', {
    get: function() { return this._list.length; }
  });
  globalThis.URLSearchParams = URLSearchParams;

  function FormData(form, submitter) {
    var flat = form ? __oasis_entries(I.id(form), submitter ? I.id(submitter) : -1) : [];
    var list = [];
    for (var i = 0; i < flat.length; i += 2) list.push([flat[i], flat[i + 1]]);
    pairs(this, list);
  }
  FormData.prototype = Object.create(Pairs.prototype);
  FormData.prototype.constructor = FormData;
  globalThis.FormData = FormData;

  // The parts of an address, with accessors on `proto`. `read` gives the
  // parts as `__oasis_url` does, `write` takes them changed.
  function urlMembers(proto, read, write) {
    var OPAQUE = /^(data|javascript|mailto|about|blob)$/;
    function part(name, get, set) {
      Object.defineProperty(proto, name, {
        get: function() { return get(read(this)); },
        set: set && function(v) {
          var u = read(this).slice();
          set(u, String(v));
          write(this, u);
        },
        enumerable: true, configurable: true
      });
    }
    function mark(m, v) { return v === '' || v === m ? '' : v[0] === m ? v : m + v; }
    part('protocol', function(u) { return u[0] + ':'; },
      function(u, v) { u[0] = v.replace(/:.*$/, ''); });
    part('hostname', function(u) { return OPAQUE.test(u[0]) ? '' : u[1]; },
      function(u, v) { u[1] = v; });
    part('port', function(u) { return u[2]; }, function(u, v) { u[2] = v; });
    part('host', function(u) { return OPAQUE.test(u[0]) ? '' : u[1] + (u[2] ? ':' + u[2] : ''); },
      function(u, v) { var at = v.split(':'); u[1] = at[0]; u[2] = at[1] || ''; });
    part('origin', function(u) {
      return OPAQUE.test(u[0]) ? 'null' : u[0] + '://' + u[1] + (u[2] ? ':' + u[2] : '');
    });
    part('pathname', function(u) { return OPAQUE.test(u[0]) ? u[1] + u[3] : u[3] || '/'; },
      function(u, v) { u[3] = v[0] === '/' ? v : '/' + v; });
    part('search', function(u) { return u[4]; }, function(u, v) { u[4] = mark('?', v); });
    part('hash', function(u) { return u[5]; }, function(u, v) { u[5] = mark('#', v); });
  }

  function URL(url, base) {
    var u = __oasis_url(String(url), base === undefined ? '' : String(base));
    if (!u) throw new TypeError("Invalid URL: '" + url + "'");
    Object.defineProperty(this, '_u', {value: u, writable: true});
    var self = this;
    var params = new URLSearchParams(u[4]);
    params._changed = function() {
      var q = params.toString();
      self._u[4] = q ? '?' + q : '';
    };
    Object.defineProperty(this, 'searchParams', {value: params, enumerable: true});
  }
  urlMembers(URL.prototype, function(self) { return self._u; }, function(self, u) {
    self._u = u;
    self.searchParams._list = new URLSearchParams(u[4])._list;
  });
  Object.defineProperty(URL.prototype, 'href', {
    get: function() { return I.joinUrl(this._u); },
    set: function(v) {
      var u = new URL(v);
      this._u = u._u;
      this.searchParams._list = u.searchParams._list;
    }
  });
  URL.prototype.toString = URL.prototype.toJSON = function() { return this.href; };
  URL.canParse = function(url, base) {
    return !!__oasis_url(String(url), base === undefined ? '' : String(base));
  };
  globalThis.URL = URL;
  var NO_URL = ['', '', '', '', '', ''];
  urlMembers(HTMLAnchorElement.prototype, function(a) {
    return a.hasAttribute('href') && __oasis_url(a.href, '') || NO_URL;
  }, function(a, u) { a.setAttribute('href', I.joinUrl(u)); });
  HTMLAnchorElement.prototype.toString = function() { return this.href; };

  // -- location and history ------------------------------------------------------
  function go(url) {
    var u = __oasis_url(String(url), document.baseURI);
    __oasis_location_assign(u ? I.joinUrl(u) : String(url));
  }
  var loc = {
    get href() { return __oasis_location(); },
    set href(v) { go(v); },
    assign: go,
    replace: go,
    reload: function() { __oasis_location_assign(__oasis_location()); },
    toString: function() { return __oasis_location(); }
  };
  urlMembers(loc, function() { return __oasis_url(__oasis_location(), '') || NO_URL; },
    function(self, u) { go(I.joinUrl(u)); });
  Object.defineProperty(globalThis, 'location', {
    get: function() { return loc; },
    set: go,
    configurable: true
  });

  // States by the id the host knows them by.
  var states = {0: null}, lastState = 0, state = 0;
  function change(replace) {
    return function(data, title, url) {
      var id = ++lastState;
      var copy = structuredClone(data === undefined ? null : data);
      url = url === undefined || url === null ? '' : String(url);
      if (__oasis_push_state(url, id, replace) !== 0) {
        throw new DOMException(
          "Failed to change the address to '" + url + "': it is of another origin, or was " +
          'changed too often.', 'SecurityError');
      }
      if (replace) delete states[state];
      states[id] = copy;
      state = id;
    };
  }
  globalThis.history = {
    back: function() { __oasis_history_back(); },
    forward: function() { __oasis_history_forward(); },
    go: function(delta) {
      if (delta < 0) __oasis_history_back();
      else if (delta > 0) __oasis_history_forward();
      else __oasis_location_assign(__oasis_location());
    },
    pushState: change(false),
    replaceState: change(true),
    scrollRestoration: 'auto',
    get state() { return states[state] === undefined ? null : states[state]; },
    get length() { return __oasis_history_length(); }
  };
  var HashChangeEvent = I.eventClass(Event, {oldURL: '', newURL: ''});
  var PopStateEvent = I.eventClass(Event, {state: null});
  define('HashChangeEvent', HashChangeEvent);
  define('PopStateEvent', PopStateEvent);
  // The host went to another history entry of this document.
  globalThis.__oasis_traversed = function(from, to, id, popped) {
    state = id;
    if (popped) I.dispatch(globalThis, new PopStateEvent('popstate', {state: history.state}));
    if (from.split('#')[0] === to.split('#')[0] && from !== to) {
      I.dispatch(globalThis, new HashChangeEvent('hashchange', {oldURL: from, newURL: to}));
    }
    return false;
  };

  // -- Sizes and scrolling ----------------------------------------------------
  function view(i) { return { get: function() { return __oasis_view()[i]; } }; }
  I.props(globalThis, {
    innerWidth: view(0), innerHeight: view(1), outerWidth: view(0), outerHeight: view(1),
    scrollX: view(2), scrollY: view(3), pageXOffset: view(2), pageYOffset: view(3)
  });
  define('devicePixelRatio', 1);
  define('screen', {
    get width() { return innerWidth; }, get height() { return innerHeight; },
    get availWidth() { return innerWidth; }, get availHeight() { return innerHeight; },
    colorDepth: 24
  });
  function scrollArgs(x, y) {
    return x !== null && typeof x === 'object' ? Number(x.top) || 0 : Number(y) || 0;
  }
  globalThis.scrollTo = globalThis.scroll = function(x, y) {
    __oasis_ask('scroll', Math.round(scrollArgs(x, y)), '');
  };
  globalThis.scrollBy = function(x, y) {
    __oasis_ask('scroll', Math.round(scrollY + scrollArgs(x, y)), '');
  };
  Element.prototype.scrollIntoView = function() { __oasis_ask('show', I.id(this), ''); };
  // Where elements were when the page was last laid out.
  Element.prototype.getBoundingClientRect = function() {
    var b = __oasis_box(I.id(this)), v = __oasis_view();
    var x = b[0] - v[2], y = b[1] - v[3];
    return {
      x: x, y: y, left: x, top: y, width: b[2], height: b[3], right: x + b[2], bottom: y + b[3],
      toJSON: function() { return this; }
    };
  };
  Element.prototype.getClientRects = function() { return [this.getBoundingClientRect()]; };
  function boxPart(i) {
    return { get: function() { return Math.round(__oasis_box(I.id(this))[i]); } };
  }
  function clientPart(i) {
    return {
      get: function() {
        return this === document.documentElement
          ? Math.round(__oasis_view()[i]) : Math.round(__oasis_box(I.id(this))[i + 2]);
      }
    };
  }
  I.props(Element.prototype, {
    offsetLeft: boxPart(0), offsetTop: boxPart(1),
    offsetWidth: boxPart(2), offsetHeight: boxPart(3),
    clientWidth: clientPart(0), clientHeight: clientPart(1),
    offsetParent: { get: function() { return this.offsetWidth ? document.body : null; } },
    scrollWidth: boxPart(2),
    scrollHeight: {
      get: function() {
        return this === document.documentElement || this === document.body
          ? Math.round(__oasis_view()[4]) : this.offsetHeight;
      }
    },
    scrollTop: {
      get: function() { return this === document.documentElement ? scrollY : 0; },
      set: function(v) { if (this === document.documentElement) scrollTo(0, v); }
    },
    scrollLeft: { get: function() { return 0; }, set: function() {} }
  });

  // -- Styles --------------------------------------------------------------------
  globalThis.getComputedStyle = function(el) {
    var nid = I.id(el);
    var read = function(p) { return __oasis_computed_style(nid, p); };
    return new Proxy({}, {
      get: function(t, p) {
        if (p === 'getPropertyValue') return read;
        if (typeof p !== 'string') return undefined;
        return read(p.replace(/[A-Z]/g, function(m) { return '-' + m.toLowerCase(); }));
      }
    });
  };
  // Told about changes when the window's size changes.
  var queries = [];
  function MediaQueryList() { this.onchange = null; }
  target(MediaQueryList);
  MediaQueryList.prototype.addListener = function(fn) { this.addEventListener('change', fn); };
  MediaQueryList.prototype.removeListener = function(fn) { this.removeEventListener('change', fn); };
  define('MediaQueryList', MediaQueryList);
  globalThis.matchMedia = function(query) {
    query = String(query);
    var list = new MediaQueryList();
    list.media = query;
    list.matches = __oasis_media(query);
    if (queries.length < 200) queries.push(list);
    return list;
  };
  globalThis.addEventListener('resize', function() {
    queries.forEach(function(q) {
      var now = __oasis_media(q.media);
      if (now === q.matches) return;
      q.matches = now;
      var e = new Event('change');
      e.matches = now;
      e.media = q.media;
      q.dispatchEvent(e);
    });
  });

  // -- Observers ------------------------------------------------------------------
  var observers = [];
  function MutationObserver(callback) {
    if (typeof callback !== 'function') throw new TypeError('callback is not a function');
    this._fn = callback;
    this._targets = [];
    this._records = [];
  }
  MutationObserver.prototype.observe = function(node, options) {
    options = options || {};
    this._targets = this._targets.filter(function(t) { return t[0] !== node; });
    this._targets.push([node, options]);
    if (observers.indexOf(this) < 0) observers.push(this);
    I.observe.active = true;
  };
  MutationObserver.prototype.disconnect = function() {
    this._targets = [];
    this._records = [];
    observers.splice(observers.indexOf(this) >>> 0, 1);
    I.observe.active = observers.length > 0;
  };
  MutationObserver.prototype.takeRecords = function() {
    var r = this._records;
    this._records = [];
    return r;
  };
  I.observe.note = function(type, nid, more) {
    var target = I.wrap(nid);
    if (!target) return;
    if (type === 'childList' && !more.addedNodes.length && !more.removedNodes.length) return;
    observers.forEach(function(o) {
      var wanted = o._targets.some(function(t) {
        var opts = t[1];
        if (t[0] !== target && !(opts.subtree && t[0].contains(target))) return false;
        if (type === 'attributes') {
          return opts.attributes !== false &&
            (opts.attributes || opts.attributeFilter || opts.attributeOldValue) &&
            (!opts.attributeFilter || opts.attributeFilter.indexOf(more.attributeName) >= 0);
        }
        return !!opts[type];
      });
      if (!wanted) return;
      if (!o._records.length) {
        later(function() {
          var r = o.takeRecords();
          if (r.length) o._fn(r, o);
        });
      }
      o._records.push({
        type: type, target: target, addedNodes: more.addedNodes || [],
        removedNodes: more.removedNodes || [], attributeName: more.attributeName || null,
        oldValue: more.oldValue === undefined ? null : more.oldValue
      });
    });
  };
  globalThis.MutationObserver = MutationObserver;

  // These report each element once, as visible and with its size: enough
  // for pages that load or reveal things with them.
  function once(entry) {
    var Observer = function(callback) { this._fn = callback; };
    Observer.prototype.observe = function(el) {
      var self = this;
      setTimeout(function() { if (self._fn) self._fn([entry(el)], self); }, 0);
    };
    Observer.prototype.unobserve = function() {};
    Observer.prototype.disconnect = function() { this._fn = null; };
    Observer.prototype.takeRecords = function() { return []; };
    return Observer;
  }
  define('IntersectionObserver', once(function(el) {
    var r = el.getBoundingClientRect();
    return {
      target: el, isIntersecting: true, intersectionRatio: 1, boundingClientRect: r,
      intersectionRect: r, rootBounds: null, time: performance.now()
    };
  }));
  define('ResizeObserver', once(function(el) {
    return {target: el, contentRect: el.getBoundingClientRect()};
  }));

  // -- Dialogs of the browser -----------------------------------------------------
  // Scripts cannot wait here, so nothing is asked: `confirm` is declined.
  globalThis.alert = function(message) {
    __oasis_ask('notice', -1, message === undefined ? '' : String(message));
  };
  globalThis.confirm = function(message) { alert(message); return false; };
  globalThis.prompt = function(message) { alert(message); return null; };
  define('print', function() {});
  define('open', function(url) { if (url) go(url); return null; });
  define('close', function() {});
  define('focus', function() {});
  define('blur', function() {});
  define('name', '');
  define('parent', globalThis);
  define('top', globalThis);
  define('frames', globalThis);
  define('opener', null);
  define('isSecureContext', location.protocol === 'https:');
  define('origin', location.origin);

  define('navigator', {
    userAgent: 'OASIS/1.0', appName: 'Netscape', appVersion: '5.0', product: 'Gecko',
    vendor: '', platform: 'OASIS', language: 'en-US', languages: ['en-US', 'en'],
    onLine: true, cookieEnabled: true, doNotTrack: null, maxTouchPoints: 0,
    hardwareConcurrency: 1, webdriver: false
  });

  // -- Aborting -----------------------------------------------------------------
  function AbortSignal() {
    this.aborted = false;
    this.reason = undefined;
    this.onabort = null;
  }
  target(AbortSignal);
  AbortSignal.prototype.throwIfAborted = function() { if (this.aborted) throw this.reason; };
  AbortSignal.timeout = function(ms) {
    var c = new AbortController();
    setTimeout(function() { c.abort(new DOMException('Timed out.', 'TimeoutError')); }, ms);
    return c.signal;
  };
  function AbortController() { this.signal = new AbortSignal(); }
  AbortController.prototype.abort = function(reason) {
    var s = this.signal;
    if (s.aborted) return;
    s.aborted = true;
    s.reason = reason === undefined
      ? new DOMException('The operation was aborted.', 'AbortError') : reason;
    s.dispatchEvent(new Event('abort'));
  };
  define('AbortSignal', AbortSignal);
  define('AbortController', AbortController);

  // -- Requests -------------------------------------------------------------------
  // `fetch` with the bodies and signals of this file; the transport and its
  // origin checks are the host's.
  var plainFetch = globalThis.fetch;
  function wireBody(init) {
    var body = init.body, type;
    if (body instanceof URLSearchParams) {
      type = 'application/x-www-form-urlencoded;charset=UTF-8';
      body = body.toString();
    } else if (body instanceof FormData) {
      var mark = '----oasis' + Math.random().toString(36).slice(2);
      var name = function(s) {
        return s.replace(/\r/g, '%0D').replace(/\n/g, '%0A').replace(/"/g, '%22');
      };
      type = 'multipart/form-data; boundary=' + mark;
      body = body._list.map(function(p) {
        return '--' + mark + '\r\nContent-Disposition: form-data; name="' + name(p[0]) +
          '"\r\n\r\n' + p[1] + '\r\n';
      }).join('') + '--' + mark + '--\r\n';
    } else {
      return init;
    }
    var headers = new Headers(init.headers);
    if (!headers.has('content-type')) headers.set('content-type', type);
    var out = {};
    for (var k in init) out[k] = init[k];
    out.body = body;
    out.headers = headers;
    return out;
  }
  if (typeof plainFetch === 'function') {
    // (The host knows only the address the page was loaded from.)
    var absolute = function(url) {
      url = String(url);
      var u = !/^\s*[a-z][a-z0-9+.-]*:/i.test(url) && __oasis_url(url, document.baseURI);
      return u ? I.joinUrl(u) : url;
    };
    globalThis.fetch = function(input, init) {
      var signal = init && init.signal;
      if (signal && signal.aborted) return Promise.reject(signal.reason);
      if (typeof input === 'string' || input instanceof URL) input = absolute(input);
      return plainFetch(input, init ? wireBody(init) : init).then(function(r) {
        if (signal && signal.aborted) throw signal.reason;
        return r;
      });
    };
  }

  function XMLHttpRequest() {
    this.readyState = 0;
    this.status = 0;
    this.statusText = this.responseText = this.responseURL = this.responseType = '';
    this.response = '';
    this._headers = new Headers();
  }
  target(XMLHttpRequest);
  var X = XMLHttpRequest.prototype;
  ['UNSENT', 'OPENED', 'HEADERS_RECEIVED', 'LOADING', 'DONE'].forEach(function(n, i) {
    XMLHttpRequest[n] = X[n] = i;
  });
  X.open = function(method, url) {
    this._run = null;
    this._reply = null;
    this._headers = new Headers();
    this.status = 0;
    this.response = this.responseText = this.statusText = '';
    this._method = String(method);
    this._url = String(url);
    this._state(1);
  };
  X._state = function(n) { this.readyState = n; this._fire('readystatechange'); };
  X._fire = function(type) { this.dispatchEvent(new Event(type)); };
  X.setRequestHeader = function(k, v) { this._headers.append(k, v); };
  X.overrideMimeType = function() {};
  X.abort = function() {
    if (!this._run) return;
    this._run = null;
    this._reply = null;
    this._state(4);
    this._fire('abort');
    this._fire('loadend');
    this.readyState = 0;
  };
  X.getResponseHeader = function(k) { return this._reply ? this._reply.headers.get(k) : null; };
  X.getAllResponseHeaders = function() {
    var out = '';
    if (this._reply) this._reply.headers.forEach(function(v, k) { out += k + ': ' + v + '\r\n'; });
    return out;
  };
  X.send = function(body) {
    // What identifies this request: another `open` or `abort` ends it.
    var self = this, run = self._run = {}, reply;
    var init = {method: self._method, headers: self._headers};
    if (body !== undefined && body !== null && !/^(GET|HEAD)$/i.test(self._method)) init.body = body;
    fetch(self._url, init).then(function(r) {
      reply = r;
      return r.text();
    }).then(function(text) {
      if (self._run !== run) return;
      self._run = null;
      self._reply = reply;
      self.status = self._reply.status;
      self.statusText = self._reply.statusText;
      self.responseURL = self._reply.url;
      self.responseText = self.response = text;
      if (self.responseType === 'json') {
        try { self.response = JSON.parse(text); } catch (e) { self.response = null; }
      }
      self._state(4);
      self._fire('load');
      self._fire('loadend');
    }, function() {
      if (self._run !== run) return;
      self._run = null;
      self._state(4);
      self._fire('error');
      self._fire('loadend');
    });
  };
  define('XMLHttpRequest', XMLHttpRequest);

  // -- Odds and ends ----------------------------------------------------------------
  define('queueMicrotask', later);
  define('structuredClone', function(value) {
    var seen = new Map();
    function copy(v) {
      if (v === null || typeof v !== 'object') {
        if (typeof v === 'function' || typeof v === 'symbol') {
          throw new DOMException(String(v) + ' could not be cloned.', 'DataCloneError');
        }
        return v;
      }
      if (seen.has(v)) return seen.get(v);
      if (v.__oasis_node_id !== undefined) {
        throw new DOMException('A node could not be cloned.', 'DataCloneError');
      }
      var out;
      if (v instanceof Date) return new Date(v.getTime());
      if (v instanceof RegExp) return new RegExp(v.source, v.flags);
      if (v instanceof ArrayBuffer) return v.slice(0);
      if (ArrayBuffer.isView(v)) return new v.constructor(v);
      if (v instanceof Map) {
        seen.set(v, out = new Map());
        v.forEach(function(x, k) { out.set(copy(k), copy(x)); });
        return out;
      }
      if (v instanceof Set) {
        seen.set(v, out = new Set());
        v.forEach(function(x) { out.add(copy(x)); });
        return out;
      }
      out = Array.isArray(v) ? new Array(v.length)
        : v instanceof Error ? new v.constructor(v.message) : {};
      seen.set(v, out);
      Object.keys(v).forEach(function(k) { out[k] = copy(v[k]); });
      return out;
    }
    return copy(value);
  });
  var B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  define('btoa', function(s) {
    s = String(s);
    var out = '';
    for (var i = 0; i < s.length; i += 3) {
      var a = s.charCodeAt(i), b = s.charCodeAt(i + 1), c = s.charCodeAt(i + 2);
      if (a > 255 || b > 255 || c > 255) {
        throw new DOMException('The string has characters outside Latin1.',
          'InvalidCharacterError');
      }
      out += B64[a >> 2] + B64[(a & 3) << 4 | b >> 4] +
        (i + 1 < s.length ? B64[(b & 15) << 2 | c >> 6] : '=') +
        (i + 2 < s.length ? B64[c & 63] : '=');
    }
    return out;
  });
  define('atob', function(s) {
    s = String(s).replace(/[\t\n\f\r ]/g, '');
    if (s.length % 4 === 0) s = s.replace(/==?$/, '');
    if (s.length % 4 === 1 || /[^A-Za-z0-9+/]/.test(s)) {
      throw new DOMException('The string is not correctly encoded.', 'InvalidCharacterError');
    }
    var out = '', bits = 0, n = 0;
    for (var i = 0; i < s.length; i++) {
      bits = (bits << 6 | B64.indexOf(s[i])) & 0xffffff;
      n += 6;
      if (n >= 8) { n -= 8; out += String.fromCharCode(bits >> n & 255); }
    }
    return out;
  });
  define('CSS', {
    supports: function() { return true; },
    escape: function(s) {
      return String(s).replace(/[^a-zA-Z0-9_\u0080-\uffff-]/g, '\\$&')
        .replace(/^(-?)(\d)/, '$1\\3$2 ');
    }
  });
  define('requestIdleCallback', function(fn) {
    return setTimeout(function() {
      fn({didTimeout: false, timeRemaining: function() { return 10; }});
    }, 1);
  });
  define('cancelIdleCallback', function(id) { clearTimeout(id); });
  // `new Option(..)`, `new Image()`.
  define('Option', function(text, value, defaultSelected, selected) {
    var o = document.createElement('option');
    o.textContent = text === undefined ? '' : text;
    if (value !== undefined) o.setAttribute('value', value);
    if (defaultSelected) o.setAttribute('selected', '');
    if (selected) o.selected = true;
    return o;
  });
  define('Image', function(w, h) {
    var i = document.createElement('img');
    if (w !== undefined) i.setAttribute('width', w);
    if (h !== undefined) i.setAttribute('height', h);
    return i;
  });
  // -- Event classes the browser does not send --------------------------------------
  [['PointerEvent', MouseEvent, {pointerId: 0, pointerType: '', isPrimary: false}],
   ['WheelEvent', MouseEvent, {deltaX: 0, deltaY: 0, deltaZ: 0, deltaMode: 0}],
   ['DragEvent', MouseEvent, {dataTransfer: null}],
   ['TouchEvent', UIEvent, {touches: [], targetTouches: [], changedTouches: []}],
   ['SubmitEvent', Event, {submitter: null}], ['ClipboardEvent', Event, {clipboardData: null}],
   ['MessageEvent', Event, {data: null, origin: '', source: null}],
   ['ErrorEvent', Event, {message: '', filename: '', lineno: 0, colno: 0, error: null}],
   ['ProgressEvent', Event, {lengthComputable: false, loaded: 0, total: 0}],
   ['StorageEvent', Event, {key: null, oldValue: null, newValue: null, url: ''}],
   ['TransitionEvent', Event, {propertyName: '', elapsedTime: 0}],
   ['AnimationEvent', Event, {animationName: '', elapsedTime: 0}]
  ].forEach(function(c) { define(c[0], I.eventClass(c[1], c[2])); });

  // -- Text and numbers ---------------------------------------------------------
  function TextEncoder() {}
  TextEncoder.prototype.encoding = 'utf-8';
  TextEncoder.prototype.encode = function(s) {
    s = unescape(encodeURIComponent(String(s === undefined ? '' : s).toWellFormed()));
    return Uint8Array.from(s, function(c) { return c.charCodeAt(0); });
  };
  define('TextEncoder', TextEncoder);
  function TextDecoder(label) {
    if (label !== undefined && !/^\s*utf-?8\s*$/i.test(label)) {
      throw new RangeError('Only UTF-8 can be decoded.');
    }
  }
  TextDecoder.prototype.encoding = 'utf-8';
  TextDecoder.prototype.decode = function(bytes) {
    if (bytes === undefined) return '';
    if (ArrayBuffer.isView(bytes)) {
      bytes = new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    } else {
      bytes = new Uint8Array(bytes);
    }
    return __oasis_utf8(Array.from(bytes));
  };
  define('TextDecoder', TextDecoder);
  // Numbers and dates as in English: there is no data for other languages.
  function group(n, options) {
    options = options || {};
    if (options.style === 'percent') n *= 100;
    if (!isFinite(n)) return isNaN(n) ? 'NaN' : n < 0 ? '-\u221e' : '\u221e';
    var fixed = options.style === 'currency' ? 2 : undefined;
    var min = options.minimumFractionDigits;
    if (min === undefined) min = fixed || 0;
    var max = options.maximumFractionDigits;
    if (max === undefined) max = Math.max(min, fixed !== undefined ? fixed :
      options.style === 'percent' ? 0 : 3);
    var parts = Math.abs(n).toFixed(Math.min(max, 20)).split('.');
    var digits = (parts[1] || '').replace(/0+$/, '');
    while (digits.length < min) digits += '0';
    var whole = parts[0];
    while (whole.length < (options.minimumIntegerDigits || 1)) whole = '0' + whole;
    if (options.useGrouping !== false) whole = whole.replace(/\B(?=(\d{3})+$)/g, ',');
    var symbol = {USD: '$', EUR: '\u20ac', GBP: '\u00a3', JPY: '\u00a5'}[options.currency];
    return (n < 0 && /[1-9]/.test(whole + digits) ? '-' : '') +
      (options.style === 'currency' ? symbol || options.currency + '\u00a0' : '') +
      whole + (digits ? '.' + digits : '') + (options.style === 'percent' ? '%' : '');
  }
  var DAYS = 'Sunday Monday Tuesday Wednesday Thursday Friday Saturday'.split(' ');
  var MONTHS = ('January February March April May June July August September October ' +
    'November December').split(' ');
  function dateText(date, options, time) {
    if (isNaN(date)) return 'Invalid Date';
    var o = options || {}, utc = o.timeZone === 'UTC' ? 'UTC' : '';
    var get = function(what) { return date['get' + utc + what](); };
    var two = function(n) { return n < 10 ? '0' + n : String(n); };
    var part = function(style, n) { return style === '2-digit' ? two(n % 100) : String(n); };
    var name = function(style, names, n) {
      return style === 'long' ? names[n] : names[n].slice(0, style === 'narrow' ? 1 : 3);
    };
    if (o.dateStyle || o.timeStyle) {
      var d = {full: 'long', long: 'long', medium: 'short'}[o.dateStyle];
      var s = o;
      o = {timeZone: s.timeZone};
      if (s.dateStyle) {
        o.month = d || 'numeric'; o.day = 'numeric'; o.year = d ? 'numeric' : '2-digit';
        if (s.dateStyle === 'full') o.weekday = 'long';
      }
      if (s.timeStyle) {
        o.hour = 'numeric'; o.minute = '2-digit';
        if (s.timeStyle !== 'short') o.second = '2-digit';
      }
    } else if (!['weekday', 'year', 'month', 'day', 'hour', 'minute', 'second'].some(
      function(k) { return o[k]; })) {
      o = {hour12: o.hour12};
      if (time !== 'time') o.year = o.month = o.day = 'numeric';
      if (time) { o.hour = 'numeric'; o.minute = o.second = '2-digit'; }
    }
    var month = o.month, text = /^(long|short|narrow)$/.test(month);
    var day = o.day && part(o.day, get('Date')), year = o.year && part(o.year, get('FullYear'));
    var out;
    if (text) {
      out = name(month, MONTHS, get('Month')) + (day ? ' ' + day : '');
      if (year) out += (day ? ', ' : ' ') + year;
    } else {
      out = [month && part(month, get('Month') + 1), day, year].filter(Boolean).join('/');
    }
    if (o.weekday) out = name(o.weekday, DAYS, get('Day')) + (out ? ', ' + out : '');
    if (o.hour || o.minute || o.second) {
      var h = get('Hours'), half = !(o.hour12 === false || o.hourCycle === 'h23');
      var clock = [];
      if (o.hour) clock.push(part(o.hour, half ? h % 12 || 12 : h));
      if (o.minute) clock.push(o.hour ? two(get('Minutes')) : String(get('Minutes')));
      if (o.second) clock.push(o.minute ? two(get('Seconds')) : String(get('Seconds')));
      out += (out ? ', ' : '') + clock.join(':') + (o.hour && half ? h < 12 ? ' AM' : ' PM' : '');
    }
    return out;
  }
  Number.prototype.toLocaleString = function(_, options) { return group(Number(this), options); };
  Date.prototype.toLocaleString = function(_, options) { return dateText(this, options, 'both'); };
  Date.prototype.toLocaleDateString = function(_, options) { return dateText(this, options, ''); };
  Date.prototype.toLocaleTimeString = function(_, options) {
    return dateText(this, options, 'time');
  };
  function format(make) {
    return function Format(_, options) {
      if (!(this instanceof Format)) return new Format(_, options);
      this.format = function(v) { return make(v, options || {}); };
      this.resolvedOptions = function() {
        return Object.assign({locale: 'en-US', timeZone: 'UTC'}, options);
      };
    };
  }
  define('Intl', {
    NumberFormat: format(function(v, o) { return group(Number(v), o); }),
    DateTimeFormat: format(function(v, o) {
      return dateText(v === undefined ? new Date() : new Date(v), o, '');
    }),
    PluralRules: function() { this.select = function(n) { return n === 1 ? 'one' : 'other'; }; },
    Collator: function(_, o) {
      var fold = o && (o.sensitivity === 'base' || o.sensitivity === 'accent');
      this.compare = function(a, b) {
        a = String(a); b = String(b);
        if (o && o.numeric && /^\d+$/.test(a) && /^\d+$/.test(b)) return a - b;
        return fold ? a.toLowerCase().localeCompare(b.toLowerCase()) : a.localeCompare(b);
      };
    },
    ListFormat: format(function(v, o) {
      v = Array.from(v);
      var word = o.type === 'disjunction' ? ' or ' : ' and ';
      if (v.length < 3) return v.join(word);
      return v.slice(0, -1).join(', ') + ',' + word + v[v.length - 1];
    })
  });
  if (typeof performance.mark !== 'function') {
    performance.mark = performance.measure = function() {};
    performance.getEntriesByType = performance.getEntriesByName = performance.getEntries =
      function() { return []; };
  }
  ['onerror', 'onunhandledrejection', 'onmessage'].forEach(function(n) {
    if (!(n in globalThis)) globalThis[n] = null;
  });
  define('reportError', function(e) { console.error('Uncaught ' + e); });
  // A <select> as a list of options.
  Element.prototype.add = function(option, before) { this.insertBefore(option, before || null); };
  var CUSTOM = 'custom elements are not supported';
  define('customElements', {
    define: function() { console.warn(CUSTOM); },
    get: function() { return undefined; },
    whenDefined: function() { return new Promise(function() {}); }
  });
})();
