/** @ tag completion in outline items.
 * Run: node --test tests/outlineAtTags.test.ts */
import { descendants, fixture, matches } from "./outlineViewFixture.ts";
import { buildTagTargets, filterTagTargets, insertTag, parseTagLink, resolveTag, resolveTagInItem, tagQueryAt, tagSlug, withTagLinks } from "../src/lib/outlineTags.ts";
import { splitOutlineText } from "../src/lib/outlineTextLinks.ts";
import test from "node:test";
import assert from "node:assert/strict";

type Any = any;

const PAGES = [
  { id: "p1", display_name: "Weather Firmware", modified_at: 1, no_autolink: false },
  { id: "p2", display_name: "Shopping List", modified_at: 1, no_autolink: false },
];
const OUTLINES = [
  { id: "root", title: "Outline", node_count: 1, modified_at: 1, pending_sealed_secrets: 0 },
  { id: "o2", title: "Agent \u2013 rVaultWiki", node_count: 1, modified_at: 1, pending_sealed_secrets: 0 },
  { id: "o3", title: "Agent \u2013 Weather Station", node_count: 1, modified_at: 1, pending_sealed_secrets: 0 },
];

async function setup() {
  const opened: Any[] = [];
  const f: Any = await fixture({ props: { onOpenLinked: (t: Any) => opened.push(t) } });
  f.backend.listPages = async () => PAGES.map((p) => ({ ...p }));
  f.backend.listOutlines = async () => OUTLINES.map((o) => ({ ...o }));
  let rev = 1;
  f.backend.editOutlineNode = async (p: Any) => {
    const n = f.nodes.find((x: Any) => x.id === p.id);
    n.text = p.text;
    if (p.links) n.links = p.links.map((l: Any) => ({ ...l }));
    n.head_rev = "r" + ++rev;
    return { outcome: "saved", node: { ...n }, rev: {}, warnings: [] };
  };
  await f.flush();
  async function key(k: string, extra: Any = {}) {
    const ed = f.editor();
    assert.ok(ed, "Editor should be open");
    ed.props.onKeyDown({
      key: k, shiftKey: false, currentTarget: ed, target: ed,
      nativeEvent: { isComposing: false },
      preventDefault() {}, stopPropagation() {}, ...extra,
    });
    await f.flush();
    await f.advance(20);
  }
  async function type(text: string) {
    const ed = f.editor();
    assert.ok(ed, "Editor should be open");
    ed.value = text;
    ed.selectionStart = ed.selectionEnd = text.length;
    ed.props.onChange({ target: ed, currentTarget: ed });
    await f.flush();
  }
  async function edit(id: string) {
    await f.menu(id, "Edit");
    await f.advance(20);
  }
  const popup = (id: string) => descendants(f.row(id)).find((el: Any) => matches(el, ".outline-tag-autocomplete"));
  const options = (id: string) =>
    descendants(popup(id)).filter((el: Any) => el.props.role === "option");
  const optionText = (el: Any) => descendants(el).flatMap((c: Any) => c.children).filter((c: Any) => typeof c === "string").join("");
  const labels = (id: string) => options(id).map(optionText);
  return { f, key, type, edit, popup, options, labels, opened };
}

test("typing @ opens suggestions with page titles and agent names", async () => {
  const t = await setup();
  await t.edit("item1");
  assert.equal(t.popup("item1"), undefined);
  await t.type("Ask @");
  assert.ok(t.popup("item1"), "The suggestion list should open");
  const labels = t.labels("item1");
  assert.ok(labels.some((l: string) => l.includes("rVaultWiki") && l.includes("@rvaultwiki") && l.includes("Agent")), labels.join(" | "));
  assert.ok(labels.some((l: string) => l.includes("Weather Firmware") && l.includes("@weather-firmware") && l.includes("Page")));
  assert.ok(labels.some((l: string) => l.includes("Shopping List")));
});

