/** Component checks that moving outline items preserves text being edited.
 * Run: node --test tests/outlineMoveKeepText.test.ts */
import { descendants, fixture, matches } from "./outlineViewFixture.ts";
import test from "node:test";
import assert from "node:assert/strict";

type Any = any;

type Action = "tab" | "phone" | "menu" | "desktop" | "blur-menu";

async function movingFixture(phone = false) {
  const f: Any = await fixture();
  f.setPhone(phone);
  let revision = 1;
  const history: Any[] = [];
  const calls: string[] = [];
  const timelineCalls: Any[] = [];
  let failEdit = false;
  let holdEdit: Promise<void> | null = null;

  const record = (n: Any, op: string, extra: Any = {}) => {
    const id = "r" + ++revision;
    history.push({ id, node_id: n.id, op, base_rev: n.head_rev, ...extra });
    n.head_rev = id;
    return id;
  };
  const conflict = (n: Any, extra: Any = {}) => ({
    outcome: "conflict", current: { ...n }, conflict_rev: { id: "conflict", op: "conflict", ...extra },
  });
  f.backend.editOutlineNode = async (p: Any) => {
    calls.push("edit");
    if (holdEdit) await holdEdit;
    if (failEdit) throw new Error("Storage failed");
    const n = f.nodes.find((x: Any) => x.id === p.id);
    if (p.expectRev && p.expectRev !== n.head_rev) return conflict(n, { new_text: p.text });
    if (n.text === p.text) return { outcome: "no_op", node: { ...n } };
    n.text = p.text;
    record(n, "edit", { new_text: p.text });
    return { outcome: "saved", node: { ...n }, rev: {}, warnings: [] };
  };
  f.backend.moveOutlineNode = async (p: Any) => {
    calls.push("move");
    const n = f.nodes.find((x: Any) => x.id === p.id);
    if (p.expectRev && p.expectRev !== n.head_rev) return conflict(n);
    f.nodes.splice(f.nodes.indexOf(n), 1);
    n.parent_id = p.newParentId;
    if (p.beforeId) f.nodes.splice(f.nodes.findIndex((x: Any) => x.id === p.beforeId), 0, n);
    else if (p.afterId) f.nodes.splice(f.nodes.findIndex((x: Any) => x.id === p.afterId) + 1, 0, n);
    else f.nodes.push(n);
    record(n, "move");
    return { outcome: "saved", node: { ...n }, rev: {}, warnings: [] };
  };
  f.backend.deleteOutlineNode = async (id: string) => {
    calls.push("delete");
    const i = f.nodes.findIndex((x: Any) => x.id === id);
    if (i >= 0) f.nodes.splice(i, 1);
    return { outcome: "saved" };
  };
  f.backend.getOutlineTimeline = async (p: Any) => {
    timelineCalls.push(p);
    return { entries: history.filter((r) => r.node_id === p.nodeId).reverse().map((rev) => ({ rev })), has_more: false, authors: [] };
  };
  await f.flush();

  const node = (id: string) => f.nodes.find((x: Any) => x.id === id);
  return {
    f, calls, node, timelineCalls,
    async type(text: string) {
      const ed = f.editor();
      assert.ok(ed, "Editor should be open");
      ed.value = text;
      ed.props.onChange({ target: ed, currentTarget: ed });
      await f.flush();
    },
    async edit(id: string) {
      await f.menu(id, "Edit");
      await f.advance(20);
    },
    async save() {
      const ed = f.editor();
      assert.ok(ed, "Editor should remain open");
      await ed.props.onBlur();
      await f.flush();
    },
    remote(id: string, op: "edit" | "move", text?: string) {
      const n = node(id);
      if (op === "edit") n.text = text;
      else n.parent_id = "a";
      record(n, op);
    },
    fail(value: boolean) { failEdit = value; },
    hold() {
      let release!: () => void;
      holdEdit = new Promise<void>((r) => { release = r; });
      return () => { holdEdit = null; release(); };
    },
  };
}

