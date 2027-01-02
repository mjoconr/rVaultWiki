/**
 * Splitting outline item text into plain text, web links, wiki links,
 * node references, @ tags and sealed-secret chips, for clickable rendering.
 */

export type OutlineTextPart =
  | { kind: "text"; value: string }
  | { kind: "url"; value: string }
  | { kind: "wiki"; value: string; target: string }
  | { kind: "node"; value: string }
  /** `@weather-firmware`: points at a page or agent outline by its title. */
  | { kind: "tag"; value: string; tag: string }
  | { kind: "secret"; id: string; label: string };

const TOKEN =
  /\[\[secret:([^|\]]+)(?:\|([^\]]*))?\]\]|\[\[([^\]\n]+)\]\]|(https?:\/\/[^\s<>"'\]\)]+)|\bnode_[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b|(^|[^A-Za-z0-9_@./-])@([A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?)/g;

/** Trim trailing punctuation that is not part of a URL, keeping balanced brackets. */
function trimUrl(raw: string): string {
  let url = raw;
  for (;;) {
    const last = url[url.length - 1];
    if (!last) break;
    if (".,;:!?".includes(last)) {
      url = url.slice(0, -1);
      continue;
    }
    if (last === ")" && (url.match(/\(/g) ?? []).length < (url.match(/\)/g) ?? []).length) {
      url = url.slice(0, -1);
      continue;
    }
    break;
  }
  return url;
}

export function splitOutlineText(text: string): OutlineTextPart[] {
  const parts: OutlineTextPart[] = [];
  let last = 0;
  TOKEN.lastIndex = 0;
  let m: RegExpExecArray | null;
  while ((m = TOKEN.exec(text)) !== null) {
    let start = m.index;
    let end = m.index + m[0].length;
    let part: OutlineTextPart;
    if (m[6] !== undefined) {
      // The character before the @ (group 5) stays plain text.
      start = m.index + m[5].length;
      part = { kind: "tag", value: "@" + m[6], tag: m[6].toLowerCase() };
    } else if (m[1] !== undefined) {
      part = { kind: "secret", id: m[1], label: (m[2] ?? "Sealed secret").trim() || "Sealed secret" };
    } else if (m[3] !== undefined) {
      const target = m[3].split("|")[0].trim();
      part = { kind: "wiki", value: m[0], target };
    } else if (m[4] !== undefined) {
      const url = trimUrl(m[4]);
      end = m.index + url.length;
      part = { kind: "url", value: url };
    } else {
      part = { kind: "node", value: m[0] };
    }
    if (start > last) parts.push({ kind: "text", value: text.slice(last, start) });
    parts.push(part);
    last = end;
    TOKEN.lastIndex = end;
  }
  if (last < text.length) parts.push({ kind: "text", value: text.slice(last) });
  return parts;
}

export type LinkTargetKind = "url" | "node" | "wiki";

/** Classify a stored link target (from a node's links field). */
export function classifyLinkTarget(raw: string): { kind: LinkTargetKind; target: string } {
  let t = raw.trim();
  if (/^https?:\/\//i.test(t)) return { kind: "url", target: t };
  if (/^node_[0-9a-fA-F-]{8,}$/.test(t)) return { kind: "node", target: t };
  const wiki = /^\[\[(.+)\]\]$/.exec(t);
  if (wiki) t = wiki[1].split("|")[0].trim();
  if (/^node_[0-9a-fA-F-]{8,}$/.test(t)) return { kind: "node", target: t };
  return { kind: "wiki", target: t };
}

/** Stored links use `target`; tolerate an older `url` field name. */
export function storedLinkTarget(l: { target?: string; url?: string }): string {
  return (l.target ?? l.url ?? "").trim();
}
