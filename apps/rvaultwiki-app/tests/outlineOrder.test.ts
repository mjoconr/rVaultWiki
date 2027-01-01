/** Run: node --test tests/outlineOrder.test.ts */
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { blockedFirst, displayedDropToMove, displayedVerticalMove } from "../src/lib/outlineOrder.ts";
import type { MoveRequest, DropZone } from "../src/lib/outlineDrop.ts";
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
  assert.match(view, /return blockedFirst\(tn\.children\.filter\(\(c\) => !isHidden\(c\)\)\)\.map\(\(c\) => c\.node\.id\);/);
  assert.match(view, /displayedDropToMove\(\{ \.\.\.idx, byId: flat\.byId \}, d\.id, d\.hint, visibleDropChildren, isHidden\)/);
  assert.match(view, /displayedVerticalMove\(flat\.siblingsOf\.get\(node\.id\) \?\? \[\], parentId, node\.id, dir, isHidden\)/);
  // Hidden done root items remain hidden because renderBranch filters every root child.
  assert.match(view, /const renderBranch = \(tn: OutlineTreeNode, depth: number\) => \{\s*const \{ node, children \} = tn;\s*if \(isHidden\(tn\)\) return null;/);
});

function mixedTree() {
  // Saved: A, B1, B2-like interleaved blocks. Displayed: B1, B2, A, C, D.
  const nested = item("parent", "open", [
    item("na", "open"),
    item("nb1", "blocked"),
    item("nc", "open"),
    item("nb2", "blocked"),
  ]);
  const root = item("root", "open", [
    item("A", "open"),
    item("B1", "blocked"),
    item("C", "open"),
    item("B2", "blocked"),
    item("D", "open"),
    nested,
    item("parent2", "blocked"),
  ]);
  const other = item("other", "open", [item("X", "open"), item("Y", "blocked")]);
  root.children.push(other);
  const parentOf = new Map<string, string | null>([["root", null]]);
  const childrenOf = new Map<string, string[]>();
  const byId = new Map<string, OutlineTreeNode>();
  const walk = (n: OutlineTreeNode) => {
    byId.set(n.node.id, n);
    childrenOf.set(n.node.id, n.children.map((c) => c.node.id));
    for (const c of n.children) {
      parentOf.set(c.node.id, n.node.id);
      walk(c);
    }
  };
  walk(root);
  const index = { parentOf, childrenOf, byId, rootId: "root" };
  const expanded = new Set<string>();
  const noHidden = (n: OutlineTreeNode) => n.node.status === "done";
  let hideDone = false;
  const hidden = (n: OutlineTreeNode) => hideDone && noHidden(n);
  const visible = (id: string) =>
    expanded.has(id)
      ? (byId.get(id)?.children ?? []).filter((c) => !hidden(c)).map((c) => c.node.id)
      : [];
  const saved = (parent = "root") => ids(byId.get(parent)!.children);
  const shown = (parent = "root") =>
    ids(blockedFirst(byId.get(parent)!.children.filter((c) => !hidden(c))));
  const apply = (id: string, req: MoveRequest | null) => {
    assert.ok(req);
    const before = new Map([...byId].map(([key, n]) => [key, structuredClone(n.node)]));
    const source = byId.get(parentOf.get(id)!)!;
    const moved = byId.get(id)!;
    source.children = source.children.filter((c) => c.node.id !== id);
    const dest = byId.get(req.newParentId)!;
    let at = dest.children.length;
    if (req.beforeId) {
      at = dest.children.findIndex((c) => c.node.id === req.beforeId);
    } else if (req.afterId) {
      const prev = dest.children.findIndex((c) => c.node.id === req.afterId);
      assert.ok(prev >= 0);
      at = prev + 1;
    }
    assert.ok(at >= 0);
    dest.children.splice(at, 0, moved);
    parentOf.set(id, req.newParentId);
    for (const [key, n] of byId) {
      childrenOf.set(key, ids(n.children));
      if (key !== id) assert.deepEqual(n.node, before.get(key));
    }
    moved.node.parent_id = req.newParentId;
  };
  const drop = (id: string, targetId: string, zone: DropZone) => {
    const req = displayedDropToMove(index, id, { targetId, zone }, visible, hidden);
    if (req) apply(id, req);
    return req;
  };
  return { index, root, byId, expanded, saved, shown, apply, drop, hidden, setHideDone: () => { hideDone = true; } };
}

