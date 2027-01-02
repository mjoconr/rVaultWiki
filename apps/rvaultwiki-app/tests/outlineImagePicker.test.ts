/** Run: node --test tests/outlineImagePicker.test.ts */
import { fixture, descendants, matches } from "./outlineViewFixture.ts";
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
  return { context, f, node, drop, shown, pages, attachments, toasts, conflicts, backend, type, keyPress };
}


async function phoneSetup(vaultId?: string) {
  const t: Any = await setup(vaultId);
  const file = new URL("../src/lib/outlineImagePicker.ts", import.meta.url);
  const { code } = await transformWithOxc(readFileSync(file, "utf8"), file.pathname, { lang: "ts" });
  const links = await t.f.dropModules();
  const source = code.replace(/^import .*$/gm, "").replace(/export /g, "");
  const picker: Any = {};
  runInContext("(function(beginOutlineItemDrop, exports) {\n" + source +
    "\nexports.pickImageForOutline = pickImageForOutline;\nexports.pickedImagePath = pickedImagePath;\n})",
    createContext({ URL, Error }))(links.beginOutlineItemDrop, picker);

  const reads: string[] = [];
  const readSource = t.backend.readAttachmentSource;
  t.backend.readAttachmentSource = async (path: string) => { reads.push(path); return readSource(path); };
  const options: Any[] = [];
  let resolve!: (v: string | null) => void;
  let reject!: (e: Error) => void;
  Object.assign(t.context, {
    pickImageForOutline: picker.pickImageForOutline,
    guardOutlineDrop: (target: Any) => {
      if (t.context.outlineGeneration.current !== target.generation) {
        throw new Error("The vault was closed, so the file wasn’t added.");
      }
    },
    open: (o: Any) => {
      options.push(o);
      return new Promise<string | null>((res, rej) => { resolve = res; reject = rej; });
    },
  });
  const appFile = new URL("../src/App.tsx", import.meta.url);
  const appCode = (await transformWithOxc(readFileSync(appFile, "utf8"), appFile.pathname, { lang: "tsx", jsx: { runtime: "automatic" } })).code;
  const found: Any[] = [];
  const visit = (n: Any) => {
    if (!n || typeof n !== "object") return;
    if (Array.isArray(n)) { n.forEach(visit); return; }
    if (n.type === "VariableDeclaration" && n.declarations.some((d: Any) => ["pickingOutlineImage", "pickOutlineImage"].includes(d.id.name))) {
      found.push(n);
      return;
    }
    for (const v of Object.values(n)) if (v && typeof v === "object") visit(v);
  };
  visit(parseAst(appCode));
  assert.equal(found.length, 2, "Found the app's image picker");
  found.sort((a, b) => a.start - b.start);
  runInContext(found.map((n) => appCode.slice(n.start, n.end)).join("\n") + "\nglobalThis.pick = pickOutlineImage;", t.context);
  await t.f.setProps({ phone: true, onAddImage: t.context.pick });

  const button = () => {
    const bar = t.f.find((el: Any) => matches(el, ".outline-edit-bar"));
    const b = descendants(bar).find((el: Any) => el.props["aria-label"] === "Add image");
    assert.ok(b);
    return b;
  };
  return { ...t, button, options, reads, picker,
    choose: (v: string | null) => resolve(v),
    fail: (e: Error) => reject(e),
  };
}

