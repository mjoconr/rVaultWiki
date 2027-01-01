/** Component checks for revealing locally added outline items.
 * Run: node --test tests/outlineJumpNewItem.test.ts */
import test, { afterEach } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { runInNewContext } from "node:vm";
import { parseAst, transformWithOxc } from "vite";

type Any = any;

const compiled = new Map<string, string>();
async function compile(file: string, out: Map<string, string>) {
  if (out.has(file)) return;
  const result = await transformWithOxc(readFileSync(file, "utf8"), file, {
    lang: file.endsWith(".tsx") ? "tsx" : "ts",
    jsx: { runtime: "automatic" },
  });
  let code = result.code;
  out.set(file, "");
  const edits: { start: number; end: number; text: string }[] = [];
  let count = 0;
  for (const n of (parseAst(code) as Any).body) {
    if (n.type === "ImportDeclaration") {
      const name = "__module" + count++;
      let text = "const " + name + " = require(" + JSON.stringify(n.source.value) + ");";
      for (const sp of n.specifiers) {
        if (sp.type === "ImportDefaultSpecifier") text += "const " + sp.local.name + " = " + name + ".default;";
        else if (sp.type === "ImportNamespaceSpecifier") text += "const " + sp.local.name + " = " + name + ";";
        else text += "const " + sp.local.name + " = " + name + "[" + JSON.stringify(sp.imported.name ?? sp.imported.value) + "];";
      }
      edits.push({ start: n.start, end: n.end, text });
      const dep = dependency(file, n.source.value);
      if (dep && (dep.includes("/src/lib/") || dep.endsWith("/OutlineView.tsx"))) await compile(dep, out);
    } else if (n.type === "ExportNamedDeclaration" && n.declaration) {
      edits.push({ start: n.start, end: n.declaration.start, text: "" });
      const d = n.declaration;
      const names = d.id ? [d.id.name] : d.declarations.map((v: Any) => v.id.name);
      edits.push({ start: code.length, end: code.length, text: names.map((name: string) => "\nexports." + name + " = " + name + ";").join("") });
    } else if (n.type === "ExportNamedDeclaration" || n.type === "ExportDefaultDeclaration" || n.type === "ExportAllDeclaration") {
      throw new Error("Unsupported export in " + file);
    }
  }
  for (const e of edits.sort((a, b) => b.start - a.start || b.end - a.end)) {
    code = code.slice(0, e.start) + e.text + code.slice(e.end);
  }
  out.set(file, code);
}

const rootFile = fileURLToPath(new URL("../src/components/OutlineView.tsx", import.meta.url));
function dependency(file: string, spec: string): string | null {
  if (!spec.startsWith(".")) return null;
  const p = resolve(dirname(file), spec);
  for (const c of [p + ".ts", p + ".tsx", p]) if (/\.tsx?$/.test(c) && existsSync(c)) return c;
  return null;
}
await compile(rootFile, compiled);

function makeNode(id: string, parent: string | null, text = id): Any {
  return {
    id, outline_id: "root", parent_id: parent, order_key: id, text, status: "open",
    modified_by: "Owner", created_at: 1, modified_at: 1, deleted: false, head_rev: "r1",
    links: [], device_id: "device",
  };
}

function matches(el: Any, selector: string): boolean {
  if (!el) return false;
  const re = /data-node-id="([^"]*)"/;
  const id = selector.match(re);
  if (selector.includes("[data-node-id") && !el.props["data-node-id"]) return false;
  if (id && el.props["data-node-id"] !== id[1]) return false;
  const base = selector.replace(/\[[^\]]*\]/g, "");
  const parts = base.split(".");
  if (parts[0] && el.type !== parts[0]) return false;
  const classes = String(el.props.className ?? "").split(/\s+/);
  return parts.slice(1).every((c) => classes.includes(c));
}

function descendants(el: Any): Any[] {
  const out: Any[] = [];
  for (const c of el?.children ?? []) {
    if (typeof c === "string") continue;
    out.push(c, ...descendants(c));
  }
  return out;
}

