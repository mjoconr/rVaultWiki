/** Run: node --test tests/outlineItemFileDrop.test.ts */
import { fixture, descendants } from "./outlineViewFixture.ts";
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createContext, runInContext } from "node:vm";
import { parseAst, transformWithOxc } from "vite";
import * as dropLib from "../src/lib/outlineFileDrop.ts";

type Any = any;
const attachmentId = "11111111-2222-3333-4444-555555555550";

async function setup(vaultId?: string) {
  const f: Any = await fixture();
  let rev = 1;
  const history: Any[] = [];
  const pages: Any[] = [];
  const attachments: Any[] = [];
  const toasts: Any[] = [];
  const conflicts: string[] = [];
  const node = (id: string) => f.nodes.find((n: Any) => n.id === id);
  const record = (n: Any, op: string, extra: Any = {}) => {
    const base = n.head_rev;
    n.head_rev = "r" + ++rev;
    const r = { id: n.head_rev, node_id: n.id, op, base_rev: base, ...extra };
    history.push(r);
    return { outcome: "saved", node: structuredClone(n), rev: r, warnings: [] };
  };
  f.backend.editOutlineNode = async (p: Any) => {
    const n = node(p.id);
    if (p.expectRev && p.expectRev !== n.head_rev) {
      conflicts.push("edit");
      return { outcome: "conflict", current: structuredClone(n) };
    }
    if (n.text === p.text) return { outcome: "no_op", node: structuredClone(n) };
    const prev = n.text;
    n.text = p.text;
    return record(n, "edit", { prev_text: prev, new_text: n.text });
  };
  f.backend.addOutlineAttachmentLink = async (p: Any) => {
    const n = node(p.id);
    assert.ok(n && !n.deleted, "The target item must exist");
    assert.equal(p.outlineId, "root");
    const prev = structuredClone(n.links);
    n.links = [...n.links, p.link];
    return record(n, "edit", { prev_text: n.text, new_text: n.text, prev_links: prev, new_links: structuredClone(n.links) });
  };
  f.backend.deleteOutlineNode = async (id: string) => {
    const i = f.nodes.findIndex((n: Any) => n.id === id);
    if (i >= 0) f.nodes.splice(i, 1);
    return { outcome: "saved" };
  };
  f.backend.getOutlineTimeline = async (p: Any) => ({
    entries: history.filter((h) => h.node_id === p.nodeId).reverse().map((r) => ({ rev: r })),
  });
  f.backend.attachmentDataUrl = async () => "data:image/png;base64,AAAA";
  f.backend.openUrl = async () => {};

  const backend: Any = {
    ...f.backend,
    addOutlineAttachmentLink: (p: Any) => f.backend.addOutlineAttachmentLink(p),
    getOutlineTree: (...args: Any[]) => f.backend.getOutlineTree(...args),
    getOutlineTimeline: (p: Any) => f.backend.getOutlineTimeline(p),
    listOutlines: async () => [{ id: "root", title: "Outline" }],
    listPages: async () => pages,
    createPage: async (name: string) => {
      const p = { id: "page", display_name: name, body: "" };
      pages.push(p);
      return p;
    },
    readAttachmentSource: async () => ({ filename: "picture.png", mime_type: "image/png", size: 4, data_b64: "data" }),
    addAttachmentBytes: async (page: string, filename: string, data: string, v: string) => {
      const id = attachments.length === 0 ? attachmentId : attachmentId.slice(0, -1) + attachments.length;
      const a = { id, page_id: page, filename, mime_type: filename.endsWith(".jpg") ? "image/jpeg" : "application/pdf", size: 4, created_at: 0, vault: v, data };
      attachments.push(a);
      return a;
    },
    deleteAttachment: async (id: string) => {
      const i = attachments.findIndex((a) => a.id === id);
      if (i >= 0) attachments.splice(i, 1);
    },
  };

  const listeners = new Map<string, Any>();
  let nativeDrop: Any;
  let hit: Any = f.row("a");
  const key = "outline:" + (vaultId ?? "primary") + ":root";
  const context: Any = createContext({
    ...dropLib,
    ...(await f.dropModules()),
    backend,
    vault: { vault_id: "main" },
    activeExtraTab: { kind: "outline", key, id: "root", vaultId },
    useRef: (v: Any) => ({ current: v }),
    useEffect: (fn: Any) => fn(),
    useCallback: (fn: Any) => fn,
    Date,
    Array,
    File,
    Element: class {},
    createDropQueue: dropLib.createDropQueue,
    outlineDropQueue: { current: dropLib.createDropQueue() },
    outlineGeneration: { current: 0 },
    guardOutlineDrop() {},
    appendOutlineLink: async (_page: Any, _target: Any, link: string) => {
      pages[0].body = dropLib.appendAttachmentLink(pages[0].body, link);
    },
    base64ToBlob: (data: string, mime: string) => new Blob([data], { type: mime }),
    fileToBase64: async (b: Blob) => b.text(),
    preparePicture: async (b: Blob, filename: string) => ({ blob: b, filename: filename.replace(/\.png$/, ".jpg"), shrunk: false, originalSize: b.size }),
    errorText: (e: Any) => e instanceof Error ? e.message : String(e),
    refreshOutlineDrop() {},
    setBigVideos() {},
    toast: (m: Any) => toasts.push(m),
    showOutlineDropToast: (_p: Any, _t: Any, m: string) => toasts.push(m),
    attachPaths() {},
    attachFiles() {},
    window: {
      devicePixelRatio: 1,
      addEventListener: (name: string, fn: Any) => listeners.set(name, fn),
      removeEventListener() {},
    },
    document: { elementFromPoint: () => hit },
    getCurrentWebview: () => ({
      onDragDropEvent: async (fn: Any) => { nativeDrop = fn; return () => {}; },
    }),
  });

  const appFile = new URL("../src/App.tsx", import.meta.url);
  const source = readFileSync(appFile, "utf8");
  const { code } = await transformWithOxc(source, appFile.pathname, { lang: "tsx", jsx: { runtime: "automatic" } });
  const ast: Any = parseAst(code);
  const wanted: Any[] = [];
  const names = new Set(["dropOnOutline", "outlineDropRef", "attachPathsRef", "lastHtmlDrop"]);
  function visit(n: Any) {
    if (!n || typeof n !== "object") return;
    if (Array.isArray(n)) { n.forEach(visit); return; }
    if (n.type === "VariableDeclaration" && n.declarations.some((d: Any) => names.has(d.id.name))) {
      wanted.push(n); return;
    }
    if (n.type === "ExpressionStatement") {
      const text = code.slice(n.start, n.end);
      if (text.startsWith("outlineDropRef.current =")) { wanted.push(n); return; }
      if (text.startsWith("useEffect(") && (text.includes("onDragDropEvent") || text.includes('addEventListener("dragover"'))) {
        wanted.push(n); return;
      }
    }
    for (const v of Object.values(n)) if (v && typeof v === "object") visit(v);
  }
  visit(ast);
  wanted.sort((a, b) => a.start - b.start);
  assert.equal(wanted.length, 7, "Found the app's drop handlers");
  runInContext(wanted.map((n) => code.slice(n.start, n.end)).join("\n") + "\nglobalThis.queue = outlineDropQueue.current;", context);
  await f.flush();

  async function drop(path: "native" | "web", id: string | null = "a", filename = "picture.png") {
    const row = id ? f.row(id) : f.find((el: Any) => el.props["data-outline-file-drop"]);
    assert.ok(row);
    const adapt = (el: Any): Any => el && {
      closest(selector: string) {
        for (let c = el; c; c = c.parentElement) {
          for (const s of selector.split(",").map((x) => x.trim())) {
            const attr = /^\[([^\]]+)\]$/.exec(s);
            if (attr ? c.props[attr[1]] !== undefined : s.startsWith(".") && String(c.props.className ?? "").split(/\s+/).includes(s.slice(1))) return adapt(c);
          }
        }
        return null;
      },
      getAttribute: (name: string) => vaultId && name === "data-outline-file-drop" ? key : rowAttr(el, name),
    };
    hit = adapt(id && f.editor()?.closest("[data-node-id]") === row ? f.editor() : row);
    if (path === "native") {
      nativeDrop({ payload: { type: "drop", paths: ["/tmp/" + filename], position: { x: 10, y: 10 } } });
    } else {
      class Target {}
      context.Element = Target;
      Object.setPrototypeOf(hit, Target.prototype);
      listeners.get("drop")({
        target: hit,
        dataTransfer: { files: [new File(["data"], filename, { type: filename.endsWith(".png") ? "image/png" : "application/pdf" })] },
        preventDefault() {},
      });
    }
    // Wait for the serialised drop queue to drain.
    await f.flush();
    await context.queue(async () => {});
    await f.flush();
  }
  const rowAttr = (el: Any, name: string) => el.props[name] ?? null;
  function shown(id: string) {
    const row = f.row(id);
    return descendants(row).filter((el: Any) =>
      String(el.props.title ?? "").startsWith("attachment:") ||
      String(el.props["data-attachment-id"] ?? "") !== "");
  }
  async function type(text: string) {
    const ed = f.editor();
    assert.ok(ed);
    ed.value = text;
    ed.props.onChange({ target: ed, currentTarget: ed });
    await f.flush();
  }
  async function keyPress(k: string) {
    const ed = f.editor();
    assert.ok(ed);
    ed.props.onKeyDown({
      key: k, shiftKey: true, currentTarget: ed, target: ed,
      nativeEvent: { isComposing: false }, preventDefault() {}, stopPropagation() {},
    });
    await f.flush();
  }
  return { f, node, drop, shown, pages, attachments, toasts, conflicts, backend, type, keyPress };
}

