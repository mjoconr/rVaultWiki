/** Regression checks for closing and moving a newly added outline item.
 * Run: node --test tests/outlineNewItemEnter.test.ts */
import { fixture } from "./outlineViewFixture.ts";
import test from "node:test";
import assert from "node:assert/strict";

type Any = any;

async function setup() {
  const f: Any = await fixture();
  let rev = 1;
  const conflicts: string[] = [];
  const node = (id: string) => f.nodes.find((n: Any) => n.id === id);
  const history: Any[] = [];
  const record = (n: Any, op: string) => {
    const base = n.head_rev;
    n.head_rev = "r" + ++rev;
    history.push({ id: n.head_rev, node_id: n.id, op, base_rev: base });
    return { outcome: "saved", node: { ...n }, rev: {}, warnings: [] };
  };
  f.backend.editOutlineNode = async (p: Any) => {
    const n = node(p.id);
    if (p.expectRev && p.expectRev !== n.head_rev) {
      conflicts.push("edit");
      return { outcome: "conflict", current: { ...n } };
    }
    n.text = p.text;
    return record(n, "edit");
  };
  f.backend.moveOutlineNode = async (p: Any) => {
    const n = node(p.id);
    if (p.expectRev && p.expectRev !== n.head_rev) {
      conflicts.push("move");
      return { outcome: "conflict", current: { ...n } };
    }
    f.nodes.splice(f.nodes.indexOf(n), 1);
    n.parent_id = p.newParentId;
    if (p.beforeId) f.nodes.splice(f.nodes.findIndex((x: Any) => x.id === p.beforeId), 0, n);
    else if (p.afterId) f.nodes.splice(f.nodes.findIndex((x: Any) => x.id === p.afterId) + 1, 0, n);
    else f.nodes.push(n);
    return record(n, "move");
  };
  f.backend.deleteOutlineNode = async (id: string) => {
    const i = f.nodes.findIndex((n: Any) => n.id === id);
    if (i >= 0) f.nodes.splice(i, 1);
    return { outcome: "saved" };
  };
  f.backend.getOutlineTimeline = async (p: Any) => ({
    entries: history.filter((h) => h.node_id === p.nodeId).reverse().map((r) => ({ rev: r })),
  });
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
  async function createWithEnter() {
    await f.menu("item1", "Edit");
    await f.advance(20);
    await key("Enter");
    assert.equal(f.editor().closest("[data-node-id]").props["data-node-id"], "new1");
    assert.ok(f.document.activeElement === f.editor());
  }
  const order = () => f.nodes.filter((n: Any) => n.parent_id === "root").map((n: Any) => n.id);
  return { f, node, key, type, createWithEnter, conflicts, order };
}

test("an older refresh does not remove a new item or take focus from its editor", async () => {
  const t = await setup();
  const { f } = t;
  const original = f.backend.getOutlineTree;
  const old = await original();
  let release!: () => void;
  const gate = new Promise<void>((r) => { release = r; });
  let held = 0;
  f.backend.getOutlineTree = async (...args: Any[]) => {
    if (held < 2) {
      held++;
      await gate;
      return structuredClone(old);
    }
    return original(...args);
  };
  await f.refresh();
  await f.menu("a", "Add child");
  await f.advance(20);
  assert.ok(f.document.activeElement === f.editor());

  release();
  await f.flush();
  assert.ok(f.row("new1"), "The new item should remain visible");
  assert.ok(f.document.activeElement === f.editor(), "The new editor should keep focus");

  await t.key("Enter");
  assert.equal(f.editor(), undefined);
  assert.equal(f.row("new1"), undefined);
});

test("Enter closes an empty new item even if its editor lost focus", async () => {
  const t = await setup();
  await t.createWithEnter();
  t.f.document.activeElement = t.f.document.body;
  await t.f.windowKey("Enter");
  assert.equal(t.f.editor(), undefined);
  assert.equal(t.node("new1"), undefined);
});

test("Escape closes a new item even if its editor lost focus", async () => {
  const t = await setup();
  await t.createWithEnter();
  t.f.document.activeElement = null;
  await t.f.windowKey("Escape");
  assert.equal(t.f.editor(), undefined);
  assert.equal(t.node("new1"), undefined);
});

test("Enter in another control does not close the outline editor", async () => {
  const t = await setup();
  await t.createWithEnter();
  await t.f.windowKey("Enter", { target: { tagName: "BUTTON" } });
  assert.ok(t.f.editor());
});

test("typing in a new item and pressing Enter saves it and opens the next item; Escape closes that one", async () => {
  const t = await setup();
  await t.createWithEnter();
  await t.type("Typed text");
  await t.key("Enter");
  assert.equal(t.node("new1").text, "Typed text");
  assert.equal(t.f.editor().closest("[data-node-id]").props["data-node-id"], "new2");
  assert.ok(t.f.document.activeElement === t.f.editor());
  await t.key("Escape");
  assert.equal(t.f.editor(), undefined);
  assert.equal(t.node("new2"), undefined);
});

for (const text of ["", "Typed before moving"]) {
  for (const direction of [-1, 1] as const) {
    test("keyboard moves a newly added " + (text ? "filled" : "empty") + " item " + (direction < 0 ? "up" : "down"), async () => {
      const t = await setup();
      await t.createWithEnter();
      if (text) await t.type(text);
      await t.key(direction < 0 ? "ArrowUp" : "ArrowDown", { altKey: true, shiftKey: true });
      const order = t.order();
      if (direction < 0) assert.equal(order[order.indexOf("new1") + 1], "item1");
      else assert.equal(order[order.indexOf("new1") - 1], "item2");
      assert.deepEqual(t.conflicts, []);
      assert.ok(t.f.editor(), "Moving should leave the editor open");
      assert.ok(t.f.document.activeElement === t.f.editor(), "Moving should keep the editor focused");
      await t.f.menu("new1", direction < 0 ? "Move down" : "Move up");
      assert.deepEqual(t.conflicts, []);
      await t.key("Enter");
      if (!text) assert.equal(t.node("new1"), undefined);
      else {
        assert.equal(t.node("new1").text, text);
        // A later move must use the revision produced by the previous save and moves.
        await t.f.menu("new1", "Move up");
      }
      assert.deepEqual(t.conflicts, []);
    });
  }

  test("dragging a newly added " + (text ? "filled" : "empty") + " item moves it without first closing the editor", async () => {
    const t = await setup();
    await t.createWithEnter();
    if (text) await t.type(text);
    await t.f.drag("new1", "item0");
    assert.deepEqual(t.conflicts, []);
    const moved = t.node("new1");
    assert.ok(moved, "Dragging should keep the new item");
    assert.ok(
      moved.parent_id !== "root" || t.order().indexOf("new1") < t.order().indexOf("item1"),
      "The new item should move",
    );
    if (text) assert.equal(moved.text, text);
  });
}