const fixtures: Any[] = [];
afterEach(() => {
  for (const f of fixtures.splice(0)) f.close();
});

async function fixture(options: { collapsed?: Record<string, boolean> } = {}) {
  const nodes = [
    makeNode("root", null, "Outline"),
    makeNode("a", "root", "Alpha"),
    makeNode("b", "a", "Beta"),
    makeNode("c", "b", "Gamma"),
    ...Array.from({ length: 12 }, (_, i) => makeNode("item" + i, "root", "Other " + i)),
  ];
  let counter = 0;
  let failAdd = false;
  const hooks: Any[] = [];
  let cursor = 0;
  let dirty = true;
  let closed = false;
  let now = 100000;
  let timerId = 0;
  const timers = new Map<number, { fn: () => void; at: number }>();
  const storage = new Map<string, string>();
  if (options.collapsed) storage.set("rvw.outline.collapsed.primary.root", JSON.stringify(options.collapsed));
  const scrolls: { id: string; options: Any }[] = [];
  const focusCalls: Any[] = [];
  const elements = new Map<string, Any>();
  let treeElement: Any = null;
  let all: Any[] = [];
  let pendingEffects: Any[] = [];
  let props: Any = { outlineId: "root", isOwner: true, refreshTick: 0 };

  const same = (a?: Any[], b?: Any[]) => !!a && !!b && a.length === b.length && a.every((v, i) => Object.is(v, b[i]));
  const hook = (init: () => Any) => {
    const i = cursor++;
    if (!(i in hooks)) hooks[i] = init();
    return hooks[i];
  };
  const effect = (layout: boolean) => (fn: Any, deps?: Any[]) => {
    const h = hook(() => ({ deps: undefined, initialized: false, cleanup: undefined }));
    if (!h.initialized || !same(h.deps, deps)) {
      h.initialized = true;
      h.deps = deps;
      pendingEffects.push({ h, fn, layout });
    }
  };
  const react = {
    useState(init: Any) {
      const h = hook(() => ({ value: typeof init === "function" ? init() : init }));
      h.set ??= (v: Any) => {
        const next = typeof v === "function" ? v(h.value) : v;
        if (!Object.is(next, h.value)) {
          h.value = next;
          dirty = true;
        }
      };
      return [h.value, h.set];
    },
    useRef(init: Any) { return hook(() => ({ current: init })); },
    useMemo(fn: Any, deps?: Any[]) {
      const h = hook(() => ({ initialized: false }));
      if (!h.initialized || !same(h.deps, deps)) {
        h.initialized = true;
        h.deps = deps;
        h.value = fn();
      }
      return h.value;
    },
    useCallback(fn: Any, deps?: Any[]) { return react.useMemo(() => fn, deps); },
    useEffect: effect(false),
    useLayoutEffect: effect(true),
  };

  function flatten(v: Any, parent: Any): Any[] {
    if (v == null || typeof v === "boolean") return [];
    if (Array.isArray(v)) return v.flatMap((c) => flatten(c, parent));
    if (typeof v !== "object") return [String(v)];
    if (typeof v.type === "function") {
      if (v.type.name === "NodeTextDisplay") return flatten(v.type(v.props), parent);
      const custom = makeElement("custom", v.props, parent, v.type.name);
      custom.component = v.type.name;
      return [custom];
    }
    if (v.type === "fragment") return flatten(v.props.children, parent);
    const el = makeElement(v.type, v.props, parent, v.type);
    el.children = flatten(v.props.children, el);
    return [el];
  }

  let keyCounts = new Map<string, number>();
  function makeElement(type: string, p: Any, parent: Any, name: string): Any {
    let identity = "";
    if (p["data-node-id"]) identity = "row:" + p["data-node-id"];
    else if (type === "textarea") {
      let row = parent;
      while (row && !row.props["data-node-id"]) row = row.parentElement;
      identity = "editor:" + (row?.props["data-node-id"] ?? "other");
    } else {
      identity = (parent?.identity ?? "") + "/" + name;
    }
    const n = keyCounts.get(identity) ?? 0;
    keyCounts.set(identity, n + 1);
    const key = p["data-node-id"] || type === "textarea" ? identity : identity + ":" + n;
    let el = elements.get(key);
    if (!el) {
      el = {
        identity: key, type, props: p, children: [], parentElement: parent,
        style: { removeProperty() {}, setProperty() {} },
        scrollTop: 0, scrollHeight: 30, clientTop: 0, clientHeight: 200,
        selectionStart: 0, selectionEnd: 0, tagName: type.toUpperCase(),
      };
      el.querySelectorAll = (sel: string) => descendants(el).filter((c) => matches(c, sel));
      el.querySelector = (sel: string) => el.querySelectorAll(sel)[0] ?? null;
      el.closest = (sel: string) => {
        for (let c = el; c; c = c.parentElement) if (matches(c, sel)) return c;
        return null;
      };
      el.contains = (other: Any) => other === el || descendants(el).includes(other);
      el.getBoundingClientRect = () => {
        const main = all.find((c) => matches(c, ".outline-main"));
        if (matches(el, ".outline-main")) return { top: 0, bottom: 200, left: 0, right: 800, width: 800, height: 200 };
        const row = el.closest("[data-node-id]");
        const rows = all.filter((c) => c.props["data-node-id"]);
        const top = Math.max(0, rows.indexOf(row)) * 40 - (main?.scrollTop ?? 0);
        return { top, bottom: top + 40, left: 0, right: 800, width: 800, height: 40 };
      };
      el.scrollIntoView = (opts: Any) => {
        const id = el.props["data-node-id"];
        scrolls.push({ id, options: opts });
        const main = all.find((c) => matches(c, ".outline-main"));
        const rows = all.filter((c) => c.props["data-node-id"]);
        if (main) main.scrollTop = Math.max(0, rows.indexOf(el) * 40 - 80);
      };
      el.focus = () => {
        document.activeElement = el;
        focusCalls.push(el.props["data-node-id"] ?? el.closest("[data-node-id]")?.props["data-node-id"] ?? el.type);
      };
      el.setSelectionRange = (a: number, b: number) => { el.selectionStart = a; el.selectionEnd = b; };
      Object.defineProperty(el, "dataset", { get: () => ({ nodeId: el.props["data-node-id"] }) });
      elements.set(key, el);
    }
    el.props = p;
    el.parentElement = parent;
    el.children = [];
    return el;
  }

  const document: Any = {
    activeElement: null,
    addEventListener() {}, removeEventListener() {},
    body: { classList: { add() {}, remove() {} } },
    documentElement: { classList: { contains() { return false; } } },
  };
  const setTimer = (fn: Any, ms = 0) => {
    const id = ++timerId;
    timers.set(id, { fn, at: now + ms });
    return id;
  };
  const clearTimer = (id: number) => { timers.delete(id); };
  const window: Any = {
    setTimeout: setTimer, clearTimeout: clearTimer,
    addEventListener() {}, removeEventListener() {},
    requestAnimationFrame: (fn: Any) => setTimer(fn, 16),
    cancelAnimationFrame: clearTimer,
    innerHeight: 800, visualViewport: null,
  };

  function getTree() {
    const build = (id: string | null): Any[] => nodes.filter((n) => n.parent_id === id).map((n) => ({ node: { ...n }, children: build(n.id) }));
    return { roots: build(null), orphans: [] };
  }
  function insert(parentId: string, text: string, afterId?: string) {
    const node = makeNode("new" + ++counter, parentId, text);
    if (afterId) nodes.splice(nodes.findIndex((n) => n.id === afterId) + 1, 0, node);
    else nodes.push(node);
    return node;
  }
  const backend: Any = {
    getOutlineTree: async () => getTree(),
    listSealedSecrets: async () => [],
    setOutlineEditing: async () => {},
    clearOutlineEditing: async () => {},
    syncNow: async () => {},
    addOutlineNode: async (p: Any) => {
      if (failAdd) throw new Error("Could not add item");
      const node = insert(p.parentId, p.text, p.afterId);
      return { outcome: "saved", node: { ...node }, rev: {}, warnings: [] };
    },
    editOutlineNode: async (p: Any) => {
      const node = nodes.find((n) => n.id === p.id);
      node.text = p.text;
      return { outcome: "saved", node: { ...node }, rev: {}, warnings: [] };
    },
  };

  const jsx = (type: Any, p: Any) => ({ type, props: p ?? {} });
  const modules = new Map<string, Any>();
  let context: Any;
  function load(file: string): Any {
    if (modules.has(file)) return modules.get(file);
    const exports = {};
    modules.set(file, exports);
    const require = (spec: string): Any => {
      if (spec === "react") return react;
      if (spec === "react/jsx-runtime") return { jsx, jsxs: jsx, jsxDEV: jsx, Fragment: "fragment" };
      if (spec === "../api") return { backend, errorText: (e: Any) => e instanceof Error ? e.message : String(e) };
      if (spec === "../lib/find") return { setOutlineFindAdapter() {} };
      if (spec === "./OutlineStatusPopup") {
        return { OutlineStatusPopup: function OutlineStatusPopup() {}, STATUS_MARKS: { open: "", decided: "", done: "", blocked: "", info: "" } };
      }
      if (spec === "./PromptDialog") return { confirmDialog: async () => false, isPromptDialogOpen: () => false };
      const dep = dependency(file, spec);
      if (dep && compiled.has(dep)) return load(dep);
      return new Proxy({}, {
        get(target: Any, key: string) {
          if (!(key in target)) target[key] = Object.defineProperty(function Stub() {}, "name", { value: key });
          return target[key];
        },
      });
    };
    const fn = runInNewContext("(function(require, exports) {\n" + compiled.get(file) + "\n})", context, { filename: file });
    fn(require, exports);
    return exports;
  }
  class FakeDate extends Date {
    static now() { return now; }
    constructor(...args: Any[]) {
      if (args.length === 0) super(now);
      else super(...(args as [any]));
    }
  }
  context = {
    document, window, navigator: { platform: "MacIntel" }, Date: FakeDate,
    localStorage: {
      getItem: (k: string) => storage.get(k) ?? null,
      setItem: (k: string, v: string) => { storage.set(k, v); },
    },
    setTimeout: setTimer, clearTimeout: clearTimer,
    setInterval: () => 0, clearInterval() {},
    CSS: { escape: (v: string) => v },
    console, Event, Node: class {},
  };
  const loaded = load(rootFile);

  let attached = new Set<Any>();
  function render() {
    cursor = 0;
    dirty = false;
    pendingEffects = [];
    const output = loaded.OutlineView(props);
    keyCounts = new Map();
    treeElement = { type: "root", props: {}, children: [] };
    treeElement.children = flatten(output, null);
    all = descendants(treeElement);
    if (document.activeElement && !all.includes(document.activeElement)) document.activeElement = null;
    const nextAttached = new Set<Any>();
    for (const el of all) {
      if (el.props.ref) {
        el.props.ref.current = el;
        nextAttached.add(el.props.ref);
      }
    }
    for (const ref of attached) if (!nextAttached.has(ref)) ref.current = null;
    attached = nextAttached;
    const effects = pendingEffects;
    for (const layout of [true, false]) {
      for (const e of effects.filter((x) => x.layout === layout)) {
        if (typeof e.h.cleanup === "function") e.h.cleanup();
        e.h.cleanup = e.fn();
      }
    }
  }

  async function flush() {
    for (let i = 0; i < 40; i++) {
      await new Promise<void>((r) => setImmediate(r));
      if (dirty && !closed) render();
    }
    if (dirty) throw new Error("Outline did not settle");
  }
  async function advance(ms: number) {
    const end = now + ms;
    await flush();
    while (true) {
      const due = [...timers.entries()].filter(([, t]) => t.at <= end).sort((a, b) => a[1].at - b[1].at)[0];
      if (!due) break;
      const [id, t] = due;
      now = t.at;
      timers.delete(id);
      t.fn();
      await flush();
    }
    now = end;
    await flush();
  }
  const find = (pred: (el: Any) => boolean) => {
    const el = all.find(pred);
    assert.ok(el, "Expected element was not rendered");
    return el;
  };
  const event = () => ({
    preventDefault() {}, stopPropagation() {},
    currentTarget: { getBoundingClientRect: () => ({ left: 0, right: 0, top: 0, bottom: 0 }) },
    clientX: 0, clientY: 0,
  });
  const row = (id: string) => all.find((el) => el.props["data-node-id"] === id);
  const main = () => find((el) => matches(el, ".outline-main"));

  const f = {
    nodes, scrolls, focusCalls, storage, document, find, row, main, flush, advance,
    failAdding() { failAdd = true; },
    async click(el: Any) { await el.props.onClick(event()); await flush(); },
    async menu(id: string, label: string) {
      await row(id).props.onContextMenu(event());
      await flush();
      const menu = find((el) => el.component === "ContextMenu" && el.props.items.some((i: Any) => i.label === label));
      await menu.props.items.find((i: Any) => i.label === label).onClick();
      await flush();
    },
    async toolbar(label: string) {
      await find((el) => el.props["aria-label"] === "More outline actions").props.onClick(event());
      await flush();
      const menu = find((el) => el.component === "ContextMenu" && el.props.items.some((i: Any) => i.label === label));
      await menu.props.items.find((i: Any) => i.label === label).onClick();
      await flush();
    },
    async quickInput(text: string) {
      const input = find((el) => el.props.placeholder === "Add an item to this outline…");
      input.focus();
      input.props.onChange({ target: { value: text }, currentTarget: { value: text } });
      await flush();
    },
    async quickAdd(text: string) {
      await f.quickInput(text);
      await find((el) => matches(el, ".outline-quick-add")).props.onSubmit(event());
      await flush();
    },
    async remote(parent = "root") {
      insert(parent, "Remote item");
      props = { ...props, refreshTick: props.refreshTick + 1 };
      dirty = true;
      await flush();
    },
    editor() { return all.find((el) => el.type === "textarea"); },
    error() { return all.find((el) => matches(el, ".error"))?.children.join(""); },
    close() {
      closed = true;
      for (const h of hooks) if (typeof h?.cleanup === "function") h.cleanup();
      timers.clear();
    },
  };
  fixtures.push(f);
  await flush();
  return f;
}