for (const path of ["native", "web"] as const) {
  test(path + " drop on an outline item saves and shows the image link on that item", async () => {
    const t = await setup();
    await t.drop(path, "b");
    assert.equal(t.attachments.length, 1);
    assert.deepEqual(t.node("b").links.map((l: Any) => l.target), ["attachment:" + attachmentId]);
    assert.equal(t.node("b").links[0].label, "picture.jpg");
    assert.equal(t.node("b").text, "Beta");
    assert.deepEqual(t.node("a").links, []);
    assert.ok(t.shown("b").length > 0, "The item should show the attachment");
    assert.ok(t.pages[0].body.includes("attachment:" + attachmentId));
  });

  test(path + " drop while editing keeps the draft and saves both text and image", async () => {
    const t = await setup();
    await t.f.menu("a", "Edit");
    await t.type("Unsaved text");
    await t.drop(path, "a");
    assert.ok(t.f.editor(), "The editor should stay open");
    assert.equal(t.f.editor().props.value, "Unsaved text");
    await t.keyPress("Enter");
    assert.deepEqual(t.conflicts, []);
    assert.equal(t.node("a").text, "Unsaved text");
    assert.deepEqual(t.node("a").links.map((l: Any) => l.target), ["attachment:" + attachmentId]);
    assert.ok(t.shown("a").length > 0);
  });
}

