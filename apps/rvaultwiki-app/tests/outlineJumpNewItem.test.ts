/** Component checks for revealing locally added outline items.
 * Run: node --test tests/outlineJumpNewItem.test.ts */
import { descendants, fixture, matches } from "./outlineViewFixture.ts";
import test from "node:test";
import assert from "node:assert/strict";

type Any = any;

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
