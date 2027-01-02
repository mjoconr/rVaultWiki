/** Regression checks for Tab indenting the item being edited under the sibling shown above it.
 * Run: node --test tests/outlineIndentJump.test.ts */
import { fixture } from "./outlineViewFixture.ts";
import test from "node:test";
import assert from "node:assert/strict";

type Any = any;

async function setup(stored: "matched" | "blocked-later" = "matched") {
  const f: Any = await fixture();
  const mk = (id: string, parent: string, text: string, status = "open") => ({
    id, outline_id: "root", parent_id: parent, order_key: id, text, status,
    modified_by: "Owner", created_at: 1, modified_at: 1, deleted: false, head_rev: "r1",
    links: [], device_id: "device",
  });
  // Displayed order is always A (blocked), B, C.
  // "blocked-later" saves B before A, so the saved previous sibling of C is A.
  const children = stored === "blocked-later"
    ? [mk("B", "P", "Second child"), mk("A", "P", "First child", "blocked"), mk("C", "P", "x")]
    : [mk("A", "P", "First child", "blocked"), mk("B", "P", "Second child"), mk("C", "P", "x")];
  f.nodes.push(mk("P", "root", "Parent"), ...children);
  let rev = 1;
  const moves: Any[] = [];
  const node = (id: string) => f.nodes.find((n: Any) => n.id === id);
  f.backend.editOutlineNode = async (p: Any) => {
    const n = node(p.id);
    if (p.expectRev && p.expectRev !== n.head_rev) return { outcome: "conflict", current: { ...n } };
    n.text = p.text;
    n.head_rev = "r" + ++rev;
    return { outcome: "saved", node: { ...n }, rev: {}, warnings: [] };
  };
  f.backend.moveOutlineNode = async (p: Any) => {
    moves.push({ ...p });
    const n = node(p.id);
    if (p.expectRev && p.expectRev !== n.head_rev) return { outcome: "conflict", current: { ...n } };
    f.nodes.splice(f.nodes.indexOf(n), 1);
    n.parent_id = p.newParentId;
    if (p.beforeId) f.nodes.splice(f.nodes.findIndex((x: Any) => x.id === p.beforeId), 0, n);
    else if (p.afterId) f.nodes.splice(f.nodes.findIndex((x: Any) => x.id === p.afterId) + 1, 0, n);
    else f.nodes.push(n);
    n.head_rev = "r" + ++rev;
    return { outcome: "saved", node: { ...n }, rev: {}, warnings: [] };
  };
  f.backend.deleteOutlineNode = async (id: string) => {
    const i = f.nodes.findIndex((n: Any) => n.id === id);
    if (i >= 0) f.nodes.splice(i, 1);
    return { outcome: "saved" };
  };
  f.backend.getOutlineTimeline = async () => ({ entries: [] });
  await f.refresh();
  await f.flush();

  async function key(k: string, extra: Any = {}) {
    const ed = f.editor();
    assert.ok(ed, "Editor should be open");
    ed.props.onKeyDown({
      key: k, shiftKey: false, currentTarget: ed, target: ed,
      nativeEvent: { isComposing: false },
      preventDefault() {}, stopPropagation() {}, ...extra,
    });
    await f.flush();
    await f.advance(20);
  }
  async function type(text: string) {
    const ed = f.editor();
    assert.ok(ed, "Editor should be open");
    ed.value = text;
    ed.props.onChange({ target: ed, currentTarget: ed });
    await f.flush();
  }
  const parentOf = (id: string) => node(id)?.parent_id;
  const kids = (parent: string) => f.nodes.filter((n: Any) => n.parent_id === parent).map((n: Any) => n.id);
  return { f, node, key, type, moves, parentOf, kids };
}

const editingId = (f: Any) => f.editor()?.closest("[data-node-id]")?.props["data-node-id"];

for (const stored of ["matched", "blocked-later"] as const) {
  test("Enter from B creates a new item, type X, Tab: only the new item becomes a child of B (" + stored + ")", async () => {
    const t = await setup(stored);
    t.f.nodes.splice(t.f.nodes.indexOf(t.node("C")), 1);
    await t.f.refresh();
    await t.f.menu("B", "Edit");
    await t.f.advance(20);
    await t.key("Enter");
    const created = editingId(t.f);
    assert.ok(created && created !== "B", "Enter should open the new item");
    assert.equal(t.parentOf(created), "P");
    await t.type("X");
    await t.key("Tab");
    assert.equal(t.parentOf(created), "B");
    assert.equal(t.parentOf("A"), "P");
    assert.equal(t.parentOf("B"), "P");
    assert.deepEqual(t.moves.map((m: Any) => m.id), [created]);
  });

  test("Tab on existing C while editing nests only C under B (" + stored + ")", async () => {
    const t = await setup(stored);
    await t.f.menu("C", "Edit");
    await t.f.advance(20);
    await t.key("Tab");
    assert.equal(t.parentOf("C"), "B");
    assert.equal(t.parentOf("A"), "P");
    assert.equal(t.parentOf("B"), "P");
    assert.deepEqual(t.moves.map((m: Any) => m.id), ["C"]);
  });

  test("Tab while not editing does not move C or its siblings (" + stored + ")", async () => {
    const t = await setup(stored);
    await t.f.windowKey("Tab");
    await t.f.flush();
    await t.f.advance(20);
    assert.equal(t.parentOf("A"), "P");
    assert.equal(t.parentOf("B"), "P");
    assert.equal(t.parentOf("C"), "P");
    assert.equal(t.moves.length, 0);
  });

  test("Shift+Tab on a child of B moves only that child out, after B (" + stored + ")", async () => {
    const t = await setup(stored);
    t.node("C").parent_id = "B";
    await t.f.refresh();
    await t.f.flush();
    await t.f.menu("C", "Edit");
    await t.f.advance(20);
    await t.key("Tab", { shiftKey: true });
    assert.equal(t.parentOf("C"), "P");
    assert.equal(t.parentOf("A"), "P");
    assert.equal(t.parentOf("B"), "P");
    assert.deepEqual(t.moves.map((m: Any) => m.id), ["C"]);
    const order = t.kids("P");
    assert.ok(order.indexOf("C") === order.indexOf("B") + 1, "C should sit just after B: " + order.join(","));
  });
}