test("dropping on empty outline space still adds the file only to the wiki page", async () => {
  const t = await setup();
  await t.drop("web", null, "notes.pdf");
  assert.equal(t.attachments.length, 1);
  assert.ok(t.f.nodes.every((n: Any) => n.links.length === 0));
  assert.ok(t.pages[0].body.includes("[notes.pdf]"));
});

test("a new empty item keeps an image dropped onto it", async () => {
  const t = await setup();
  await t.f.menu("a", "Add child");
  await t.f.advance(20);
  const id = t.f.editor().closest("[data-node-id]").props["data-node-id"];
  await t.drop("native", id);
  await t.keyPress("Enter");
  assert.ok(t.node(id), "An item containing an image must not be discarded");
  assert.equal(t.node(id).links.length, 1);
  assert.deepEqual(t.conflicts, []);
});

test("shared vault drops link the file in that vault", async () => {
  const t = await setup("shared");
  // The fixture displays the primary outline; the app must still write to the shared vault.
  const calls: Any[] = [];
  const original = t.f.backend.addOutlineAttachmentLink;
  t.f.backend.addOutlineAttachmentLink = async (p: Any) => { calls.push(p); return original(p); };
  await t.drop("native", "a");
  assert.equal(t.attachments[0].vault, "shared");
  assert.equal(calls[0]?.vaultId, "shared");
});