test("suggestions filter as you type and close when the tag ends", async () => {
  const t = await setup();
  await t.edit("item1");
  await t.type("Ask @wea");
  assert.deepEqual(t.options("item1").length, 2);
  await t.type("Ask @weather-f");
  const labels = t.labels("item1");
  assert.equal(labels.length, 1);
  assert.ok(labels[0].includes("Weather Firmware"));
  await t.type("Ask @zzz");
  assert.equal(t.popup("item1"), undefined, "No matches hides the list");
  await t.type("Ask @weather ");
  assert.equal(t.popup("item1"), undefined, "A space ends the tag");
  await t.type("mail me@wea");
  assert.equal(t.popup("item1"), undefined, "An @ inside a word is not a tag");
});

test("Enter picks the highlighted page and inserts its @ tag; Enter again saves as usual", async () => {
  const t = await setup();
  await t.edit("item1");
  await t.type("Check @weather-f");
  await t.key("Enter");
  assert.equal(t.f.editor().props.value, "Check @weather-firmware ");
  assert.equal(t.popup("item1"), undefined);
  assert.ok(t.f.editor().closest("[data-node-id]").props["data-node-id"] === "item1", "Still editing the same item");
  await t.key("Enter");
  assert.equal(t.f.nodes.find((n: Any) => n.id === "item1").text, "Check @weather-firmware");
  assert.equal(t.f.editor().closest("[data-node-id]").props["data-node-id"], "new1", "Enter with the list closed adds the next item");
});

test("arrow keys move the highlight and Tab picks an agent name", async () => {
  const t = await setup();
  await t.edit("item1");
  await t.type("Ask @");
  const first = t.labels("item1");
  assert.equal(t.options("item1")[0].props["aria-selected"], true);
  await t.key("ArrowDown");
  assert.equal(t.options("item1")[1].props["aria-selected"], true);
  await t.key("ArrowUp");
  await t.key("ArrowUp");
  assert.equal(t.options("item1")[first.length - 1].props["aria-selected"], true, "ArrowUp wraps to the end");
  await t.type("Ask @rv");
  await t.key("Tab");
  assert.equal(t.f.editor().props.value, "Ask @rvaultwiki ");
  assert.equal(t.f.nodes.find((n: Any) => n.id === "item1").parent_id, "root", "Tab did not indent the item");
});

test("clicking a suggestion inserts the tag in the middle of the text", async () => {
  const t = await setup();
  await t.edit("item1");
  const ed = t.f.editor();
  ed.value = "Ask @Rv about it";
  ed.selectionStart = ed.selectionEnd = "Ask @Rv".length;
  ed.props.onChange({ target: ed, currentTarget: ed });
  await t.f.flush();
  const agent = t.options("item1").find((o: Any) => descendants(o).some((c: Any) => c.children.includes("rVaultWiki")));
  assert.ok(agent);
  await t.f.click(agent);
  await t.f.advance(20);
  assert.equal(t.f.editor().props.value, "Ask @rvaultwiki about it");
});

test("Escape closes the list but keeps editing; a second Escape closes the editor", async () => {
  const t = await setup();
  await t.edit("item1");
  await t.type("Ask @");
  await t.key("Escape");
  assert.equal(t.popup("item1"), undefined);
  assert.ok(t.f.editor(), "The item is still being edited");
  await t.key("Escape");
  assert.equal(t.f.editor(), undefined);
});

test("clicking a saved @ tag opens the matching agent outline or page", async () => {
  const t = await setup();
  t.f.nodes.find((n: Any) => n.id === "item2").text = "Ask @rvaultwiki about @weather-firmware and @nothing-here";
  await t.f.refresh();
  const tags = descendants(t.f.row("item2")).filter((el: Any) => matches(el, ".outline-tag-link"));
  assert.deepEqual(tags.map((el: Any) => el.children.join("")), ["@rvaultwiki", "@weather-firmware", "@nothing-here"]);
  await t.f.click(tags[0]);
  await t.f.flush();
  await t.f.click(tags[1]);
  await t.f.flush();
  assert.deepEqual(JSON.parse(JSON.stringify(t.opened)), [
    { kind: "outline", id: "o2", title: "Agent \u2013 rVaultWiki" },
    { kind: "page", id: "p1" },
  ]);
  await t.f.click(tags[2]);
  await t.f.flush();
  assert.equal(t.opened.length, 2);
  assert.ok(t.f.toasts.some((m: Any) => String(m).includes("@nothing-here")));
  assert.equal(t.f.editor(), undefined, "Clicking a tag does not start editing");
});

