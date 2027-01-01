/** Checks for outline move undo. Run: node --test tests/outlineUndo.test.ts */
import test from "node:test";
import assert from "node:assert/strict";
import { isTypingTarget, isUndoShortcut, planUndoMove, spotOf, type OutlineMoveRecord, type UndoTreeIndex } from "../src/lib/outlineUndo.ts";

function makeIndex(children: Record<string, string[]>): UndoTreeIndex {
  const parentOf = new Map<string, string | null>([["root", null]]);
  const childrenOf = new Map<string, string[]>();
  for (const [p, kids] of Object.entries(children)) {
    childrenOf.set(p, kids);
    for (const k of kids) parentOf.set(k, p);
  }
  return { parentOf, childrenOf };
}

// root: a, b(b1, b2), c
const before = makeIndex({ root: ["a", "b", "c"], b: ["b1", "b2"] });

test("spotOf records parent and neighbours", () => {
  assert.deepEqual(spotOf(before, "b"), { parentId: "root", prevId: "a", nextId: "c" });
  assert.deepEqual(spotOf(before, "a"), { parentId: "root", prevId: null, nextId: "b" });
  assert.deepEqual(spotOf(before, "b2"), { parentId: "b", prevId: "b1", nextId: null });
  assert.equal(spotOf(before, "root"), null);
});

test("undo puts a dragged branch back after its old previous sibling", () => {
  // b (with b1, b2) dragged into c
  const after = makeIndex({ root: ["a", "c"], c: ["b"], b: ["b1", "b2"] });
  const rec: OutlineMoveRecord = { nodeId: "b", from: spotOf(before, "b")!, movedParentId: "c", movedOrderKey: "k1" };
  assert.deepEqual(planUndoMove(after, rec, { parent_id: "c", order_key: "k1" }), {
    ok: true,
    req: { newParentId: "root", beforeId: null, afterId: "a" },
  });
});

test("undo of the first item goes back before the old next sibling", () => {
  const after = makeIndex({ root: ["b", "c"], b: ["b1", "b2", "a"] });
  const rec: OutlineMoveRecord = { nodeId: "a", from: spotOf(before, "a")!, movedParentId: "b", movedOrderKey: "k" };
  assert.deepEqual(planUndoMove(after, rec, { parent_id: "b", order_key: "k" }), {
    ok: true,
    req: { newParentId: "root", beforeId: "b", afterId: null },
  });
});

test("undo falls back to the next sibling when the previous one is gone", () => {
  const after = makeIndex({ root: ["c"], c: ["b"], b: ["b1", "b2"] });
  const rec: OutlineMoveRecord = { nodeId: "b", from: spotOf(before, "b")!, movedParentId: "c", movedOrderKey: "k" };
  assert.deepEqual(planUndoMove(after, rec, { parent_id: "c", order_key: "k" }), {
    ok: true,
    req: { newParentId: "root", beforeId: "c", afterId: null },
  });
});

test("undo of an outdent puts the item back under its old parent", () => {
  // b2 outdented to after b
  const after = makeIndex({ root: ["a", "b", "b2", "c"], b: ["b1"] });
  const rec: OutlineMoveRecord = { nodeId: "b2", from: spotOf(before, "b2")!, movedParentId: "root", movedOrderKey: "k" };
  assert.deepEqual(planUndoMove(after, rec, { parent_id: "root", order_key: "k" }), {
    ok: true,
    req: { newParentId: "b", beforeId: null, afterId: "b1" },
  });
});

test("undo refuses when someone moved the item again", () => {
  const after = makeIndex({ root: ["a", "c"], c: ["b"], b: ["b1", "b2"] });
  const rec: OutlineMoveRecord = { nodeId: "b", from: spotOf(before, "b")!, movedParentId: "c", movedOrderKey: "k1" };
  const reordered = planUndoMove(after, rec, { parent_id: "c", order_key: "k2" });
  assert.equal(reordered.ok, false);
  const elsewhere = makeIndex({ root: ["a", "c", "b"], b: ["b1", "b2"] });
  assert.equal(planUndoMove(elsewhere, rec, { parent_id: "root", order_key: "k1" }).ok, false);
});

test("undo refuses when the item or old parent is gone, or the old parent is now inside it", () => {
  const rec: OutlineMoveRecord = { nodeId: "b2", from: spotOf(before, "b2")!, movedParentId: "root", movedOrderKey: "k" };
  const noParent = makeIndex({ root: ["a", "b2", "c"] });
  assert.equal(planUndoMove(noParent, rec, { parent_id: "root", order_key: "k" }).ok, false);
  const after = makeIndex({ root: ["a", "b", "b2", "c"], b: ["b1"] });
  assert.equal(planUndoMove(after, rec, undefined).ok, false);
  assert.equal(planUndoMove(after, rec, { parent_id: "root", order_key: "k", deleted: true }).ok, false);
  const nested = makeIndex({ root: ["a", "b2", "c"], b2: ["b"], b: ["b1"] });
  assert.equal(planUndoMove(nested, rec, { parent_id: "root", order_key: "k" }).ok, false);
});

test("Cmd/Ctrl+Z is left to text fields", () => {
  assert.equal(isTypingTarget({ tagName: "TEXTAREA" }), true);
  assert.equal(isTypingTarget({ tagName: "INPUT", type: "text" }), true);
  assert.equal(isTypingTarget({ tagName: "INPUT", type: "checkbox" }), false);
  assert.equal(isTypingTarget({ tagName: "DIV", isContentEditable: true }), true);
  assert.equal(isTypingTarget({ tagName: "BUTTON" }), false);
  assert.equal(isTypingTarget(null), false);
});

test("undo shortcut is Cmd+Z on Mac and Ctrl+Z elsewhere, not redo", () => {
  const k = (o: Partial<{ key: string; metaKey: boolean; ctrlKey: boolean; shiftKey: boolean; altKey: boolean }>) => ({
    key: "z", metaKey: false, ctrlKey: false, shiftKey: false, altKey: false, ...o,
  });
  assert.equal(isUndoShortcut(k({ metaKey: true }), true), true);
  assert.equal(isUndoShortcut(k({ ctrlKey: true }), true), false);
  assert.equal(isUndoShortcut(k({ ctrlKey: true }), false), true);
  assert.equal(isUndoShortcut(k({ metaKey: true, shiftKey: true }), true), false);
  assert.equal(isUndoShortcut(k({ key: "Z", metaKey: true }), true), true);
  assert.equal(isUndoShortcut(k({ key: "y", ctrlKey: true }), false), false);
});
