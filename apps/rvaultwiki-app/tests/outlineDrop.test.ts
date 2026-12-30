/** Regression checks for drag-drop placement and outdent. Run: node --test tests/outlineDrop.test.ts */
import test from "node:test";
import assert from "node:assert/strict";
import { dropToMove, outdentMove, type DropTreeIndex } from "../src/lib/outlineDrop.ts";

// root
//  today
//    wrote
//  todo
//    read
//    order
//    parent
//      step1
//      step2
//    send
//  issues
//  commands
//    backup
const parent = new Map<string, string | null>([
  ["root", null],
  ["today", "root"],
  ["wrote", "today"],
  ["todo", "root"],
  ["read", "todo"],
  ["order", "todo"],
  ["parent", "todo"],
  ["step1", "parent"],
  ["step2", "parent"],
  ["send", "todo"],
  ["issues", "root"],
  ["commands", "root"],
  ["backup", "commands"],
]);
const children = new Map<string, string[]>([
  ["root", ["today", "todo", "issues", "commands"]],
  ["today", ["wrote"]],
  ["todo", ["read", "order", "parent", "send"]],
  ["parent", ["step1", "step2"]],
  ["commands", ["backup"]],
]);
const index: DropTreeIndex = { parentOf: parent, childrenOf: children, rootId: "root" };
const visible = (id: string) => children.get(id) ?? [];
const collapsed = (id: string) => (id === "parent" ? [] : children.get(id) ?? []);

test("drop after an expanded heading lands directly under the line, as its first child", () => {
  assert.deepEqual(dropToMove(index, "backup", { targetId: "todo", zone: "after" }, visible), {
    newParentId: "todo",
    beforeId: "read",
    afterId: null,
  });
});

test("drop after an expanded parent lands before its first child, not after the branch", () => {
  assert.deepEqual(dropToMove(index, "send", { targetId: "parent", zone: "after" }, visible), {
    newParentId: "parent",
    beforeId: "step1",
    afterId: null,
  });
});

test("drop after a collapsed row or a leaf lands as the next sibling", () => {
  assert.deepEqual(dropToMove(index, "send", { targetId: "parent", zone: "after" }, collapsed), {
    newParentId: "todo",
    beforeId: null,
    afterId: "parent",
  });
  assert.deepEqual(dropToMove(index, "send", { targetId: "order", zone: "after" }, visible), {
    newParentId: "todo",
    beforeId: null,
    afterId: "order",
  });
});

test("drop before a row lands just before it, and drop on the middle nests under it", () => {
  assert.deepEqual(dropToMove(index, "send", { targetId: "order", zone: "before" }, visible), {
    newParentId: "todo",
    beforeId: "order",
    afterId: null,
  });
  assert.deepEqual(dropToMove(index, "send", { targetId: "order", zone: "child" }, visible), {
    newParentId: "order",
    beforeId: null,
    afterId: null,
  });
});

test("cannot drop a row into its own subtree", () => {
  assert.equal(dropToMove(index, "parent", { targetId: "step1", zone: "before" }, visible), null);
  assert.equal(dropToMove(index, "parent", { targetId: "parent", zone: "after" }, visible), null);
  assert.equal(dropToMove(index, "todo", { targetId: "todo", zone: "after" }, visible), null);
});

test("outdent makes the item the next sibling right after its old parent", () => {
  assert.deepEqual(outdentMove(index, "step1"), {
    newParentId: "todo",
    beforeId: null,
    afterId: "parent",
  });
  assert.deepEqual(outdentMove(index, "wrote"), {
    newParentId: "root",
    beforeId: null,
    afterId: "today",
  });
  // A child of a top-level heading outdents to just after that heading, not the end of the outline.
  assert.deepEqual(outdentMove(index, "read"), {
    newParentId: "root",
    beforeId: null,
    afterId: "todo",
  });
  assert.equal(outdentMove(index, "todo"), null);
});
