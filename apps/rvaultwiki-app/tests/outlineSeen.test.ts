/** Run: node --test tests/outlineSeen.test.ts */
import test from "node:test";
import assert from "node:assert/strict";
import { outlineChangedSinceSeen, seenPointFor } from "../src/lib/outlineSeen.ts";

test("dot shows when someone else changed the outline after it was last opened", () => {
  const s = { id: "o1", latest_other_change_at: 200, latest_local_change_at: 100 };
  assert.equal(outlineChangedSinceSeen(s, undefined, 150), true);
  assert.equal(outlineChangedSinceSeen(s, undefined, 200), false);
  assert.equal(outlineChangedSinceSeen(s, undefined, 250), false);
});

test("dot shows for a never-opened outline only if someone else changed it", () => {
  assert.equal(outlineChangedSinceSeen({ id: "o1", latest_other_change_at: 10 }, undefined, null), true);
  assert.equal(outlineChangedSinceSeen({ id: "o2", latest_other_change_at: null, latest_local_change_at: 10 }, undefined, null), false);
});

test("opening records a point at least as new as every known change", () => {
  assert.equal(seenPointFor({ id: "o1", latest_other_change_at: 500, latest_local_change_at: 300 }, 400), 500);
  assert.equal(seenPointFor({ id: "o1", latest_other_change_at: 100 }, 400), 400);
});
