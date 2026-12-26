// Runs in every web page: offers "Highlight" on selected text and paints saved highlights.
// The page can't be trusted, so this only ever reports a quote; notes are typed in the panel.
(() => {
  if (window.top !== window) return;
  const ipc = window.ipc;
  if (!ipc) return;
  const send = ipc.postMessage.bind(ipc);
  const post = (m) => send(JSON.stringify({ ...m, key: "__KEY__" }));
  const CONTEXT = 40;
  const MAX = 20000;
  const SKIP = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEXTAREA", "TEMPLATE"]);

  // ---- finding text: the page is treated as one long string made of its text nodes
  function textNodes() {
    const out = [];
    if (!document.body) return out;
    const w = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    let at = 0;
    while (w.nextNode()) {
      const n = w.currentNode;
      if (!n.data || (n.parentElement && SKIP.has(n.parentElement.tagName))) continue;
      out.push({ n, at });
      at += n.data.length;
    }
    return out;
  }

  function describe(range, quote) {
    const nodes = textNodes();
    const text = nodes.map((x) => x.n.data).join("");
    let from = -1, to = -1;
    for (const { n, at } of nodes) {
      if (!range.intersectsNode(n)) continue;
      const s = n === range.startContainer ? range.startOffset : 0;
      const e = n === range.endContainer ? range.endOffset : n.data.length;
      if (e <= s) continue;
      if (from < 0) from = at + s;
      to = at + e;
    }
    if (from < 0 || to - from > MAX) return null;
    return {
      quote: quote.slice(0, MAX),
      exact: text.slice(from, to),
      prefix: text.slice(Math.max(0, from - CONTEXT), from),
      suffix: text.slice(to, to + CONTEXT),
    };
  }

  function common(a, b, fromEnd) {
    let i = 0;
    while (i < a.length && i < b.length && (fromEnd ? a[a.length - 1 - i] === b[b.length - 1 - i] : a[i] === b[i])) i++;
    return i;
  }

  function locate(item, nodes, text) {
    if (!item.exact) return null;
    let best = -1, score = -1;
    for (let i = text.indexOf(item.exact); i >= 0; i = text.indexOf(item.exact, i + 1)) {
      const end = i + item.exact.length;
      const s = common(text.slice(Math.max(0, i - CONTEXT), i), item.prefix, true) + common(text.slice(end, end + CONTEXT), item.suffix, false);
      if (s > score) [best, score] = [i, s];
    }
    if (best < 0) return null;
    const end = best + item.exact.length;
    const a = nodes.find((x) => best < x.at + x.n.data.length);
    const b = nodes.find((x) => end <= x.at + x.n.data.length);
    const r = document.createRange();
    r.setStart(a.n, best - a.at);
    r.setEnd(b.n, end - b.at);
    return r;
  }

  // ---- painting
  const COLOR = "background-color: #ffe066; color: #111;";
  const native = typeof Highlight === "function" && CSS.highlights;
  let items = [];
  let ranges = new Map();
  let styled = false;
  let timers = [];

  function style() {
    if (styled) return;
    styled = true;
    const sheet = new CSSStyleSheet(); // allowed under any content security policy
    sheet.replaceSync(`::highlight(jetboost) { ${COLOR} }`);
    document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
  }

  function unwrap() {
    for (const m of document.querySelectorAll("mark[data-jetboost]")) {
      const p = m.parentNode;
      m.replaceWith(...m.childNodes);
      p.normalize();
    }
  }

  // older engines have no highlight API: wrap the text instead
  function wrap(range) {
    const parts = textNodes()
      .filter((x) => range.intersectsNode(x.n))
      .map(({ n }) => [n, n === range.startContainer ? range.startOffset : 0, n === range.endContainer ? range.endOffset : n.data.length]);
    for (const [n, s, e] of parts) {
      if (e <= s) continue;
      const r = document.createRange();
      r.setStart(n, s);
      r.setEnd(n, e);
      const m = document.createElement("mark");
      m.dataset.jetboost = "";
      m.style.cssText = COLOR;
      r.surroundContents(m);
    }
  }

  function draw() {
    if (!native) unwrap();
    ranges = new Map();
    for (const i of items) {
      const nodes = textNodes();
      const r = locate(i, nodes, nodes.map((x) => x.n.data).join(""));
      if (!r) continue;
      ranges.set(i.id, r);
      if (!native) wrap(r);
    }
    if (native) {
      style();
      CSS.highlights.set("jetboost", new Highlight(...ranges.values()));
    }
  }

  const stale = () => items.some((i) => !ranges.has(i.id) || (ranges.get(i.id).collapsed && native));

  function paint(list) {
    items = list;
    timers.forEach(clearTimeout);
    draw();
    // pages that fill in their text late
    timers = items.length ? [500, 2000, 5000].map((ms) => setTimeout(() => stale() && draw(), ms)) : [];
  }

  function scrollTo(id) {
    if (stale()) draw();
    const r = ranges.get(id);
    const el = r && (r.startContainer.parentElement || document.body);
    if (el) el.scrollIntoView({ block: "center", behavior: "smooth" });
  }

  // ---- the bubble next to a selection
  let bubble = null;
  const hide = () => {
    if (bubble) bubble.remove();
    bubble = null;
  };

  function selected() {
    const sel = document.getSelection();
    if (!sel || sel.isCollapsed || !sel.rangeCount) return null;
    const quote = sel.toString().trim();
    return quote ? { range: sel.getRangeAt(0), quote, sel } : null;
  }

  function highlight(note) {
    const s = selected();
    hide();
    if (!s) return post({ t: "nothing" });
    const d = describe(s.range, s.quote);
    if (!d) return post({ t: "nothing" });
    s.sel.removeAllRanges();
    post({ t: "highlight", item: d, note, at: location.href });
  }

  function show() {
    hide();
    const s = selected();
    if (!s) return;
    const box = s.range.getBoundingClientRect();
    if (!box.width && !box.height) return;
    bubble = document.createElement("div");
    const root = bubble.attachShadow({ mode: "closed" });
    const bar = document.createElement("div");
    const top = box.top > 48 ? box.top - 42 : Math.min(box.bottom + 8, innerHeight - 44);
    const left = Math.max(8, Math.min(box.left + box.width / 2 - 85, innerWidth - 180));
    bar.style.cssText = `position:fixed;z-index:2147483647;top:${top}px;left:${left}px;display:flex;gap:2px;padding:3px;background:#0a0a0a;border:1px solid #404040;border-radius:8px;box-shadow:0 4px 16px rgba(0,0,0,.35)`;
    for (const [label, note] of [["Highlight", false], ["Add note", true]]) {
      const b = document.createElement("button");
      b.textContent = label;
      b.style.cssText = "all:unset;cursor:pointer;color:#fafafa;font:500 13px system-ui,sans-serif;padding:6px 10px;border-radius:6px";
      b.addEventListener("mouseenter", () => (b.style.background = "#262626"));
      b.addEventListener("mouseleave", () => (b.style.background = "none"));
      b.addEventListener("mousedown", (e) => e.preventDefault()); // keep the selection
      b.addEventListener("click", (e) => e.isTrusted && highlight(note));
      bar.append(b);
    }
    root.append(bar);
    document.documentElement.append(bubble);
  }

  const onBubble = (e) => bubble && e.composedPath().includes(bubble);
  addEventListener("mousedown", (e) => onBubble(e) || hide(), true);
  addEventListener("mouseup", (e) => e.isTrusted && !onBubble(e) && setTimeout(show, 0), true);
  addEventListener("scroll", hide, true);
  addEventListener("keydown", (e) => {
    if (!e.isTrusted) return;
    const mod = e.ctrlKey || e.metaKey;
    const k = e.key.toLowerCase();
    let hit = true;
    if (mod && !e.shiftKey && k === "l") post({ t: "address" });
    else if (mod && e.shiftKey && k === "h") highlight(false);
    else if (e.altKey && k === "arrowleft") history.back();
    else if (e.altKey && k === "arrowright") history.forward();
    else hit = false;
    if (hit) {
      e.preventDefault();
      e.stopImmediatePropagation();
    } else if (k === "escape") hide();
  }, true);

  // web apps change their address without loading a page
  let href = location.href;
  setInterval(() => {
    if (location.href !== href) {
      href = location.href;
      post({ t: "moved" });
    }
  }, 700);

  Object.defineProperty(window, "__jetboost", { value: Object.freeze({ paint, scrollTo, highlight }) });
})();
