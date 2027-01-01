import test from "node:test";
import assert from "node:assert/strict";
import { findText, replaceSpans } from "../src/lib/find.ts";

test("find is literal and case-insensitive", () => {
  assert.deepEqual(findText("a.b A.B axb", "a.b"), [
    { start: 0, end: 3 },
    { start: 4, end: 7 },
  ]);
  assert.deepEqual(findText("anything", ""), []);
});

test("replacement keeps special characters literal", () => {
  const text = "Water and water";
  assert.equal(replaceSpans(text, findText(text, "water"), "$& rain"), "$& rain and $& rain");
  assert.equal(replaceSpans(text, findText(text, "water").slice(0, 1), ""), " and water");
});

test("find and replace leave secret and attachment references unchanged", () => {
  const secret = "[[secret:abc|Garden secret]]";
  const attachment = "[Garden](attachment:12345678-1234-1234-1234-123456789abc)";
  const text = `Garden ${secret} ${attachment} garden`;
  assert.equal(replaceSpans(text, findText(text, "garden", "page"), "Yard"), `Yard ${secret} ${attachment} Yard`);
  assert.equal(findText(text, "garden", "outline").length, 3);
});