test("adding a child reveals the new item and focuses its editor", async () => {
  const f = await fixture();
  const add = descendants(f.row("item11")).find((el) => el.props.title === "Add child");
  await f.click(add);
  await f.advance(50);
  const editor = f.editor();
  assert.ok(f.row("new1"));
  assert.deepEqual(f.scrolls.map((s) => s.id), ["new1"]);
  assert.equal(editor.closest("[data-node-id]").props["data-node-id"], "new1");
  assert.equal(editor.props.value, "");
  assert.ok(f.document.activeElement === editor);
});

test("adding a sibling through the menu and by pressing Enter reveals each new item", async () => {
  const f = await fixture();
  await f.menu("c", "Add sibling");
  await f.advance(50);
  assert.deepEqual(f.scrolls.map((s) => s.id), ["new1"]);
  { const ed = f.editor(); ed.value = "First"; ed.props.onChange({ target: ed, currentTarget: ed }); }
  await f.flush();
  f.editor().props.onKeyDown({ key: "Enter", shiftKey: false, preventDefault() {}, stopPropagation() {} });
  await f.flush();
  await f.advance(50);
  assert.deepEqual(f.scrolls.map((s) => s.id), ["new1", "new2"]);
  assert.equal(f.document.activeElement.closest("[data-node-id]").props["data-node-id"], "new2");
});

