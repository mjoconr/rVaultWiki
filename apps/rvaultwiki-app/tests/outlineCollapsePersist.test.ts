import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { descendants, fixture, matches, type Any } from "./outlineViewFixture.ts";

const primaryKey = "rvw.outline.collapsed.primary.root";
const vaultKey = "rvw.outline.collapsed.vault-one.root";

async function toggle(f: Any, id: string) {
  const caret = descendants(f.row(id)).find((el) => matches(el, "button.outline-caret"));
  assert.ok(caret, "caret for " + id);
  await f.click(caret);
}

for (const phone of [false, true]) {
  test((phone ? "phone" : "desktop") + ": open and closed items survive reopening and sync refreshes", async () => {
    const storage = new Map<string, string>();
    const props = { vaultId: "vault-one", phone };
    const f = await fixture({ storage, props });
    await toggle(f, "b");
    await toggle(f, "a");
    f.close();

    const g = await fixture({ storage, props });
    assert.ok(!g.row("b"));
    g.nodes.find((n: Any) => n.id === "c").status = "blocked";
    await g.remote("a");
    await g.refresh();
    assert.ok(!g.row("b"));
    await toggle(g, "a");
    assert.ok(g.row("b"));
    assert.ok(!g.row("c"));
    g.close();

    const h = await fixture({ storage, props });
    assert.ok(h.row("b"));
    assert.ok(!h.row("c"));
  });
}

test("a delayed add keeps later collapse changes saved after reopening", async () => {
  const storage = new Map([[primaryKey, JSON.stringify({ b: true })]]);
  const f = await fixture({ storage });
  f.nodes.push({ ...f.nodes.find((n: Any) => n.id === "item1"), id: "other-child", parent_id: "item1", text: "Other child" });
  await f.refresh();
  const original = f.backend.addOutlineNode;
  let release!: () => void;
  const gate = new Promise<void>((r) => { release = r; });
  f.backend.addOutlineNode = async (p: Any) => { await gate; return original(p); };
  const adding = f.menu("b", "Add child");
  await f.flush();
  await toggle(f, "item1");
  release();
  await adding;
  await f.flush();
  const saved = JSON.parse(storage.get(primaryKey)!);
  f.close();
  assert.ok(!saved.b, "the parent of the added child opens");
  assert.equal(saved.item1, true, "the later collapse remains saved");
  const g = await fixture({ storage });
  assert.ok(!g.row("other-child"));
});

test("a delayed indent keeps later collapse changes saved after reopening", async () => {
  const storage = new Map([[primaryKey, JSON.stringify({ a: true })]]);
  const f = await fixture({ storage });
  let release!: () => void;
  const gate = new Promise<void>((r) => { release = r; });
  f.backend.moveOutlineNode = async (p: Any) => {
    await gate;
    const node = f.nodes.find((n: Any) => n.id === p.id);
    node.parent_id = p.newParentId;
    return { outcome: "saved", node: { ...node }, rev: {}, warnings: [] };
  };
  f.nodes.push({ ...f.nodes.find((n: Any) => n.id === "item1"), id: "other-child", parent_id: "item1", text: "Other child" });
  await f.refresh();
  const moving = f.menu("item0", "Indent");
  await f.flush();
  await toggle(f, "item1");
  release();
  await moving;
  await f.flush();
  const saved = JSON.parse(storage.get(primaryKey)!);
  f.close();
  assert.equal(saved.item1, true, "the later collapse remains saved");
  const g = await fixture({ storage });
  assert.ok(g.row("b"), "the destination of the indented item opens");
  assert.ok(!g.row("other-child"));
});

test("the same vault remembers collapse state whether opened directly or mounted", async () => {
  const storage = new Map<string, string>();
  const direct = { storageVaultId: "vault-one" };
  const f = await fixture({ storage, props: direct });
  await toggle(f, "a");
  f.close();

  const mounted = await fixture({ storage, props: { vaultId: "vault-one", storageVaultId: "vault-one" } });
  const hiddenWhenMounted = !mounted.row("b");
  if (!hiddenWhenMounted) await toggle(mounted, "a");
  await toggle(mounted, "a");
  await toggle(mounted, "b");
  mounted.close();

  const reopened = await fixture({ storage, props: direct });
  assert.equal(hiddenWhenMounted, true);
  assert.ok(reopened.row("b"));
  assert.ok(!reopened.row("c"));
});

test("previously saved primary and mounted collapse states are restored", async () => {
  for (const key of [primaryKey, vaultKey]) {
    const storage = new Map([[key, JSON.stringify({ a: true })]]);
    for (const props of [
      { storageVaultId: "vault-one" },
      { vaultId: "vault-one", storageVaultId: "vault-one" },
    ]) {
      const f = await fixture({ storage: new Map(storage), props });
      const hidden = !f.row("b");
      await f.toolbar("Expand all");
      f.close();
      assert.equal(hidden, true);
    }
    const f = await fixture({ storage, props: { storageVaultId: "vault-one" } });
    await f.toolbar("Expand all");
    f.close();
    const g = await fixture({ storage, props: { vaultId: "vault-one", storageVaultId: "vault-one" } });
    assert.ok(g.row("b"), "expand all replaces the older saved state");
    g.close();
  }
});

test("the app gives the outline the actual id of its vault for saved view state", () => {
  const app = readFileSync(new URL("../src/App.tsx", import.meta.url), "utf8");
  const view = app.slice(app.indexOf("<OutlineView"), app.indexOf("/>", app.indexOf("<OutlineView")));
  assert.match(view, /storageVaultId=\{activeExtraTab\.vaultId \?\? vault\.vault_id\}/);
});

test("changing the outline without remounting loads that outline's saved state", async () => {
  const storage = new Map([
    [primaryKey, JSON.stringify({ a: true })],
    [vaultKey, JSON.stringify({ b: true })],
  ]);
  const f = await fixture({ storage });
  assert.ok(!f.row("b"));
  await f.setProps({ vaultId: "vault-one" });
  const sharedVisible = !!f.row("b") && !f.row("c");
  await toggle(f, "a");
  f.close();
  assert.equal(sharedVisible, true);
  assert.deepEqual(JSON.parse(storage.get(primaryKey)!), { a: true });
  assert.deepEqual(JSON.parse(storage.get(vaultKey)!), { b: true, a: true });
});
