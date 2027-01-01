/** Run: node --test tests/outlineFileDrop.test.ts */
import test from "node:test";
import assert from "node:assert/strict";
import {
  appendAttachmentLink,
  createDropQueue,
  dropFilesOnOutline,
  fileDropTarget,
  resolveOutlinePage,
  type OutlineDropDeps,
  type OutlineDropFile,
  type OutlineDropTarget,
} from "../src/lib/outlineFileDrop.ts";
import { VIDEO_MAX_BYTES } from "../src/lib/attachmentLimits.ts";

function fixture() {
  type P = { id: string; display_name: string; body: string; vault: string };
  const pages: P[] = [];
  const attachments: { id: string; page: string; filename: string; vault: string; data: string }[] = [];
  let n = 0;
  const outOfVault = (v?: string) => {
    if (!v) throw new Error("vault must be explicit");
    return v;
  };
  const deps: OutlineDropDeps = {
    listOutlines: async (v) => {
      outOfVault(v);
      return [
        { id: "o1", title: "Agent - rVaultWiki" },
        { id: "o2", title: "Another outline" },
      ];
    },
    listPages: async (v) => pages.filter((p) => p.vault === outOfVault(v)),
    createPage: async (name, body = "", v) => {
      const p = { id: "p" + ++n, display_name: name, body, vault: outOfVault(v) };
      pages.push(p);
      return p;
    },
    readAttachmentSource: async (path) => {
      throw new Error("unreadable " + path);
    },
    decode: (data, mime) => new Blob([data], { type: mime }),
    encode: async (b) => b.text(),
    preparePicture: async (file, filename) => ({
      blob: file.text ? new Blob(["small"]) : file,
      filename: filename.replace(/\.[^.]+$/, ".jpg"),
      shrunk: true,
      originalSize: file.size,
    }),
    addAttachmentBytes: async (page, filename, data, v) => {
      const a = { id: "a" + ++n, page, filename, vault: outOfVault(v), data };
      attachments.push(a);
      return {
        id: a.id,
        page_id: page,
        filename,
        mime_type: /\.(jpg|png)$/.test(filename) ? "image/jpeg" : "application/octet-stream",
        size: data.length,
        created_at: 0,
      };
    },
    deleteAttachment: async (id) => {
      const i = attachments.findIndex((a) => a.id === id);
      if (i >= 0) attachments.splice(i, 1);
    },
    appendLink: async (page, target, link) => {
      const p = pages.find((x) => x.id === page.id && x.vault === target.storageVaultId)!;
      p.body = appendAttachmentLink(p.body, link);
    },
    guard: () => {},
    errorText: (e) => (e instanceof Error ? e.message : String(e)),
  };
  return { deps, pages, attachments };
}

const primary: OutlineDropTarget = { outlineId: "o1", storageVaultId: "main", generation: 0 };
const shared: OutlineDropTarget = { outlineId: "o1", vaultId: "shared", storageVaultId: "shared", generation: 0 };
const file = (name: string, mime = "", size?: number): OutlineDropFile => {
  const blob = new Blob(["original contents"], { type: mime });
  return { name, mime, size: size ?? blob.size, blob };
};

test("creates the outline's page and reuses it for later drops", async () => {
  const f = fixture();
  const first = await dropFilesOnOutline(f.deps, primary, [file("notes.pdf", "application/pdf")]);
  assert.equal(first.created, true);
  assert.equal(f.pages.length, 1);
  assert.equal(f.pages[0].display_name, "Agent - rVaultWiki");
  assert.equal(f.pages[0].body, "[notes.pdf](attachment:" + f.attachments[0].id + ")\n");

  const second = await dropFilesOnOutline(f.deps, primary, [file("photo.png", "image/png"), file("two.txt", "text/plain")]);
  assert.equal(second.created, false);
  assert.equal(f.pages.length, 1);
  assert.equal(second.page?.id, first.page?.id);
  assert.equal(f.attachments[1].data, "small");
  assert.ok(f.pages[0].body.includes("![photo.jpg](attachment:" + f.attachments[1].id + ")"));
  assert.ok(f.pages[0].body.includes("[two.txt](attachment:" + f.attachments[2].id + ")"));
  assert.equal(second.notes.length, 1);

  await dropFilesOnOutline(f.deps, { ...primary, outlineId: "o2" }, [file("three.txt", "text/plain")]);
  assert.deepEqual(f.pages.map((p) => p.display_name), ["Agent - rVaultWiki", "Another outline"]);
});

test("uses an existing page in the outline's vault and keeps existing text", async () => {
  const f = fixture();
  f.pages.push({ id: "main-page", display_name: "Agent - rVaultWiki", body: "Main text", vault: "main" });
  f.pages.push({ id: "shared-page", display_name: "agent -  rvaultwiki", body: "Existing text", vault: "shared" });
  const r = await dropFilesOnOutline(f.deps, shared, [file("notes.txt", "text/plain")]);
  assert.equal(r.page?.id, "shared-page");
  assert.equal(f.pages.length, 2);
  assert.equal(f.pages[0].body, "Main text");
  assert.equal(f.pages[1].body, "Existing text\n\n[notes.txt](attachment:" + f.attachments[0].id + ")\n");
  assert.equal(f.attachments[0].vault, "shared");
});