test("quick add scrolls to and highlights the new item without taking focus from the quick-add box", async () => {
  const f = await fixture();
  await f.quickAdd("Quick item");
  await f.advance(50);
  assert.deepEqual(f.scrolls.map((s) => s.id), ["new1"]);
  assert.ok(matches(f.row("new1"), ".is-jump-target"));
  assert.equal(f.document.activeElement.props.placeholder, "Add an item to this outline…");
});

test("a filtered new item becomes visible when it is added", async () => {
  const f = await fixture();
  await f.toolbar("Filter items…");
  const filter = f.find((el) => matches(el, ".outline-filter"));
  filter.props.onChange({ target: { value: "Alpha" } });
  await f.flush();
  await f.menu("a", "Add child");
  await f.advance(50);
  assert.deepEqual(f.scrolls.map((s) => s.id), ["new1"]);
  assert.equal(f.find((el) => matches(el, ".outline-filter")).props.value, "");
});

test("a matching filter stays in place when a matching quick-add item is created", async () => {
  const f = await fixture();
  await f.toolbar("Filter items…");
  f.find((el) => matches(el, ".outline-filter")).props.onChange({ target: { value: "Alpha" } });
  await f.flush();
  await f.quickAdd("Alpha two");
  assert.deepEqual(f.scrolls.map((s) => s.id), ["new1"]);
  assert.equal(f.find((el) => matches(el, ".outline-filter")).props.value, "Alpha");
});

