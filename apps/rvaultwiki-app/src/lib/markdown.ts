// Markdown helpers: rendering pages (with wiki links, secret placeholders and
// attachments), HTML → Markdown for "paste as Markdown", and editor snippets.
import { marked } from "marked";
import DOMPurify from "dompurify";
import type { LinkSpan } from "../types";

marked.setOptions({ gfm: true, breaks: true });

/** Only these URL schemes survive sanitising. */
const ALLOWED_URI = /^(?:https?:|mailto:|wiki:|wikinew:|wikishared:|secret:|attachment:|#)/i;

const SECRET_PLACEHOLDER = /\[\[secret:([0-9a-fA-F-]{36})\|([^\]\n]*)\]\]/g;

function escapeMdText(s: string): string {
  return s.replace(/([\\[\]])/g, "\\$1");
}

/**
 * A secret's label as it is written inside `[[secret:<id>|label]]`: no
 * brackets, pipes or line breaks, runs of spaces collapsed, at most 60
 * characters, `Secret` when nothing is left (the same rules as the Rust core).
 */
export function cleanSecretLabel(label: string): string {
  const cleaned = label.replace(/[[\]|\r\n\t]/g, " ").split(/\s+/).filter(Boolean).join(" ");
  return Array.from(cleaned).slice(0, 60).join("") || "Secret";
}

/** Page body with the label of `[[secret:<id>|…]]` `id` rewritten to `label`; null when nothing changes. */
export function relabelSecretRefs(body: string, id: string, label: string): string | null {
  const clean = cleanSecretLabel(label);
  let changed = false;
  const out = body.replace(/\[\[secret:([^|\]\n]+)(?:\|([^\]\n]*))?\]\]/g, (m, mid: string, old: string | undefined) => {
    if (mid.trim() !== id || old === clean) return m;
    changed = true;
    return `[[secret:${mid}|${clean}]]`;
  });
  return changed ? out : null;
}

/**
 * Rewrite the source so links become ordinary Markdown links with private
 * schemes the view knows how to handle:
 *
 * * auto-links / `[[Existing]]` → `[text](wiki:<id>)`
 * * `[[New Page]]`              → `[New Page](wikinew:New%20Page)`
 * * `[[secret:<id>|Label]]`     → `[🔒 Label](secret:<id>)` (Label = the secret's current label when known)
 * * `[name](attachment:<id>)`   → `[📎 name](attachment:<id>)`
 * * `![x](<attachment:…>)` keeps working (angle brackets are stripped)
 */
export function linkify(body: string, links: LinkSpan[], secretLabels: Record<string, string> = {}): string {
  const sorted = [...links].sort((a, b) => b.start_utf16 - a.start_utf16);
  let out = body;
  for (const l of sorted) {
    const text = out.slice(l.start_utf16, l.end_utf16);
    let label = text;
    if (l.explicit) {
      const inner = text.replace(/^\[\[/, "").replace(/\]\]$/, "");
      const bar = inner.indexOf("|");
      label = bar >= 0 ? inner.slice(bar + 1) || inner.slice(0, bar) : inner;
    }
    const href = l.resolved
      ? `wikishared:${links.indexOf(l)}` + (l.resolved.kind === "outline" ? ' "Outline"' : "")
      : l.page_id ? `wiki:${l.page_id}` : `wikinew:${encodeURIComponent(l.target)}`;
    out = `${out.slice(0, l.start_utf16)}[${escapeMdText(label)}](${href})${out.slice(l.end_utf16)}`;
  }
  out = out.replace(SECRET_PLACEHOLDER, (_m, id: string, label: string) => {
    const live = secretLabels[id] ?? secretLabels[id.toLowerCase()];
    return `[🔒 ${escapeMdText(live ? cleanSecretLabel(live) : label || "Secret")}](secret:${id})`;
  });
  out = out.replace(/\]\(<(attachment:[0-9a-fA-F-]{36})>\)/g, "]($1)");
  // A file link becomes a 📎 pill (images, `![…](attachment:…)`, stay pictures).
  out = out.replace(/(^|[^!])\[([^\]\n]*)\]\((attachment:[0-9a-fA-F-]{36})\)/g, (_m, pre: string, text: string, href: string) => `${pre}[📎 ${text || "Attachment"}](${href})`);
  return out;
}

/** Render a page body to sanitised HTML. */
export function renderMarkdown(body: string, links: LinkSpan[], secretLabels: Record<string, string> = {}): string {
  const html = marked.parse(linkify(body, links, secretLabels), { async: false }) as string;
  return DOMPurify.sanitize(html, {
    ALLOWED_URI_REGEXP: ALLOWED_URI,
    ADD_TAGS: ["details", "summary"],
    FORBID_TAGS: ["style", "form", "input", "button", "iframe", "object", "embed"],
    FORBID_ATTR: ["style"],
  });
}

// ------------------------------------------------------------------ HTML → Markdown

function inlineText(s: string): string {
  return s.replace(/\s+/g, " ");
}

function convertChildren(el: Node, ctx: Ctx): string {
  let out = "";
  el.childNodes.forEach((c) => {
    out += convertNode(c, ctx);
  });
  return out;
}

interface Ctx {
  listDepth: number;
  inPre: boolean;
}