async function runAction(t: Any, id: string, label: string, action: Action) {
  const f = t.f;
  if (action === "tab") {
    const ed = f.editor();
    const key = label === "Outdent";
    ed.props.onKeyDown({
      key: "Tab", shiftKey: key, currentTarget: ed,
      preventDefault() {}, stopPropagation() {},
    });
  } else if (action === "phone") {
    const bar = f.find((el: Any) => matches(el, ".outline-edit-bar"));
    const button = descendants(bar).find((el: Any) => el.props["aria-label"] === label);
    await button.props.onClick();
  } else if (action === "desktop") {
    const button = descendants(f.row(id)).find((el: Any) => el.props["aria-label"] === label);
    await button.props.onClick();
  } else if (action === "blur-menu") {
    // Desktop buttons and menus can blur the editor before their click runs.
    const release = t.hold();
    const saving = f.editor().props.onBlur();
    await f.row(id).props.onContextMenu({ preventDefault() {}, stopPropagation() {}, clientX: 0, clientY: 0 });
    await f.flush();
    const menu = f.find((el: Any) => el.component === "ContextMenu" && el.props.items.some((i: Any) => i.label === label));
    const moving = menu.props.items.find((i: Any) => i.label === label).onClick();
    await f.flush();
    const during = [...t.calls];
    release();
    await Promise.all([saving, moving]);
    await f.flush();
    assert.deepEqual(during, ["edit"]);
    return;
  } else {
    await f.menu(id, label);
  }
  await f.flush();
  await f.advance(20);
}

const cases: { label: string; id: string; parent: string }[] = [
  { label: "Indent", id: "item1", parent: "item0" },
  { label: "Outdent", id: "c", parent: "a" },
  { label: "Move up", id: "item1", parent: "root" },
  { label: "Move down", id: "item1", parent: "root" },
];

for (const c of cases) {
  const actions: Action[] = c.label === "Indent" || c.label === "Outdent"
    ? ["tab", "phone", "menu", "desktop", "blur-menu"]
    : ["menu", "blur-menu"];
  for (const action of actions) {
    test(action + " " + c.label + " saves typed text before moving and keeps later edits", async () => {
      const t = await movingFixture(action === "phone");
      await t.edit(c.id);
      await t.type("Typed before moving");
      await runAction(t, c.id, c.label, action);

      assert.equal(t.node(c.id).text, "Typed before moving");
      assert.equal(t.node(c.id).parent_id, c.parent);
      assert.deepEqual(t.calls, ["edit", "move"]);
      if (c.label === "Move up") assert.ok(t.f.nodes.indexOf(t.node("item1")) < t.f.nodes.indexOf(t.node("item0")));
      if (c.label === "Move down") assert.ok(t.f.nodes.indexOf(t.node("item1")) > t.f.nodes.indexOf(t.node("item2")));

      if (t.f.editor()) {
        assert.equal(t.f.editor().props.value, "Typed before moving");
        await t.type("Typed after moving");
        await t.save();
        assert.equal(t.node(c.id).text, "Typed after moving");
        assert.equal(t.f.editor(), undefined);
      }
    });
  }
}

test("a new item keeps the text typed before the phone indent button is pressed", async () => {
  const t = await movingFixture(true);
  await t.f.menu("item0", "Add sibling");
  await t.f.advance(20);
  await t.type("My new item");
  await runAction(t, "new1", "Indent", "phone");
  assert.equal(t.node("new1").parent_id, "item0");
  assert.equal(t.node("new1").text, "My new item");
  assert.deepEqual(t.calls, ["edit", "move"]);
  await t.save();
  assert.equal(t.node("new1").text, "My new item");
});

test("a new item moved before typing saves the text typed afterwards", async () => {
  const t = await movingFixture(true);
  await t.f.menu("item0", "Add sibling");
  await t.f.advance(20);
  await runAction(t, "new1", "Indent", "phone");
  await runAction(t, "new1", "Outdent", "phone");
  assert.ok(t.f.editor());
  assert.equal(t.node("new1").text, "New item");

  await t.type("Written after two moves");
  await t.save();
  assert.equal(t.node("new1").text, "Written after two moves");
  assert.equal(t.f.editor(), undefined);
  assert.equal(t.timelineCalls.length, 0);
});

