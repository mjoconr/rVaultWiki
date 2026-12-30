/** Run: node --test tests/outlineAlignment.test.ts */
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const css = readFileSync(new URL("../src/styles.css", import.meta.url), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
const rules = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].map((m) => ({
  selectors: m[1].split(",").map((s) => s.trim()),
  body: m[2].replace(/\s+/g, " ").trim(),
}));

test("every outline row reserves the same caret column, including rows without children", () => {
  const find = (selector: string, pattern: RegExp) =>
    rules.some((r) => r.selectors.includes(selector) && pattern.test(r.body));

  assert.equal(
    find(".outline-caret.leaf", /(^|;)\s*(width|flex|min-width|display)\s*:\s*(0|none)/),
    false,
    "rows without children must not remove the caret column",
  );
  for (const r of rules) {
    if (r.selectors.some((s) => s.includes("outline-caret.leaf"))) {
      assert.doesNotMatch(r.body, /(^|;)\s*(width|min-width|max-width|flex|flex-basis|margin|padding|display)\s*:/);
    }
  }
  assert.ok(find(".outline-row > .outline-caret", /flex:\s*0 0 16px;\s*width:\s*16px;\s*min-width:\s*16px/));
});

test("phone caret column is at least 28 px wide and tall for every row", () => {
  const r = rules.find((x) => x.selectors.includes("html.phone-layout .outline-row > .outline-caret"));
  assert.ok(r);
  const width = /(?:^|;)\s*width:\s*(\d+)px/.exec(r.body);
  const height = /(?:^|;)\s*height:\s*(\d+)px/.exec(r.body);
  assert.ok(width && Number(width[1]) >= 28);
  assert.ok(height && Number(height[1]) >= 28);
  assert.match(r.body, new RegExp("flex:\\s*0 0 " + width[1] + "px"));
});

test("outline row changed dots use a fixed right column separate from counts and hover actions", () => {
  const body = (selector: string, pattern: RegExp) =>
    rules.some((r) => r.selectors.includes(selector) && pattern.test(r.body));
  assert.ok(body(".outline-row", /padding-right:\s*24px/));
  assert.ok(body(".outline-row > .outline-row-changed-slot", /position:\s*absolute;.*right:\s*3px;.*width:\s*17px/));
  assert.ok(body(".outline-row-changed-slot > .outline-item-changed-dot", /margin-left:\s*0/));
  // The slot ends 20 px from the right edge; hover actions start at 22 px.
  assert.ok(body(".outline-row > .outline-row-actions", /right:\s*22px/));
  const view = readFileSync(new URL("../src/components/OutlineView.tsx", import.meta.url), "utf8");
  assert.match(view, /<span className="outline-row-changed-slot">\s*\{\(section \|\| !isEditing\) && dotRows\.has\(node\.id\) && changedDot\}/);
});
