/**
 * @ tags in outline items, like `@weather-firmware`, that point at a wiki
 * page or an agent outline. Tags are plain text: lowercase, words joined by
 * hyphens. They are matched against the current page and outline titles when
 * clicked.
 */
import { splitOutlineText, type OutlineTextPart } from "./outlineTextLinks.ts";

export interface TagTarget {
  kind: "page" | "outline";
  id: string;
  /** Full page or outline title. */
  title: string;
  /** Name shown in suggestions ("rVaultWiki" for "Agent – rVaultWiki"). */
  label: string;
  /** True for agent outlines, titled like "Agent – rVaultWiki". */
  agent: boolean;
  /** Tag text without the leading @. */
  tag: string;
}

const AGENT_PREFIX = /^agent\s*[\u2013\u2014-]\s*/i;

/** "Weather Firmware" -> "weather-firmware". */
export function tagSlug(s: string): string {
  return s
    .normalize("NFKD")
    .replace(/[\u0300-\u036f]/g, "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
}

/** The agent name of an agent outline title, or null for other titles. */
export function agentName(title: string): string | null {
  const t = title.trim();
  const m = AGENT_PREFIX.exec(t);
  if (!m) return null;
  const name = t.slice(m[0].length).trim();
  return name || null;
}

/**
 * Suggestions for @ tags: agent outlines first, then other outlines, then
 * pages. An agent's tag is its name ("@rvaultwiki") unless that clashes with
 * another title, then the full title is used ("@agent-rvaultwiki"). When an
 * outline and a page share a title, the outline wins, as with [[links]].
 */
export function buildTagTargets(
  pages: { id: string; display_name: string }[],
  outlines: { id: string; title: string }[],
): TagTarget[] {
  const fullSlugs = new Set<string>();
  for (const o of outlines) fullSlugs.add(tagSlug(o.title));
  for (const p of pages) fullSlugs.add(tagSlug(p.display_name));
  const shortCount = new Map<string, number>();
  for (const o of outlines) {
    const name = agentName(o.title);
    if (name) shortCount.set(tagSlug(name), (shortCount.get(tagSlug(name)) ?? 0) + 1);
  }
  const agents: TagTarget[] = [];
  const others: TagTarget[] = [];
  const pageTargets: TagTarget[] = [];
  for (const o of outlines) {
    const name = agentName(o.title);
    if (name) {
      const short = tagSlug(name);
      const tag = short && !fullSlugs.has(short) && shortCount.get(short) === 1 ? short : tagSlug(o.title);
      agents.push({ kind: "outline", id: o.id, title: o.title, label: name, agent: true, tag });
    } else {
      others.push({ kind: "outline", id: o.id, title: o.title, label: o.title, agent: false, tag: tagSlug(o.title) });
    }
  }
  for (const p of pages) {
    pageTargets.push({ kind: "page", id: p.id, title: p.display_name, label: p.display_name, agent: false, tag: tagSlug(p.display_name) });
  }
  const byLabel = (a: TagTarget, b: TagTarget) => a.label.localeCompare(b.label, undefined, { sensitivity: "base" });
  const seen = new Set<string>();
  const out: TagTarget[] = [];
  for (const t of [...agents.sort(byLabel), ...others.sort(byLabel), ...pageTargets.sort(byLabel)]) {
    if (!t.tag || seen.has(t.tag)) continue;
    seen.add(t.tag);
    out.push(t);
  }
  return out;
}

/** Suggestions matching what was typed after @, best matches first. */
export function filterTagTargets(targets: TagTarget[], query: string, limit = 12): TagTarget[] {
  const q = tagSlug(query);
  if (!q) return targets.slice(0, limit);
  const rank = (t: TagTarget): number => {
    const label = tagSlug(t.label);
    if (t.tag.startsWith(q) || label.startsWith(q)) return 0;
    if (t.tag.includes("-" + q) || label.includes("-" + q)) return 1;
    if (t.tag.includes(q) || tagSlug(t.title).includes(q)) return 2;
    return -1;
  };
  return targets
    .map((t, i) => ({ t, i, r: rank(t) }))
    .filter((x) => x.r >= 0)
    .sort((a, b) => a.r - b.r || a.i - b.i)
    .slice(0, limit)
    .map((x) => x.t);
}

/** The @ tag being typed just before the caret, if any. */
export function tagQueryAt(text: string, caret: number): { start: number; end: number; query: string } | null {
  const before = text.slice(0, caret);
  const m = /(^|[\s([{"'])@([A-Za-z0-9-]*)$/.exec(before);
  if (!m) return null;
  return { start: caret - m[2].length - 1, end: caret, query: m[2] };
}

/** Replace the partly typed tag at start..end with the chosen tag. */
export function insertTag(text: string, start: number, end: number, tag: string): { text: string; caret: number } {
  const rest = text.slice(end).replace(/^[A-Za-z0-9-]+/, "");
  const inserted = "@" + tag + (/^\s/.test(rest) ? "" : " ");
  return { text: text.slice(0, start) + inserted + rest, caret: start + inserted.length };
}

/** The page or outline a saved tag points at, using current titles. */
export function resolveTag(tag: string, targets: TagTarget[]): TagTarget | null {
  const slug = tagSlug(tag);
  if (!slug) return null;
  return (
    targets.find((t) => t.tag === slug) ??
    targets.find((t) => tagSlug(t.title) === slug) ??
    targets.find((t) => t.agent && tagSlug(t.label) === slug) ??
    null
  );
}

/**
 * A picked @ tag remembers its target by ID, stored as a link on the item,
 * the same way an outline remembers its wiki page as a page:<id> link.
 * Label "@<tag>", target "page:<page id>" or "outline:<outline id>".
 * The item text keeps the plain "@tag", so older name-only tags still work.
 */
export interface TagLink {
  tag: string;
  kind: "page" | "outline";
  id: string;
}

type LinkLike = { label: string; target?: string; url?: string };

const linkTarget = (l: LinkLike) => (l.target ?? l.url ?? "").trim();

/** Read a stored @ tag link, or null for any other link. */
export function parseTagLink(l: LinkLike): TagLink | null {
  const label = l.label.trim();
  if (!label.startsWith("@")) return null;
  const tag = tagSlug(label.slice(1));
  if (!tag) return null;
  const target = linkTarget(l);
  const page = /^page:(.+)$/.exec(target);
  if (page && page[1].trim()) return { tag, kind: "page", id: page[1].trim() };
  const outline = /^outline:(.+)$/.exec(target);
  if (outline && outline[1].trim()) return { tag, kind: "outline", id: outline[1].trim() };
  return null;
}

/** The link that remembers which page or outline a picked @ tag points at. */
export function makeTagLink(tag: string, target: TagTarget): { label: string; target: string } {
  return { label: "@" + tagSlug(tag), target: target.kind + ":" + target.id };
}

/** The @ tags written in an item's text. */
export function tagsInText(text: string): string[] {
  return splitOutlineText(text)
    .filter((p): p is Extract<OutlineTextPart, { kind: "tag" }> => p.kind === "tag")
    .map((p) => p.tag);
}

/**
 * Links for an item after saving its text: other links are kept, @ tag links
 * whose tag is no longer in the text are dropped, and newly picked tags get
 * a link with their target's ID (replacing an older link for the same tag).
 */
export function withTagLinks<L extends LinkLike>(
  links: L[],
  text: string,
  picks: Map<string, TagTarget> | undefined,
): (L | { label: string; target: string })[] {
  const present = new Set(tagsInText(text));
  const picked = new Map<string, TagTarget>();
  for (const [tag, target] of picks ?? []) if (present.has(tag)) picked.set(tag, target);
  const out: (L | { label: string; target: string })[] = [];
  for (const l of links) {
    const t = parseTagLink(l);
    if (!t) {
      out.push(l);
      continue;
    }
    if (!present.has(t.tag) || picked.has(t.tag)) continue;
    out.push(l);
  }
  for (const [tag, target] of picked) out.push(makeTagLink(tag, target));
  return out;
}

export function sameLinks(a: LinkLike[], b: LinkLike[]): boolean {
  return a.length === b.length && a.every((l, i) => l.label === b[i].label && linkTarget(l) === linkTarget(b[i]));
}

/**
 * What a saved @ tag points at and what to show for it. A tag link with the
 * target's ID wins, so a renamed target still opens and shows its new name.
 * Without a link, or if the linked target is gone, the tag is matched by name.
 */
export function resolveTagInItem(
  tag: string,
  links: LinkLike[],
  targets: TagTarget[],
): { target: TagTarget | null; display: string } {
  const slug = tagSlug(tag);
  const linked = links.map(parseTagLink).find((t) => t && t.tag === slug);
  if (linked) {
    const hit = targets.find((t) => t.kind === linked.kind && t.id === linked.id);
    if (hit) return { target: hit, display: "@" + hit.tag };
  }
  return { target: resolveTag(slug, targets), display: "@" + slug };
}