test("text changed while a move is saving is not lost", async () => {
  const t = await movingFixture(true);
  await t.edit("item1");
  await t.type("First draft");
  const release = t.hold();
  const bar = t.f.find((el: Any) => matches(el, ".outline-edit-bar"));
  const button = descendants(bar).find((el: Any) => el.props["aria-label"] === "Indent");
  const moving = button.props.onClick();
  await t.f.flush();
  await t.type("First draft and more");
  release();
  await moving;
  await t.f.flush();
  assert.equal(t.node("item1").parent_id, "item0");
  assert.equal(t.f.editor().props.value, "First draft and more");
  await t.save();
  assert.equal(t.node("item1").text, "First draft and more");
});

test("dragging an item waits for the save started by leaving its editor", async () => {
  const t = await movingFixture();
  await t.edit("item1");
  await t.type("Dragged text");
  const release = t.hold();
  const saving = t.f.editor().props.onBlur();
  await t.f.flush();
  await t.f.drag("item1", "item5");
  assert.deepEqual(t.calls, ["edit"]);
  release();
  await saving;
  await t.f.flush();
  assert.equal(t.node("item1").text, "Dragged text");
  assert.equal(t.node("item1").parent_id, "item5");
  assert.deepEqual(t.calls, ["edit", "move"]);
});

test("undoing a move while editing saves the current draft first", async () => {
  const t = await movingFixture(true);
  await t.edit("item1");
  await t.type("Before indent");
  await runAction(t, "item1", "Indent", "phone");
  await t.type("Before undo");
  const toast = t.f.toasts.filter((x: Any) => x && typeof x === "object").at(-1);
  assert.ok(toast);
  const undo = toast.props.children.flat().find((c: Any) => c && typeof c === "object" && c.type === "button");
  assert.ok(undo);
  await undo.props.onClick();
  await t.f.flush();
  assert.equal(t.node("item1").parent_id, "root");
  assert.equal(t.node("item1").text, "Before undo");
  await t.type("After undo");
  await t.save();
  assert.equal(t.node("item1").text, "After undo");
});

for (const move of [false, true]) {
  test("a conflicting edit keeps the typed text in the editor" + (move ? " and stops the move" : ""), async () => {
    const t = await movingFixture(true);
    await t.edit("item1");
    await t.type("My unsaved text");
    t.remote("item1", "edit", "Changed elsewhere");
    if (move) await runAction(t, "item1", "Indent", "phone");
    else await t.save();

    assert.equal(t.node("item1").text, "Changed elsewhere");
    assert.equal(t.node("item1").parent_id, "root");
    assert.equal(t.calls.includes("move"), false);
    assert.ok(t.f.editor());
    assert.equal(t.f.editor().props.value, "My unsaved text");
    assert.match(t.f.error(), /changed elsewhere/i);

    // Saving again is an explicit choice to replace the other version.
    await t.save();
    assert.equal(t.node("item1").text, "My unsaved text");
  });
}

test("a failed save keeps the typed text and does not move the item", async () => {
  const t = await movingFixture(true);
  await t.edit("item1");
  await t.type("Keep this");
  t.fail(true);
  await runAction(t, "item1", "Indent", "phone");
  assert.equal(t.f.editor().props.value, "Keep this");
  assert.equal(t.node("item1").parent_id, "root");
  t.fail(false);
  await t.save();
  assert.equal(t.node("item1").text, "Keep this");
});

test("an edit is saved after another party only moved the item", async () => {
  const t = await movingFixture();
  await t.edit("item1");
  await t.type("Keep my text");
  t.remote("item1", "move");
  await t.save();
  assert.equal(t.node("item1").text, "Keep my text");
  assert.equal(t.node("item1").parent_id, "a");
  assert.equal(t.f.editor(), undefined);
});