test("tag helpers", () => {
  assert.equal(tagSlug("Weather Firmware"), "weather-firmware");
  assert.equal(tagSlug("Agent \u2013 rVaultWiki"), "agent-rvaultwiki");
  const targets = buildTagTargets(
    [{ id: "p1", display_name: "rVaultWiki" }, { id: "p2", display_name: "Notes" }],
    [{ id: "o1", title: "Agent \u2013 rVaultWiki" }, { id: "o2", title: "Agent - Fleet Deployer" }, { id: "o3", title: "Notes" }],
  );
  const tagOf = (id: string) => targets.find((x) => x.id === id)?.tag;
  assert.equal(tagOf("o1"), "agent-rvaultwiki", "Clashing agent name falls back to the full title");
  assert.equal(tagOf("o2"), "fleet-deployer");
  assert.equal(tagOf("o3"), "notes");
  assert.equal(tagOf("p2"), undefined, "An outline wins over a page with the same title");
  assert.equal(resolveTag("fleet-deployer", targets)?.id, "o2");
  assert.equal(resolveTag("agent-fleet-deployer", targets)?.id, "o2");
  assert.equal(resolveTag("rvaultwiki", targets)?.id, "p1");
  assert.equal(resolveTag("missing", targets), null);
  assert.deepEqual(filterTagTargets(targets, "dep").map((x) => x.id), ["o2"]);
  assert.deepEqual(tagQueryAt("see (@ab", 8), { start: 5, end: 8, query: "ab" });
  assert.equal(tagQueryAt("a@b", 3), null);
  assert.deepEqual(insertTag("x @ab y", 2, 5, "abc-d"), { text: "x @abc-d y", caret: 8 });
});

test("outline text splits @ tags but not emails or URLs", () => {
  const kinds = (s: string) => splitOutlineText(s).map((p: Any) => p.kind + ":" + (p.value ?? p.id));
  assert.deepEqual(kinds("Ask @weather-firmware."), ["text:Ask ", "tag:@weather-firmware", "text:."]);
  assert.deepEqual(kinds("@a, (@b-c)"), ["tag:@a", "text:, (", "tag:@b-c", "text:)"]);
  assert.deepEqual(kinds("mail a@b.com"), ["text:mail a@b.com"]);
  assert.deepEqual(kinds("see https://x.com/@me"), ["text:see ", "url:https://x.com/@me"]);
});

test("picking an @ tag saves a link with the target's ID", async () => {
  const t = await setup();
  await t.edit("item1");
  await t.type("Check @weather-f");
  await t.key("Enter");
  await t.key("Enter");
  const n = t.f.nodes.find((x: Any) => x.id === "item1");
  assert.equal(n.text, "Check @weather-firmware");
  assert.deepEqual(JSON.parse(JSON.stringify(n.links)), [{ label: "@weather-firmware", target: "page:p1" }]);
});

test("a picked page tag still opens the page and shows its new name after a rename", async () => {
  const t = await setup();
  await t.edit("item1");
  await t.type("Check @weather-f");
  await t.key("Enter");
  await t.key("Enter");
  PAGES[0].display_name = "Station Firmware";
  try {
    await t.key("Escape");
    await t.f.advance(5000);
    await t.f.refresh();
    await t.f.flush();
    await t.f.advance(20);
    const tags = descendants(t.f.row("item1")).filter((el: Any) => matches(el, ".outline-tag-link"));
    assert.deepEqual(tags.map((el: Any) => el.children.join("")), ["@station-firmware"]);
    assert.equal(descendants(t.f.row("item1")).filter((el: Any) => matches(el, ".outline-link-chip")).length, 0, "The tag link is not shown as a chip");
    await t.f.click(tags[0]);
    await t.f.flush();
    assert.deepEqual(JSON.parse(JSON.stringify(t.opened)), [{ kind: "page", id: "p1" }]);
  } finally {
    PAGES[0].display_name = "Weather Firmware";
  }
});