test("a refresh started before the drop cannot hide the added image", async () => {
  const t = await setup();
  const original = t.f.backend.getOutlineTree;
  const old = await original();
  let release!: () => void;
  const gate = new Promise<void>((r) => { release = r; });
  let held = 0;
  t.f.backend.getOutlineTree = async (...args: Any[]) => {
    if (held < 2) {
      held++;
      await gate;
      return structuredClone(old);
    }
    return original(...args);
  };
  await t.f.refresh();
  let finished = false;
  const dropping = t.drop("native", "a").then(() => { finished = true; });
  await t.f.flush();
  release();
  await dropping;
  await t.f.flush();
  assert.ok(finished);
  assert.equal(t.node("a").links.length, 1);
  assert.ok(t.shown("a").length > 0);
});

test("finishing an edit while the image link is being saved keeps both changes", async () => {
  const t = await setup();
  await t.f.menu("a", "Edit");
  await t.type("Text typed during drop");
  const original = t.f.backend.addOutlineAttachmentLink;
  let release!: () => void;
  const gate = new Promise<void>((r) => { release = r; });
  let started = false;
  t.f.backend.addOutlineAttachmentLink = async (p: Any) => {
    started = true;
    await gate;
    return original(p);
  };
  const dropping = t.drop("web", "a");
  await t.f.flush();
  assert.ok(started);
  await t.keyPress("Enter");
  release();
  await dropping;
  await t.f.flush();
  assert.deepEqual(t.conflicts, []);
  assert.equal(t.node("a").text, "Text typed during drop");
  assert.equal(t.node("a").links.length, 1);
});

test("closing an empty new item while its image is being added keeps the item", async () => {
  const t = await setup();
  await t.f.menu("a", "Add child");
  await t.f.advance(20);
  const id = t.f.editor().closest("[data-node-id]").props["data-node-id"];
  const original = t.backend.addAttachmentBytes;
  let release!: () => void;
  const gate = new Promise<void>((r) => { release = r; });
  t.backend.addAttachmentBytes = async (...args: Any[]) => {
    await gate;
    return original(...args);
  };
  const dropping = t.drop("native", id);
  await t.f.flush();
  await t.keyPress("Escape");
  release();
  await dropping;
  await t.f.flush();
  assert.ok(t.node(id));
  assert.equal(t.node(id).links.length, 1);
});

test("if the item was deleted during the drop, the saved file remains on the wiki page", async () => {
  const t = await setup();
  t.f.backend.addOutlineAttachmentLink = async () => { throw new Error("This outline item is no longer available."); };
  await t.drop("native", "a");
  assert.equal(t.attachments.length, 1);
  assert.ok(t.pages[0].body.includes("attachment:" + attachmentId));
  assert.match(String(t.toasts.at(-1)), /wasn’t added to the outline item/);
});

test("a concurrent text change still produces a conflict instead of losing either change", async () => {
  const t = await setup();
  await t.f.menu("a", "Edit");
  await t.type("My unsaved text");
  await t.f.backend.editOutlineNode({ id: "a", text: "Changed elsewhere", expectRev: t.node("a").head_rev });
  await t.drop("native", "a");
  await t.keyPress("Enter");
  assert.deepEqual(t.conflicts, ["edit"]);
  assert.equal(t.node("a").text, "Changed elsewhere");
  assert.equal(t.node("a").links.length, 1);
});

test("opening an item's image link shows a preview", async () => {
  const t = await setup();
  await t.drop("web", "a");
  await t.f.click(t.shown("a")[0]);
  const modal = t.f.find((el: Any) => el.component === "OutlineAttachmentPreview" && el.props.id === attachmentId && el.props.label === "picture.jpg");
  assert.ok(modal);
});
