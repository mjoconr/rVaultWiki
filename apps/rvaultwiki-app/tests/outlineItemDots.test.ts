/** Run: node --test tests/outlineItemDots.test.ts */
import test from "node:test";
import assert from "node:assert/strict";
import { changedDotRows, TITLE_DOT } from "../src/lib/outlineItemDots.ts";

type N = { node: any; children: N[] };
const n = (id: string, by: string, at: number, children: N[] = [], extra: any = {}): N => ({
  node: { id, text: id, status: "open", modified_by: by, modified_at: at, deleted: false, ...extra },
  children,
});

// root > Today > [a (agent, 200), b (owner, 300)], Notes > [c]
const tree = (): N[] => [
  n("root", "Owner", 10, [
    n("today", "Owner", 10, [n("a", "Helper", 200), n("b", "Owner", 300)]),
    n("notes", "Owner", 10, [n("c", "Owner", 20)]),
  ]),
];
const run = (roots: N[], opts: any = {}) =>
  changedDotRows({
    displayRoots: roots as any,
    fullRoots: (opts.full ?? roots) as any,
    activeRootId: opts.active ?? "root",
    collapsed: opts.collapsed ?? {},
    searching: opts.searching ?? false,
    isHidden: opts.isHidden ?? (() => false),
    localAuthor: opts.local ?? "Owner",
    seenBefore: opts.seen === undefined ? 100 : opts.seen,
  });

test("a visible changed item gets the dot, and its expanded ancestors do not", () => {
  assert.deepEqual([...run(tree())], ["a"]);
});

test("a changed item hidden in a collapsed parent marks that parent only", () => {
  assert.deepEqual([...run(tree(), { collapsed: { today: true } })], ["today"]);
});

test("the nearest visible ancestor is used when several levels are collapsed", () => {
  const roots = [n("root", "Owner", 1, [n("s", "Owner", 1, [n("p", "Owner", 1, [n("x", "Helper", 500)])])])];
  assert.deepEqual([...run(roots, { collapsed: { p: true } })], ["p"]);
  assert.deepEqual([...run(roots, { collapsed: { p: true, s: true } })], ["s"]);
});

test("several hidden changed children give one dot on the collapsed parent", () => {
  const roots = [n("root", "Owner", 1, [n("s", "Owner", 1, [n("x", "Helper", 500), n("y", "Helper", 600)])])];
  assert.deepEqual([...run(roots, { collapsed: { s: true } })], ["s"]);
});

test("the owner's own edits, including from another device, are ignored", () => {
  const roots = [n("root", "Owner", 1, [n("b", "owner", 900)])];
  assert.equal(run(roots).size, 0);
});

test("changes before the last look are ignored; a never-opened outline marks every other change", () => {
  assert.equal(run(tree(), { seen: 250 }).size, 0);
  assert.deepEqual([...run(tree(), { seen: null })], ["a"]);
});

test("a member label counts as the local user", () => {
  const roots = [n("root", "Sam", 1, [n("m", "Sam", 500), n("o", "Owner", 500)])];
  assert.deepEqual([...run(roots, { local: "Sam" })], ["o"]);
});

test("a deletion by someone else marks the parent row", () => {
  const display = [n("root", "Owner", 1, [n("s", "Owner", 1, [])])];
  const full = [n("root", "Owner", 1, [n("s", "Owner", 1, [n("gone", "Helper", 500, [], { deleted: true })])])];
  assert.deepEqual([...run(display, { full })], ["s"]);
});

test("a change on the root shows on the title", () => {
  const roots = tree();
  roots[0].node.modified_by = "Helper";
  roots[0].node.modified_at = 400;
  assert.ok(run(roots).has(TITLE_DOT));
});

test("while searching, folded branches are drawn open so the item itself is marked", () => {
  assert.deepEqual([...run(tree(), { collapsed: { today: true }, searching: true })], ["a"]);
});

test("a changed item hidden by a filter marks its visible parent", () => {
  const hidden = (tn: any) => tn.node.id === "a";
  assert.deepEqual([...run(tree(), { isHidden: hidden })], ["today"]);
});