test("a new child expands its folded parent", async () => {
  const f = await fixture({ collapsed: { b: true } });
  assert.equal(f.row("c"), undefined);
  await f.menu("b", "Add child");
  assert.deepEqual(f.scrolls.map((s) => s.id), ["new1"]);
  assert.ok(f.row("new1"));
});

for (const applyManually of [false, true]) {
  test("remote updates do not steal scroll or focus while editing" + (applyManually ? " when applied manually" : " after the idle delay"), async () => {
    const f = await fixture();
    await f.menu("c", "Add child");
    await f.advance(50);
    const editor = f.editor();
    editor.value = "Unsent draft"; editor.props.onChange({ target: editor, currentTarget: editor });
    await f.flush();
    editor.setSelectionRange(2, 5);
    f.scrolls.length = 0;
    f.focusCalls.length = 0;
    f.main().scrollTop = 80;
    const before = f.row("item0").getBoundingClientRect().top;

    await f.remote("root");
    assert.ok(f.find((el) => el.component === "OutlineUpdatesPill"), "remote update should wait while editing");
    assert.equal(f.row("new2"), undefined);
    assert.equal(f.scrolls.length, 0);

    if (applyManually) {
      const pill = f.find((el) => el.component === "OutlineUpdatesPill");
      pill.props.onApply();
      await f.flush();
    } else {
      await f.advance(5100);
    }
    assert.ok(f.row("new2"), "remote item should eventually appear");
    assert.equal(f.scrolls.length, 0);
    assert.equal(f.row("item0").getBoundingClientRect().top, before);
    assert.ok(f.document.activeElement === f.editor());
    assert.equal(f.editor().props.value, "Unsent draft");
    assert.equal(f.editor().selectionStart, 2);
    assert.equal(f.editor().selectionEnd, 5);
  });
}

test("remote updates preserve the position while the quick-add box is being typed in", async () => {
  const f = await fixture();
  await f.quickInput("Not yet submitted");
  const active = f.document.activeElement;
  f.main().scrollTop = 80;
  await f.remote("a");
  await f.advance(5100);
  assert.ok(f.row("new1"));
  assert.equal(f.scrolls.length, 0);
  assert.equal(f.main().scrollTop, 80);
  assert.ok(f.document.activeElement === active);
  assert.equal(active.props.value, "Not yet submitted");
});

test("remote updates also leave the view in place when the person is only reading", async () => {
  const f = await fixture();
  f.main().scrollTop = 120;
  await f.remote("root");
  await f.advance(50);
  assert.ok(f.row("new1"));
  assert.equal(f.scrolls.length, 0);
  assert.equal(f.main().scrollTop, 120);
});

test("a failed addition does not scroll", async () => {
  const f = await fixture();
  f.failAdding();
  await f.menu("a", "Add child");
  assert.equal(f.error(), "Could not add item");
  assert.equal(f.scrolls.length, 0);
});