test("drops between blocked items and between non-blocked items follow displayed order", () => {
  let f = mixedTree();
  assert.deepEqual(f.shown(), ["B1", "B2", "parent2", "A", "C", "D", "parent", "other"]);
  f.drop("parent2", "B1", "before");
  assert.deepEqual(f.shown().slice(0, 3), ["parent2", "B1", "B2"]);

  f = mixedTree();
  f.drop("D", "C", "before");
  assert.deepEqual(f.saved(), ["A", "B1", "D", "C", "B2", "parent", "parent2", "other"]);
  assert.deepEqual(f.shown(), ["B1", "B2", "parent2", "A", "D", "C", "parent", "other"]);

  f = mixedTree();
  f.drop("A", "C", "after");
  assert.deepEqual(f.shown(), ["B1", "B2", "parent2", "C", "A", "D", "parent", "other"]);
});

test("both sides of the boundary between blocked and non-blocked items display the same gap", () => {
  for (const [target, zone] of [["parent2", "after"], ["A", "before"]] as const) {
    const f = mixedTree();
    f.drop("D", target, zone);
    assert.deepEqual(f.shown(), ["B1", "B2", "parent2", "D", "A", "C", "parent", "other"]);

    const g = mixedTree();
    g.drop("B1", target, zone);
    assert.deepEqual(g.shown(), ["B2", "parent2", "B1", "A", "C", "D", "parent", "other"]);
  }
});

test("dropping into the other group lands at the nearest edge of the item's own group", () => {
  const f = mixedTree();
  assert.deepEqual(f.drop("D", "B1", "before"), { newParentId: "root", beforeId: "A", afterId: null });
  assert.deepEqual(f.shown(), ["B1", "B2", "parent2", "D", "A", "C", "parent", "other"]);
  assert.equal(f.byId.get("D")!.node.status, "open");

  const g = mixedTree();
  assert.deepEqual(g.drop("B1", "D", "after"), { newParentId: "root", beforeId: null, afterId: "parent2" });
  assert.deepEqual(g.shown(), ["B2", "parent2", "B1", "A", "C", "D", "parent", "other"]);
  assert.equal(g.byId.get("B1")!.node.status, "blocked");
});

test("moving to another parent uses that parent's displayed order", () => {
  for (const target of ["parent", "root"]) {
    const f = mixedTree();
    const firstBlocked = target === "parent" ? "nb1" : "B1";
    const lastOpen = target === "parent" ? "nc" : "D";
    f.drop("X", firstBlocked, "after");
    assert.equal(f.shown(target).find((id) => f.byId.get(id)!.node.status !== "blocked"), "X");

    const g = mixedTree();
    g.drop("Y", lastOpen, "after");
    const blocked = g.shown(target).filter((id) => g.byId.get(id)!.node.status === "blocked");
    assert.equal(blocked.at(-1), "Y");
  }
});

test("dropping under an expanded parent uses its first displayed child", () => {
  const f = mixedTree();
  f.expanded.add("parent");
  assert.deepEqual(f.drop("Y", "parent", "after"), { newParentId: "parent", beforeId: "nb1", afterId: null });
  assert.deepEqual(f.shown("parent"), ["Y", "nb1", "nb2", "na", "nc"]);

  const g = mixedTree();
  g.expanded.add("parent");
  assert.deepEqual(g.drop("X", "parent", "after"), { newParentId: "parent", beforeId: "na", afterId: null });
  assert.deepEqual(g.shown("parent"), ["nb1", "nb2", "X", "na", "nc"]);
});

test("nesting and dropping below the tree append within the moved item's group", () => {
  const f = mixedTree();
  assert.deepEqual(f.drop("Y", "parent", "child"), { newParentId: "parent", beforeId: null, afterId: null });
  assert.deepEqual(f.saved("parent"), ["na", "nb1", "nc", "nb2", "Y"]);
  assert.deepEqual(f.shown("parent"), ["nb1", "nb2", "Y", "na", "nc"]);

  assert.deepEqual(f.drop("B1", "root", "child"), { newParentId: "root", beforeId: null, afterId: null });
  assert.deepEqual(f.shown(), ["B2", "parent2", "B1", "A", "C", "D", "parent", "other"]);
});

