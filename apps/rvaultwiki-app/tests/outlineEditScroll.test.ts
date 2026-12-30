/** Regression checks for revealing an edited outline row above the iPhone keyboard.
 * Run: node --test tests/outlineEditScroll.test.ts */
import test from "node:test";
import assert from "node:assert/strict";
import { outlineEditBottomPadding, outlineEditScrollDelta } from "../src/lib/outlineEditScroll.ts";

for (const [width, height, keyboard] of [[393, 852, 336], [320, 568, 260]]) {
  test("a new child row moves above the keyboard and editing toolbar at " + width + "x" + height, () => {
    const viewportHeight = height - keyboard;
    const toolbarTop = viewportHeight - 72;
    const g = {
      rowTop: toolbarTop - 10,
      rowBottom: toolbarTop + 38,
      containerTop: 100,
      containerBottom: height,
      viewportTop: 0,
      viewportHeight,
      toolbarTop,
    };
    const delta = outlineEditScrollDelta(g);
    assert.equal(delta, 50);
    assert.equal(g.rowBottom - delta, toolbarTop - 12);
    assert.equal(outlineEditScrollDelta({ ...g, rowTop: g.rowTop - delta, rowBottom: g.rowBottom - delta }), 0);
    assert.equal(outlineEditBottomPadding({
      viewportTop: 0, viewportHeight, toolbarHeight: 72,
      containerBottom: height, toolbarTop,
    }), keyboard + 72 + 12);
    // When the app has already shrunk, only the editing toolbar overlaps the outline.
    assert.equal(outlineEditBottomPadding({
      viewportTop: 0, viewportHeight, toolbarHeight: 72,
      containerBottom: viewportHeight, toolbarTop,
    }), 72 + 12);
  });
}

const base = {
  rowTop: 200, rowBottom: 248, containerTop: 100, containerBottom: 852,
  viewportTop: 0, viewportHeight: 516, toolbarTop: 430,
};

test("a row already visible does not move", () => {
  assert.equal(outlineEditScrollDelta(base), 0);
});

test("the editing toolbar counts as an obstruction even above the keyboard", () => {
  assert.equal(outlineEditScrollDelta({ ...base, rowTop: 400, rowBottom: 440 }), 22);
  assert.equal(outlineEditScrollDelta({ ...base, rowTop: 400, rowBottom: 440, toolbarTop: null }), 0);
});

test("a row above the visible area scrolls back below the top and sticky updates", () => {
  assert.equal(outlineEditScrollDelta({ ...base, rowTop: 80, rowBottom: 128 }), -32);
  assert.equal(outlineEditScrollDelta({ ...base, rowTop: 120, rowBottom: 168, stickyBottom: 140 }), -32);
});

test("an offset visual viewport limits the visible area", () => {
  const g = { ...base, viewportTop: 40, viewportHeight: 300, toolbarTop: null };
  assert.equal(outlineEditScrollDelta({ ...g, rowTop: 320, rowBottom: 368 }), 40);
  assert.equal(outlineEditScrollDelta({ ...g, rowTop: 60, rowBottom: 108 }), -52);
});

test("the scroll container clips rows even when the keyboard has closed", () => {
  assert.equal(outlineEditScrollDelta({
    ...base, containerBottom: 400, viewportHeight: 852, toolbarTop: null,
    rowTop: 370, rowBottom: 418,
  }), 30);
});

test("a row taller than the visible area shows its start or its remaining end", () => {
  const small = { ...base, containerTop: 0, viewportHeight: 260, toolbarTop: 200 };
  assert.equal(outlineEditScrollDelta({ ...small, rowTop: 180, rowBottom: 480 }), 168);
  assert.equal(outlineEditScrollDelta({ ...small, rowTop: -100, rowBottom: 300 }), 0);
  assert.equal(outlineEditScrollDelta({ ...small, rowTop: -150, rowBottom: 150 }), -38);
});

test("padding covers the overlap and shrinks back when the keyboard closes", () => {
  const open = outlineEditBottomPadding({
    viewportTop: 0, viewportHeight: 516,
    toolbarHeight: 87, containerBottom: 852, toolbarTop: 429,
  });
  assert.equal(open, 435);
  const closed = outlineEditBottomPadding({
    viewportTop: 0, viewportHeight: 852,
    toolbarHeight: 87, containerBottom: 852, toolbarTop: 765,
  });
  assert.equal(closed, 99);
  // A container that has not resized still needs enough room to clear the toolbar.
  assert.equal(outlineEditBottomPadding({
    viewportTop: 0, viewportHeight: 852,
    toolbarHeight: 50, containerBottom: 852, toolbarTop: 600,
  }), 264);
});
