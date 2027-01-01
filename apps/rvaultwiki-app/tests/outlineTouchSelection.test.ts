/** Run: node --test tests/outlineTouchSelection.test.ts */
import test from "node:test";
import assert from "node:assert/strict";
import { guardOutlineTouchSelection } from "../src/lib/outlineTouchSelection.ts";

function harness(touchLayout = false) {
  class NodeTarget {
    parentElement: NodeTarget | null;
    names: string[];
    constructor(names: string[], parentElement: NodeTarget | null = null) {
      this.names = names;
      this.parentElement = parentElement;
    }
    closest(selector: string): NodeTarget | null {
      const wanted = selector.split(",").map((s) => s.trim());
      for (let n: NodeTarget | null = this; n; n = n.parentElement) {
        if (n.names.some((name) => wanted.includes(name))) return n;
      }
      return null;
    }
    contains(other: NodeTarget | null): boolean {
      for (let n = other; n; n = n.parentElement) {
        if (n === this) return true;
      }
      return false;
    }
  }
  const root = new NodeTarget([".outline-main"]);
  const tree = new NodeTarget([".outline-tree"], root);
  const text = new NodeTarget([".outline-node-text"], tree);
  const textarea = new NodeTarget(["textarea"], tree);
  const input = new NodeTarget(["input"], tree);
  const editable = new NodeTarget(['[contenteditable="true"]'], tree);
  const details = new NodeTarget([".outline-details-text"], root);
  const menu = new NodeTarget([".ctx-menu"]);

  const events = new EventTarget();
  const selection = {
    anchorNode: null as NodeTarget | null,
    focusNode: null as NodeTarget | null,
    get rangeCount() { return this.anchorNode ? 1 : 0; },
    get isCollapsed() { return !this.anchorNode; },
    removeAllRanges() { this.anchorNode = null; this.focusNode = null; },
  };
  const doc = Object.assign(events, {
    getSelection: () => selection,
    documentElement: { classList: { contains: () => false } },
    defaultView: { matchMedia: () => ({ matches: touchLayout }), getSelection: () => selection },
  });
  let menuOpen = false;
  const guard = guardOutlineTouchSelection(
    doc as unknown as Document,
    root as unknown as HTMLElement,
    () => menuOpen,
  );
  const fire = (type: string, target: NodeTarget, pointerType?: string) => {
    const event = new Event(type, { cancelable: true });
    Object.defineProperty(event, "target", { value: target });
    if (pointerType) Object.defineProperty(event, "pointerType", { value: pointerType });
    events.dispatchEvent(event);
    return event.defaultPrevented;
  };
  const select = (node: NodeTarget) => {
    selection.anchorNode = node;
    selection.focusNode = node;
  };
  return {
    guard, text, textarea, input, editable, details, menu, selection, fire, select,
    openMenu() { menuOpen = true; guard.clearForMenu(); },
  };
}

test("touch prevents selecting outline and menu text, while editing fields remain selectable", () => {
  const h = harness();
  h.fire("pointerdown", h.text, "touch");
  assert.equal(h.fire("selectstart", h.text), true);
  for (const field of [h.textarea, h.input, h.editable]) {
    assert.equal(h.fire("selectstart", field), false);
  }
  assert.equal(h.fire("selectstart", h.details), false);
  h.select(h.text);
  h.openMenu();
  assert.equal(h.selection.rangeCount, 0);
  assert.equal(h.fire("selectstart", h.menu), true);

  // iOS can create the selection after the menu has opened.
  h.select(h.text);
  h.fire("selectionchange", h.text);
  assert.equal(h.selection.rangeCount, 0);
  h.guard.dispose();
});

test("opening the menu preserves a selection in an editing field", () => {
  const h = harness(true);
  h.fire("pointerdown", h.textarea, "touch");
  assert.equal(h.fire("selectstart", h.textarea), false);
  h.select(h.textarea);
  h.openMenu();
  h.fire("selectionchange", h.textarea);
  assert.equal(h.selection.anchorNode, h.textarea);
  h.guard.dispose();
});

test("desktop mouse selection still works, including after a previous touch", () => {
  const h = harness();
  h.fire("pointerdown", h.text, "touch");
  h.fire("pointerdown", h.text, "mouse");
  assert.equal(h.fire("selectstart", h.text), false);
  h.select(h.text);
  h.openMenu();
  h.fire("selectionchange", h.text);
  assert.equal(h.selection.anchorNode, h.text);
  h.guard.dispose();
  h.fire("pointerdown", h.text, "touch");
  assert.equal(h.fire("selectstart", h.text), false);
});