test("drops into a parent with only one group and invalid drops keep their existing behavior", () => {
  const f = mixedTree();
  assert.deepEqual(f.drop("B1", "Y", "before"), { newParentId: "other", beforeId: "Y", afterId: null });
  assert.deepEqual(f.drop("A", "Y", "after"), { newParentId: "other", beforeId: "X", afterId: null });

  const g = mixedTree();
  g.byId.get("other")!.children.shift();
  g.index.childrenOf.set("other", ["Y"]);
  g.index.parentOf.delete("X");
  assert.deepEqual(g.drop("A", "Y", "after"), { newParentId: "other", beforeId: null, afterId: "Y" });
  assert.deepEqual(g.shown("other"), ["Y", "A"]);

  assert.equal(g.drop("parent", "parent", "before"), null);
  assert.equal(g.drop("parent", "nb1", "before"), null);
});

test("every possible sibling drop in a mixed list matches the displayed gap allowed by its group", () => {
  for (const moved of ["A", "B1", "C", "B2", "D", "X", "Y"]) {
    for (const target of ["A", "B1", "C", "B2", "D"]) {
      for (const zone of ["before", "after"] as const) {
        if (moved === target) continue;
        const f = mixedTree();
        const remaining = f.shown().filter((id) => id !== moved);
        const gap = remaining.indexOf(target) + (zone === "after" ? 1 : 0);
        f.drop(moved, target, zone);
        const item = f.byId.get(moved)!;
        const expected = [...remaining];
        expected.splice(gap, 0, moved);
        const expectedShown = ids(blockedFirst(expected.map((id) => f.byId.get(id)!)));
        assert.deepEqual(f.shown(), expectedShown, moved + " " + zone + " " + target + " " + item.node.status);
      }
    }
  }
});

test("Move up and Move down swap with the adjacent displayed item in the same group", () => {
  const f = mixedTree();
  const move = (id: string, dir: -1 | 1) => {
    const parent = f.index.parentOf.get(id)!;
    const req = displayedVerticalMove(f.byId.get(parent)!.children, parent, id, dir, f.hidden);
    if (req) f.apply(id, req);
    return req;
  };
  move("B2", -1);
  assert.deepEqual(f.shown(), ["B2", "B1", "parent2", "A", "C", "D", "parent", "other"]);
  move("A", 1);
  assert.deepEqual(f.shown(), ["B2", "B1", "parent2", "C", "A", "D", "parent", "other"]);
  move("A", -1);
  assert.deepEqual(f.shown(), ["B2", "B1", "parent2", "A", "C", "D", "parent", "other"]);

  const before = f.saved();
  assert.equal(move("A", -1), null);
  assert.equal(move("parent2", 1), null);
  assert.equal(move("B2", -1), null);
  assert.equal(move("other", 1), null);
  assert.deepEqual(f.saved(), before);

  move("nb2", -1);
  assert.deepEqual(f.shown("parent"), ["nb2", "nb1", "na", "nc"]);
});

test("moves skip hidden done items and root items remain hidden", () => {
  const f = mixedTree();
  f.byId.get("C")!.node.status = "done";
  f.setHideDone();
  const req = displayedVerticalMove(f.root.children, "root", "A", 1, f.hidden);
  assert.deepEqual(req, { newParentId: "root", beforeId: null, afterId: "D" });
  f.apply("A", req);
  assert.deepEqual(f.shown(), ["B1", "B2", "parent2", "D", "A", "parent", "other"]);

  f.drop("X", "B1", "before");
  assert.deepEqual(f.shown(), ["B1", "B2", "parent2", "X", "D", "A", "parent", "other"]);
});

test("moves in a list without blocked items keep the saved-order behavior", () => {
  const siblings = [item("a", "open"), item("b", "done"), item("c", "info")];
  assert.deepEqual(displayedVerticalMove(siblings, "root", "b", -1), {
    newParentId: "root", beforeId: "a", afterId: null,
  });
  assert.deepEqual(displayedVerticalMove(siblings, "root", "b", 1), {
    newParentId: "root", beforeId: null, afterId: "c",
  });
  assert.equal(displayedVerticalMove(siblings, "root", "a", -1), null);
});