function cellText(el: Element): string {
  return convertChildren(el, { listDepth: 0, inPre: false }).replace(/\n+/g, " ").replace(/\|/g, "\\|").trim();
}

function tableToMd(table: HTMLTableElement): string {
  const rows = Array.from(table.querySelectorAll("tr"));
  if (rows.length === 0) return "";
  const grid = rows.map((r) => Array.from(r.querySelectorAll("th,td")).map(cellText));
  const cols = Math.max(...grid.map((r) => r.length), 1);
  const norm = grid.map((r) => [...r, ...Array(cols - r.length).fill("")]);
  const line = (r: string[]) => `| ${r.join(" | ")} |`;
  const head = norm[0];
  const sep = Array(cols).fill("---");
  return `\n\n${[line(head), line(sep), ...norm.slice(1).map(line)].join("\n")}\n\n`;
}

function convertNode(n: Node, ctx: Ctx): string {
  if (n.nodeType === Node.TEXT_NODE) {
    const t = n.textContent ?? "";
    return ctx.inPre ? t : inlineText(t);
  }
  if (n.nodeType !== Node.ELEMENT_NODE) return "";
  const el = n as Element;
  const tag = el.tagName.toLowerCase();
  const kids = () => convertChildren(el, ctx);
  switch (tag) {
    case "script":
    case "style":
    case "head":
    case "title":
    case "meta":
    case "noscript":
      return "";
    case "h1":
    case "h2":
    case "h3":
    case "h4":
    case "h5":
    case "h6":
      return `\n\n${"#".repeat(Number(tag[1]))} ${kids().trim()}\n\n`;
    case "p":
    case "div":
    case "section":
    case "article":
      return `\n\n${kids().trim()}\n\n`;
    case "br":
      return "\n";
    case "hr":
      return "\n\n---\n\n";
    case "strong":
    case "b": {
      const t = kids().trim();
      return t ? `**${t}**` : "";
    }
    case "em":
    case "i": {
      const t = kids().trim();
      return t ? `*${t}*` : "";
    }
    case "s":
    case "del":
    case "strike": {
      const t = kids().trim();
      return t ? `~~${t}~~` : "";
    }
    case "code":
      if (ctx.inPre) return el.textContent ?? "";
      return `\`${(el.textContent ?? "").replace(/`/g, "\\`")}\``;
    case "pre": {
      const code = el.textContent ?? "";
      const fence = code.includes("```") ? "~~~~" : "```";
      return `\n\n${fence}\n${code.replace(/\n$/, "")}\n${fence}\n\n`;
    }
    case "a": {
      const href = el.getAttribute("href") ?? "";
      const t = kids().trim();
      if (!/^(https?:|mailto:)/i.test(href)) return t;
      return t && t !== href ? `[${t}](${href})` : `<${href}>`;
    }
    case "img": {
      const alt = el.getAttribute("alt") ?? "";
      return alt ? `[image: ${alt}]` : "";
    }
    case "blockquote":
      return `\n\n${kids()
        .trim()
        .split("\n")
        .map((l) => `> ${l}`)
        .join("\n")}\n\n`;
    case "ul":
    case "ol": {
      const items = Array.from(el.children).filter((c) => c.tagName.toLowerCase() === "li");
      const indent = "  ".repeat(ctx.listDepth);
      const lines = items.map((li, i) => {
        const marker = tag === "ol" ? `${i + 1}.` : "-";
        const body = convertChildren(li, { ...ctx, listDepth: ctx.listDepth + 1 })
          .replace(/\n{2,}/g, "\n")
          .trim();
        return `${indent}${marker} ${body}`;
      });
      return `${ctx.listDepth ? "\n" : "\n\n"}${lines.join("\n")}${ctx.listDepth ? "" : "\n\n"}`;
    }
    case "table":
      return tableToMd(el as HTMLTableElement);
    default:
      return kids();
  }
}

/** Convert clipboard HTML to Markdown (headings, lists, links, code, tables). */
export function htmlToMarkdown(html: string): string {
  const doc = new DOMParser().parseFromString(html, "text/html");
  const md = convertChildren(doc.body, { listDepth: 0, inPre: false });
  return md
    .replace(/[ \t]+\n/g, "\n")
    .replace(/\n{3,}/g, "\n\n")
    .trim();
}

// ------------------------------------------------------------------ snippets

export function tableSnippet(rows: number, cols: number): string {
  const r = Math.max(1, Math.min(rows, 50));
  const c = Math.max(1, Math.min(cols, 20));
  const head = `| ${Array.from({ length: c }, (_, i) => `Column ${i + 1}`).join(" | ")} |`;
  const sep = `| ${Array(c).fill("---").join(" | ")} |`;
  const body = Array.from({ length: r }, () => `| ${Array(c).fill("   ").join(" | ")} |`);
  return `\n${[head, sep, ...body].join("\n")}\n`;
}

/** The collapsible "Log / Text Dump" block. */
export function logDumpSnippet(content: string): string {
  const fence = content.includes("```") ? "~~~~" : "```";
  return `<details><summary>Log / Text Dump</summary>\n\n${fence}\n${content || "paste log here"}\n${fence}\n\n</details>`;
}
