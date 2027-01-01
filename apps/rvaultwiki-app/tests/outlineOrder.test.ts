/** Run: node --test tests/outlineOrder.test.ts */
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { blockedFirst } from "../src/lib/outlineOrder.ts";
import type { OutlineNode, OutlineStatus, OutlineTreeNode } from "../src/types.ts";

function item(id: string, status: OutlineStatus, children: OutlineTreeNode[] = []): OutlineTreeNode {
  const node: OutlineNode = {
    id,
    outline_id: "root",
    parent_id: "root",
    order_key: "order-" + id,
    text: id,
    status,
    modified_by: "Owner",
    created_at: 0,
    modified_at: 0,
    deleted: false,
    head_rev: "rev",
    links: [],
    device_id: "device",
  };
  return { node, children };
}

const ids = (items: readonly OutlineTreeNode[]) => items.map((i) => i.node.id);

function freeze(items: OutlineTreeNode[]) {
  Object.freeze(items);
  for (const i of items) {
    Object.freeze(i);
    Object.freeze(i.node);
    freeze(i.children);
  }
}

test("blocked items come first and both groups keep their relative order", () => {
  const items = [
    item("a", "open"),
    item("b", "blocked"),
    item("c", "done"),
    item("d", "decided"),
    item("e", "blocked"),
    item("f", "info"),
    item("g", "blocked"),
  ];
  assert.deepEqual(ids(blockedFirst(items)), ["b", "e", "g", "a", "c", "d", "f"]);
});

test("empty lists and lists without a mix of blocked items keep their order", () => {
  assert.deepEqual(blockedFirst([]), []);
  const normal = [item("a", "done"), item("b", "open"), item("c", "info")];
  assert.deepEqual(ids(blockedFirst(normal)), ["a", "b", "c"]);
  const blocked = [item("a", "blocked"), item("b", "blocked")];
  assert.deepEqual(ids(blockedFirst(blocked)), ["a", "b"]);
  const single = item("a", "blocked");
  assert.equal(blockedFirst([single])[0], single);
});

test("only an item's own blocked status affects its position; children stay with their parent", () => {
  const child = item("blocked-child", "blocked");
  const parent = item("parent", "open", [item("open-child", "open"), child]);
  const blockedParent = item("blocked-parent", "blocked", [item("nested", "open")]);
  const ordered = blockedFirst([parent, blockedParent]);
  assert.deepEqual(ids(ordered), ["blocked-parent", "parent"]);
  assert.equal(ordered[1], parent);
  assert.deepEqual(ids(blockedFirst(parent.children)), ["blocked-child", "open-child"]);
});

test("display ordering does not change the stored tree or saved positions", () => {
  const items = [item("a", "open"), item("b", "blocked", [item("c", "open")]), item("d", "done")];
  const before = structuredClone(items);
  freeze(items);
  const ordered = blockedFirst(items);
  assert.notEqual(ordered, items);
  assert.deepEqual(items, before);
});

test("unblocking an item restores its saved display position", () => {
  const a = item("a", "open");
  const b = item("b", "blocked");
  const items = [a, b];
  assert.deepEqual(ids(blockedFirst(items)), ["b", "a"]);
  b.node.status = "open";
  assert.deepEqual(ids(blockedFirst(items)), ["a", "b"]);
});

test("ordering after hiding done items leaves only the visible items", () => {
  const items = [item("a", "open"), item("done", "done"), item("b", "blocked"), item("c", "info")];
  const visible = items.filter((i) => i.node.status !== "done");
  assert.deepEqual(ids(blockedFirst(visible)), ["b", "a", "c"]);
});

test("the outline view uses blocked-first order for both root and nested lists", () => {
  const view = readFileSync(new URL("../src/components/OutlineView.tsx", import.meta.url), "utf8");
  assert.match(view, /const visibleChildren = blockedFirst\(children\.filter\(\(c\) => !isHidden\(c\)\)\);/);
  assert.match(view, /\{!isCollapsed && visibleChildren\.map\(\(child\) => renderBranch\(child, depth \+ 1\)\)\}/);
  assert.match(view, /\{blockedFirst\(activeRoot\.children\)\.map\(\(child\) => renderBranch\(child, 0\)\)\}/);
  // Drag and drop continues to use the saved order.
  assert.match(view, /return tn\.children\.filter\(\(c\) => !isHidden\(c\)\)\.map\(\(c\) => c\.node\.id\);/);
});
