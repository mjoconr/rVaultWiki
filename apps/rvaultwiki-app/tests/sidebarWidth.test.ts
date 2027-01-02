/** Run: node --test tests/sidebarWidth.test.ts */
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  SIDEBAR_MAX_WIDTH,
  SIDEBAR_MIN_WIDTH,
  SIDEBAR_WIDTH_KEY,
  clampSidebarWidth,
  dragSidebarWidth,
  readSidebarWidth,
  writeSidebarWidth,
} from "../src/lib/sidebarWidth.ts";

function withStorage(run: (store: Map<string, string>) => void) {
  const store = new Map<string, string>();
  const previous = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, String(v)),
      removeItem: (k: string) => void store.delete(k),
    },
  });
  try {
    run(store);
  } finally {
    if (previous) Object.defineProperty(globalThis, "localStorage", previous);
    else Reflect.deleteProperty(globalThis, "localStorage");
  }
}

test("width is clamped so the sidebar and the page both stay usable", () => {
  assert.equal(clampSidebarWidth(50), SIDEBAR_MIN_WIDTH);
  assert.equal(clampSidebarWidth(5000), SIDEBAR_MAX_WIDTH);
  assert.equal(clampSidebarWidth(300.4), 300);
  assert.equal(clampSidebarWidth(500, 800), 440);
  assert.equal(clampSidebarWidth(500, 400), SIDEBAR_MIN_WIDTH);
  assert.equal(clampSidebarWidth(Number.NaN), SIDEBAR_MIN_WIDTH);
});

test("dragging the edge changes the width by the pointer movement", () => {
  assert.equal(dragSidebarWidth(230, 230, 330, 1400), 330);
  assert.equal(dragSidebarWidth(230, 230, 100, 1400), SIDEBAR_MIN_WIDTH);
  assert.equal(dragSidebarWidth(230, 230, 2000, 1000), 600);
});

test("no saved width keeps the stylesheet default; saved width is remembered", () => {
  withStorage((store) => {
    assert.equal(readSidebarWidth(), null);
    writeSidebarWidth(312);
    assert.equal(store.get(SIDEBAR_WIDTH_KEY), "312");
    assert.equal(readSidebarWidth(), 312);
    writeSidebarWidth(9999);
    assert.equal(readSidebarWidth(), SIDEBAR_MAX_WIDTH);
    store.set(SIDEBAR_WIDTH_KEY, "junk");
    assert.equal(readSidebarWidth(), null);
    writeSidebarWidth(null);
    assert.equal(store.has(SIDEBAR_WIDTH_KEY), false);
  });
});

test("default widths stay in the stylesheet and phones keep the full-screen sidebar", () => {
  const css = readFileSync(new URL("../src/styles.css", import.meta.url), "utf8");
  assert.match(css, /\.sidebar \{ width: 230px;/);
  assert.match(css, /@media \(max-width: 900px\) \{\s*\.search \{ width: 180px; \}\s*\.sidebar \{ width: 180px; \}/);
  assert.match(css, /\.app\.phone \.sidebar, \.app\.phone \.drawer \{\s*position: fixed; inset: 0; z-index: 40; width: auto;/);
  assert.match(css, /\.app\.phone \.sidebar-resize \{ display: none; \}/);
  const chrome = readFileSync(new URL("../src/components/Chrome.tsx", import.meta.url), "utf8");
  assert.match(chrome, /p\.resizable && \(/);
  const app = readFileSync(new URL("../src/App.tsx", import.meta.url), "utf8");
  assert.match(app, /resizable=\{!phone\}/);
});
