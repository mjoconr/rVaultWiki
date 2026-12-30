/** Run: node --test tests/navOrder.test.ts */
import test from "node:test";
import assert from "node:assert/strict";
import { moveInOrder, orderIds, outlineOrderKey } from "../src/lib/navOrder.ts";

test("saved order is kept and new outlines are appended by creation time", () => {
  const created: Record<string, number> = { d: 20, c: 10 };
  assert.deepEqual(
    orderIds(["d", "c", "b", "a"], ["b", "a"], (id) => created[id]),
    ["b", "a", "c", "d"],
  );
  assert.deepEqual(orderIds(["x", "y"], null), ["x", "y"]);
});

test("moving places an item before or after the drop target", () => {
  assert.deepEqual(moveInOrder(["a", "b", "c"], "c", "a", false), ["c", "a", "b"]);
  assert.deepEqual(moveInOrder(["a", "b", "c"], "a", "c", true), ["b", "c", "a"]);
  assert.deepEqual(moveInOrder(["a", "b", "c"], "a", "a", true), ["a", "b", "c"]);
  assert.deepEqual(moveInOrder(["a", "b", "c"], "a", "other-vault", true), ["a", "b", "c"]);
});

test("each vault has its own order and unavailable outlines do not render", () => {
  assert.notEqual(outlineOrderKey("v1"), outlineOrderKey("v2"));
  assert.deepEqual(orderIds(["a", "c"], ["c", "deleted", "a", "c"]), ["c", "a"]);
});
