/** Run: node --test tests/outlineEditingFlag.test.ts */
import test from "node:test";
import assert from "node:assert/strict";
import {
  EDITING_REFRESH_MS,
  OutlineEditingFlag,
  outlineIsBeingEdited,
} from "../src/lib/outlineEditingFlag.ts";

function harness() {
  const calls: string[] = [];
  let tick: (() => void) | null = null;
  let intervalMs = 0;
  const flag = new OutlineEditingFlag(
    {
      set: async () => void calls.push("set"),
      clear: async () => void calls.push("clear"),
      sync: async () => void calls.push("sync"),
    },
    {
      setInterval: (fn, ms) => {
        tick = fn;
        intervalMs = ms;
        return 1;
      },
      clearInterval: () => {
        tick = null;
      },
    },
  );
  return {
    flag,
    calls,
    fire: () => tick?.(),
    running: () => tick !== null,
    intervalMs: () => intervalMs,
  };
}

test("editing starts when an item is in edit mode or the quick-add box has text", () => {
  assert.equal(outlineIsBeingEdited({ itemEditing: false, quickAddText: "" }), false);
  assert.equal(outlineIsBeingEdited({ itemEditing: false, quickAddText: "   " }), false);
  assert.equal(outlineIsBeingEdited({ itemEditing: true, quickAddText: "" }), true);
  assert.equal(outlineIsBeingEdited({ itemEditing: false, quickAddText: "Buy" }), true);
});

test("starting to edit writes the marker and syncs it", async () => {
  const h = harness();
  h.flag.update(true);
  await h.flag.idle();
  assert.deepEqual(h.calls, ["set", "sync"]);
  assert.equal(h.running(), true);
  assert.equal(h.intervalMs(), EDITING_REFRESH_MS);
  assert.ok(EDITING_REFRESH_MS >= 30_000 && EDITING_REFRESH_MS <= 60_000);
});

test("the marker is refreshed while editing continues, and repeats do nothing", async () => {
  const h = harness();
  h.flag.update(true);
  h.flag.update(true);
  h.fire();
  h.fire();
  await h.flag.idle();
  assert.deepEqual(h.calls, ["set", "sync", "set", "sync", "set", "sync"]);
});

test("ending editing clears the marker, syncs, and stops refreshing", async () => {
  const h = harness();
  h.flag.update(true);
  h.flag.update(false);
  h.flag.update(false);
  await h.flag.idle();
  assert.deepEqual(h.calls, ["set", "sync", "clear", "sync"]);
  assert.equal(h.running(), false);
  h.fire();
  await h.flag.idle();
  assert.equal(h.calls.length, 4);
});

test("closing the outline clears an active marker, and does nothing if not editing", async () => {
  const h = harness();
  h.flag.update(true);
  h.flag.dispose();
  await h.flag.idle();
  assert.deepEqual(h.calls, ["set", "sync", "clear", "sync"]);
  h.flag.update(true);
  await h.flag.idle();
  assert.equal(h.calls.length, 4);

  const idle = harness();
  idle.flag.dispose();
  await idle.flag.idle();
  assert.deepEqual(idle.calls, []);
});

test("a quick end right after a start still clears after the set", async () => {
  const calls: string[] = [];
  let release: () => void = () => {};
  const gate = new Promise<void>((r) => (release = r));
  const flag = new OutlineEditingFlag(
    {
      set: async () => {
        await gate;
        calls.push("set");
      },
      clear: async () => void calls.push("clear"),
      sync: async () => void calls.push("sync"),
    },
    { setInterval: () => 1, clearInterval: () => {} },
  );
  flag.update(true);
  flag.update(false);
  release();
  await flag.idle();
  assert.deepEqual(calls, ["set", "sync", "clear", "sync"]);
});

test("a failed marker write is ignored and does not sync", async () => {
  const calls: string[] = [];
  const flag = new OutlineEditingFlag(
    {
      set: async () => {
        throw new Error("locked");
      },
      clear: async () => void calls.push("clear"),
      sync: async () => void calls.push("sync"),
    },
    { setInterval: () => 1, clearInterval: () => {} },
  );
  flag.update(true);
  flag.update(false);
  await flag.idle();
  assert.deepEqual(calls, ["clear", "sync"]);
});