test("creates a page in the shared vault when only another vault has that title", async () => {
  const f = fixture();
  f.pages.push({ id: "main-page", display_name: "Agent - rVaultWiki", body: "Main text", vault: "main" });
  await dropFilesOnOutline(f.deps, shared, [file("notes.txt", "text/plain")]);
  assert.equal(f.pages.length, 2);
  assert.equal(f.pages[1].vault, "shared");
  assert.equal(f.pages[1].display_name, "Agent - rVaultWiki");
});

test("quick successive drops are serialised onto one page", async () => {
  const f = fixture();
  const queue = createDropQueue();
  await Promise.all([
    queue(() => dropFilesOnOutline(f.deps, primary, [file("a.txt", "text/plain")])),
    queue(() => dropFilesOnOutline(f.deps, primary, [file("b.txt", "text/plain")])),
    queue(() => dropFilesOnOutline(f.deps, primary, [file("c.txt", "text/plain")])),
  ]);
  assert.equal(f.pages.length, 1);
  assert.equal(f.attachments.length, 3);
  await assert.rejects(queue(async () => { throw new Error("failed"); }));
  assert.equal(await queue(async () => 1), 1);
});

test("reuses a page created elsewhere between lookup and creation", async () => {
  const f = fixture();
  const create = f.deps.createPage;
  f.deps.createPage = async (name, body, v) => {
    await create(name, body, v);
    throw new Error("already exists");
  };
  const r = await resolveOutlinePage(f.deps, primary, () => {});
  assert.equal(r.created, false);
  assert.equal(f.pages.length, 1);
});

test("keeps existing video and oversized file handling", async () => {
  const f = fixture();
  const r = await dropFilesOnOutline(f.deps, primary, [
    file("small.mp4", "video/mp4", VIDEO_MAX_BYTES),
    file("large.mp4", "video/mp4", VIDEO_MAX_BYTES + 1),
    { name: "huge.bin", mime: "", size: VIDEO_MAX_BYTES + 1 },
    { name: "", mime: "", size: 0, path: "missing" },
  ]);
  assert.deepEqual(r.added, ["small.mp4"]);
  assert.deepEqual(r.bigVideos, [{ filename: "large.mp4", size: VIDEO_MAX_BYTES + 1 }]);
  assert.equal(r.errors.length, 2);

  const empty = fixture();
  const none = await dropFilesOnOutline(empty.deps, primary, [{ name: "", mime: "", size: 0, path: "folder" }]);
  assert.equal(none.page, null);
  assert.equal(empty.pages.length, 0);
});

test("reads dropped paths through the existing attachment reader", async () => {
  const f = fixture();
  f.deps.readAttachmentSource = async (path) => ({
    filename: path,
    mime_type: "video/mp4",
    size: VIDEO_MAX_BYTES + 1,
    data_b64: null,
  });
  const r = await dropFilesOnOutline(f.deps, primary, [{ name: "", mime: "", size: 0, path: "movie.mp4" }]);
  assert.equal(r.bigVideos.length, 1);
  assert.equal(f.pages.length, 0);
});

test("reports a missing outline and removes an attachment if its link can't be saved", async () => {
  const f = fixture();
  await assert.rejects(dropFilesOnOutline(f.deps, { ...primary, outlineId: "gone" }, [file("a.txt")]));
  f.deps.appendLink = async () => { throw new Error("save failed"); };
  const r = await dropFilesOnOutline(f.deps, primary, [file("a.txt", "text/plain")]);
  assert.deepEqual(r.errors, ["save failed"]);
  assert.deepEqual(r.added, []);
  assert.equal(f.attachments.length, 0);
});

test("stops when the vault is closed", async () => {
  const f = fixture();
  let closed = false;
  f.deps.guard = () => { if (closed) throw new Error("closed"); };
  const read = f.deps.encode;
  f.deps.encode = async (b) => { closed = true; return read(b); };
  await assert.rejects(dropFilesOnOutline(f.deps, primary, [file("a.txt", "text/plain")]), /closed/);
  assert.equal(f.pages.length, 0);
  assert.equal(f.attachments.length, 0);
});

test("routes wiki page drops as before and recognises outline drops", () => {
  const element = (classes: string[], key?: string) => {
    const el = {
      closest(selector: string) {
        return selector.split(",").map((s) => s.trim()).some((s) => classes.includes(s)) ? el : null;
      },
      getAttribute: (name: string) => (name === "data-outline-file-drop" ? key ?? null : null),
    };
    return el;
  };
  assert.deepEqual(fileDropTarget(element([".editor"])), { kind: "page" });
  assert.deepEqual(fileDropTarget(element([".editor-input"])), { kind: "page" });
  assert.deepEqual(fileDropTarget(element([".page-view"])), { kind: "page" });
  assert.deepEqual(fileDropTarget(element(["[data-outline-file-drop]"], "outline:primary:o1")), { kind: "outline", key: "outline:primary:o1" });
  assert.equal(fileDropTarget(element(["[data-outline-file-drop]", ".modal-backdrop"], "outline:primary:o1")), null);
  assert.equal(fileDropTarget(element([".sidebar"])), null);
  assert.equal(fileDropTarget(null), null);
});

test("appends attachment links without changing existing text", () => {
  assert.equal(appendAttachmentLink("", "L"), "L\n");
  assert.equal(appendAttachmentLink("text", "L"), "text\n\nL\n");
  assert.equal(appendAttachmentLink("text\n", "L"), "text\n\nL\n");
  assert.equal(appendAttachmentLink("text\n\n", "L"), "text\n\nL\n");
  assert.equal(appendAttachmentLink("text\r\nmore", "L"), "text\r\nmore\r\n\r\nL\r\n");
});