test("a picked agent tag still opens the agent outline and shows its new name after a rename", async () => {
  const t = await setup();
  await t.edit("item1");
  await t.type("Ask @rv");
  await t.key("Tab");
  await t.key("Enter");
  const n = t.f.nodes.find((x: Any) => x.id === "item1");
  assert.deepEqual(JSON.parse(JSON.stringify(n.links)), [{ label: "@rvaultwiki", target: "outline:o2" }]);
  OUTLINES[1].title = "Agent \u2013 Wiki Keeper";
  try {
    await t.key("Escape");
    await t.f.advance(5000);
    await t.f.refresh();
    await t.f.flush();
    await t.f.advance(20);
    const tags = descendants(t.f.row("item1")).filter((el: Any) => matches(el, ".outline-tag-link"));
    assert.deepEqual(tags.map((el: Any) => el.children.join("")), ["@wiki-keeper"]);
    await t.f.click(tags[0]);
    await t.f.flush();
    assert.deepEqual(JSON.parse(JSON.stringify(t.opened)), [{ kind: "outline", id: "o2", title: "Agent \u2013 Wiki Keeper" }]);
  } finally {
    OUTLINES[1].title = "Agent \u2013 rVaultWiki";
  }
});

test("a picked outline tag survives renaming the outline", async () => {
  const t = await setup();
  t.f.nodes.find((x: Any) => x.id === "item2").text = "See @outline";
  t.f.nodes.find((x: Any) => x.id === "item2").links = [{ label: "@outline", target: "outline:root" }];
  OUTLINES[0].title = "Project Plan";
  try {
    await t.f.refresh();
    await t.f.flush();
    await t.f.advance(20);
    const tags = descendants(t.f.row("item2")).filter((el: Any) => matches(el, ".outline-tag-link"));
    assert.deepEqual(tags.map((el: Any) => el.children.join("")), ["@project-plan"]);
    await t.f.click(tags[0]);
    await t.f.flush();
    assert.deepEqual(JSON.parse(JSON.stringify(t.opened)), [{ kind: "outline", id: "root", title: "Project Plan" }]);
  } finally {
    OUTLINES[0].title = "Outline";
  }
});

test("older name-only tags still match by name", async () => {
  const t = await setup();
  t.f.nodes.find((x: Any) => x.id === "item2").text = "Ask @rvaultwiki about @weather-firmware";
  await t.f.refresh();
  await t.f.flush();
  const tags = descendants(t.f.row("item2")).filter((el: Any) => matches(el, ".outline-tag-link"));
  await t.f.click(tags[0]);
  await t.f.flush();
  await t.f.click(tags[1]);
  await t.f.flush();
  assert.deepEqual(JSON.parse(JSON.stringify(t.opened)).map((o: Any) => o.id), ["o2", "p1"]);
});

test("removing a tag from the text drops its link and keeps other links", async () => {
  const t = await setup();
  const n = t.f.nodes.find((x: Any) => x.id === "item1");
  n.text = "Check @weather-firmware";
  n.links = [{ label: "Docs", target: "https://example.com" }, { label: "@weather-firmware", target: "page:p1" }];
  await t.f.refresh();
  await t.edit("item1");
  await t.type("Check done");
  await t.key("Enter");
  await t.f.flush();
  assert.deepEqual(JSON.parse(JSON.stringify(t.f.nodes.find((x: Any) => x.id === "item1").links)), [{ label: "Docs", target: "https://example.com" }]);
});

test("tag link helpers", () => {
  const targets = buildTagTargets([{ id: "p1", display_name: "Station Firmware" }], [{ id: "o2", title: "Agent \u2013 Wiki Keeper" }]);
  const links = [{ label: "@weather-firmware", target: "page:p1" }, { label: "@rvaultwiki", target: "outline:o2" }];
  assert.deepEqual(resolveTagInItem("weather-firmware", links, targets), { target: targets.find((x) => x.id === "p1"), display: "@station-firmware" });
  assert.deepEqual(resolveTagInItem("rvaultwiki", links, targets), { target: targets.find((x) => x.id === "o2"), display: "@wiki-keeper" });
  assert.equal(parseTagLink({ label: "Wiki page", target: "page:p1" }), null);
  assert.equal(parseTagLink({ label: "Docs", target: "https://example.com" }), null);
  const next = withTagLinks([{ label: "@a", target: "page:x" }, { label: "@b", target: "page:y" }], "keep @b", new Map());
  assert.deepEqual(next, [{ label: "@b", target: "page:y" }]);
});