test("the phone editing bar adds a photo to the original item and preserves editor focus", async () => {
  const t = await phoneSetup();
  await t.f.menu("a", "Edit");
  await t.f.advance(20);
  await t.type("Unsaved photo text");
  const b = t.button();
  assert.equal(b.children.join(""), "+");
  for (const handler of ["onPointerDown", "onMouseDown"]) {
    let prevented = false;
    b.props[handler]({ preventDefault() { prevented = true; } });
    assert.ok(prevented, handler + " should keep focus");
  }
  const job = b.props.onClick();
  await t.f.flush();
  assert.equal(t.options.length, 1);
  assert.equal(t.options[0].pickerMode, "image");
  assert.equal(t.options[0].multiple, false);
  assert.equal(t.f.editor().props.value, "Unsaved photo text");

  await t.context.pick("a");
  assert.equal(t.options.length, 1, "Only one picker opens at a time");

  await t.f.editor().props.onBlur();
  await t.f.flush();
  await t.f.menu("b", "Edit");
  await t.f.advance(20);
  t.choose("file:///var/mobile/Library/Caches/My%20photo%20%23.png");
  await job;
  await t.f.flush();

  assert.deepEqual(t.reads, ["/var/mobile/Library/Caches/My photo #.png"]);
  assert.equal(t.attachments.length, 1);
  assert.equal(t.node("a").text, "Unsaved photo text");
  assert.deepEqual(t.node("a").links.map((l: Any) => l.target), ["attachment:" + attachmentId]);
  assert.deepEqual(t.node("b").links, []);
  assert.ok(t.shown("a").length > 0);
  assert.ok(t.pages[0].body.includes("attachment:" + attachmentId));
  assert.deepEqual(t.conflicts, []);
});

test("cancelling the photo picker adds nothing and allows another attempt", async () => {
  const t = await phoneSetup();
  await t.f.menu("a", "Edit");
  await t.f.advance(20);
  const first = t.button().props.onClick();
  t.choose(null);
  await first;
  await t.f.flush();
  assert.equal(t.attachments.length, 0);
  assert.equal(t.pages.length, 0);
  const second = t.button().props.onClick();
  assert.equal(t.options.length, 2);
  t.choose("/tmp/picture.png");
  await second;
  await t.f.flush();
  assert.deepEqual(t.reads, ["/tmp/picture.png"]);
  assert.equal(t.node("a").links.length, 1);
});

test("an empty new item survives while the photo picker is open and keeps the selected image", async () => {
  const t = await phoneSetup();
  await t.f.menu("a", "Add child");
  await t.f.advance(20);
  const id = t.f.editor().closest("[data-node-id]").props["data-node-id"];
  const job = t.button().props.onClick();
  await t.f.editor().props.onBlur();
  await t.f.flush();
  assert.ok(t.node(id));
  t.choose("file:///tmp/picture.png");
  await job;
  await t.f.flush();
  assert.ok(t.node(id));
  assert.equal(t.node(id).links.length, 1);
});

test("cancelling the photo picker discards an empty new item as usual", async () => {
  const t = await phoneSetup();
  await t.f.menu("a", "Add child");
  await t.f.advance(20);
  const id = t.f.editor().closest("[data-node-id]").props["data-node-id"];
  const job = t.button().props.onClick();
  await t.f.editor().props.onBlur();
  await t.f.flush();
  t.choose(null);
  await job;
  await t.f.flush();
  assert.equal(t.node(id), undefined);
  assert.equal(t.attachments.length, 0);
});

test("a selected photo is stored in the shared vault", async () => {
  const t = await phoneSetup("shared");
  await t.f.menu("a", "Edit");
  await t.f.advance(20);
  const calls: Any[] = [];
  const original = t.f.backend.addOutlineAttachmentLink;
  t.f.backend.addOutlineAttachmentLink = async (p: Any) => { calls.push(p); return original(p); };
  const job = t.button().props.onClick();
  t.choose("file:///tmp/picture.png");
  await job;
  await t.f.flush();
  assert.equal(t.attachments[0].vault, "shared");
  assert.equal(calls[0]?.vaultId, "shared");
});

test("closing the vault while picking prevents the image from being added", async () => {
  const t = await phoneSetup();
  await t.f.menu("a", "Edit");
  await t.f.advance(20);
  const job = t.button().props.onClick();
  t.context.outlineGeneration.current++;
  t.choose("file:///tmp/picture.png");
  await job;
  assert.equal(t.attachments.length, 0);
  assert.equal(t.reads.length, 0);
});

test("a photo picker error is shown and adds nothing", async () => {
  const t = await phoneSetup();
  await t.f.menu("a", "Edit");
  await t.f.advance(20);
  const job = t.button().props.onClick();
  t.fail(new Error("Picker failed"));
  await job;
  await t.f.flush();
  assert.equal(t.toasts.at(-1), "Picker failed");
  assert.equal(t.attachments.length, 0);
});
