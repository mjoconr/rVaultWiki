import { descendants, fixture, matches } from "./outlineViewFixture.ts";
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

type Any = any;

for (const phone of [false, true]) {
  for (const closed of [false, true]) {
    test(`section heading adds and focuses a child on ${phone ? "phone" : "desktop"}${closed ? " when collapsed" : ""}`, async () => {
      const f = await fixture(closed ? { collapsed: { a: true } } : {});
      f.nodes.find((n: Any) => n.id === "a").status = "info";
      f.setPhone(phone);
      await f.refresh();
      assert.ok(matches(f.row("a"), ".outline-section"));
      assert.equal(!f.row("b"), closed);
      const buttons = descendants(f.row("a")).filter((el) => el.props.title === "Add child");
      assert.equal(buttons.length, 1);
      const add = buttons[0];
      assert.equal(add.children.join(""), "＋");
      const own = descendants(f.row("a"));
      assert.equal(own.filter((el) => el.props["aria-label"] === "Indent" && el.closest("[data-node-id]") === f.row("a")).length, 0);

      let stopped = false;
      add.props.onPointerDown?.({ pointerType: phone ? "touch" : "mouse", stopPropagation() { stopped = true; } });
      if (phone) assert.ok(stopped, "touching the button must not start a long press");

      await f.click(add);
      await f.advance(50);
      const added = f.nodes.find((n: Any) => n.id === "new1");
      assert.equal(added.parent_id, "a");
      const editor = f.editor();
      assert.equal(editor.closest("[data-node-id]").props["data-node-id"], "new1");
      assert.equal(editor.props.value, "");
      assert.ok(f.document.activeElement === editor);
    });
  }

  test(`normal rows keep their add-child control on ${phone ? "phone" : "desktop"}`, async () => {
    const f = await fixture();
    f.setPhone(phone);
    await f.refresh();
    const buttons = descendants(f.row("c")).filter((el) => el.props.title === "Add child");
    assert.equal(buttons.length, phone ? 0 : 1);
  });
}

test("phone section add button is always visible", () => {
  const css = readFileSync(new URL("../src/styles.css", import.meta.url), "utf8");
  const rule = css.match(/\.outline-row > \.outline-section-phone-add \{([^}]*)\}/);
  assert.ok(rule);
  assert.match(rule[1], /display:\s*inline-flex/);
  assert.doesNotMatch(rule[1], /opacity:\s*0|position:\s*absolute/);
});
