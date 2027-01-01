import { forwardRef, useCallback, useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { AttachmentInfo, LinkSpan, SecretCandidate, SecretView } from "../types";
import { cleanSecretLabel, htmlToMarkdown } from "../lib/markdown";
import { createSmartPunctuationGuard } from "../lib/smartPunctuation";
import { isResolvedLink } from "../lib/outlineLinks";
import { EditorGeometry, type TextHit, type TextRow } from "../lib/editorGeometry";
import { domMap, rangeInMap } from "../lib/find";
import { hasMod, modKey } from "../hooks";
import { ContextMenu, type MenuItem } from "./ContextMenu";

/** A highlighted range in the text area (UTF-16 offsets). */
export interface EditorSelection {
  text: string;
  start: number;
  end: number;
}

export interface EditorHandle {
  /** Insert text at the cursor (replacing the selection), keeping undo. */
  insert: (text: string) => void;
  /**
   * Insert a `[[secret:…]]` reference (or attachment link) at the caret; when the
   * editor has had no caret yet (never focused, or just re-opened from Preview) the
   * text goes at the end of the page, so a reference is never lost.
   */
  insertReference: (text: string) => void;
  /** Currently selected text. */
  selection: () => string;
  focus: () => void;
  /** Replace the whole page text, keeping the editor's undo history. */
  replaceAll: (text: string) => void;
  /** The highlighted range, or `null` when nothing is selected. */
  selectionInfo: () => EditorSelection | null;
  /** Replace `[start, end)` with `text` if it still reads `expected`; keeps undo. */
  replaceRange: (start: number, end: number, expected: string, text: string) => boolean;
  /** The caret / selection in page-text offsets (also when nothing is selected). */
  caret: () => EditorSelection | null;
  /** DOM ranges in the drawn text for page-text ranges, used by Find. */
  findRanges: (ranges: { start: number; end: number }[]) => (Range | null)[];
}

export interface WikiLinkSuggestion {
  group: string;
  label: string;
  insert: string;
  kind?: "page" | "outline";
}

interface Props {
  value: string;
  onChange: (v: string) => void;
  links: LinkSpan[];
  candidates: SecretCandidate[];
  onOpenLink: (l: LinkSpan, newTab: boolean) => void;
  onOpenSecret: (secretId: string) => void;
  /** This page's secrets: a 🔒 pill always shows the secret's current label. */
  secrets?: SecretView[];
  /** This page's attachments (names for `[…](attachment:<id>)` pills with no text). */
  attachments?: AttachmentInfo[];
  /** A 📎 pill was clicked: show that attachment in the drawer. */
  onOpenAttachment?: (attachmentId: string) => void;
  /** Save an attachment to disk (pill context menu). */
  onSaveAttachment?: (attachmentId: string) => void;
  onOpenUrl: (url: string) => void;
  onPasteFiles: (files: File[]) => void;
  /** Files dropped onto the editor from outside the app (web view drop event). */
  onDropFiles?: (files: File[]) => void;
  onError: (msg: string) => void;
  /** Title of a page (for the "Never auto-link …" menu entry). */
  pageTitle: (id: string) => string | undefined;
  /** Stop an auto-linked word linking on this page. */
  onUnlinkWord: (word: string) => void;
  /** Never auto-link the target page anywhere. */
  onNeverAutolink: (pageId: string) => void;
  /** Move the highlighted text to the Secrets drawer. */
  onMoveSelection: (sel: EditorSelection) => void;
  /**
   * "Make Link": turn the text `[start, end)` into a link to a page named
   * `title` (creating that page if needed). `open` also opens it in a new tab.
   */
  onMakeLink: (title: string, start: number, end: number, open: boolean) => void;
  /** Outline ids changed by someone else since last opened: their links get a small dot. */
  changedOutlineIds?: Set<string>;
  /** Never auto-link a word anywhere in the vault (CamelCase WikiWords). */
  onNeverAutolinkWord: (word: string) => void;
  /** Mark a detected secret "not a secret" on this page. */
  onNotSecret?: (c: SecretCandidate) => void;
  /** Open the Secrets drawer on a detected secret's pre-filled review form. */
  onMoveCandidate?: (c: SecretCandidate) => void;
  /** Suggestions for `[[` wiki-link autocomplete (scoped to current vault + mounts on primary). */
  linkSuggestions?: WikiLinkSuggestion[];
  /** Scroll to and flash `[from, to)` (UTF-16 offsets); a new `nonce` re-runs it. */
  jump?: EditorJump | null;
  /** Called once a jump request has been carried out. */
  onJumpDone?: (nonce: number) => void;
}

/** A request to jump to a range in the editor (UTF-16 offsets). */
export interface EditorJump {
  from: number;
  to: number;
  nonce: number;
}

interface FlashRect {
  top: number;
  left: number;
  width: number;
  height: number;
}

/** How long the jump highlight stays on screen. */
const FLASH_MS = 1600;

/** Position of the text node (and offset in it) holding UTF-16 index `idx` inside `root`. */
function locate(root: HTMLElement, idx: number): { node: Text; offset: number } | null {
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  let pos = 0;
  let last: Text | null = null;
  for (let n = walker.nextNode(); n; n = walker.nextNode()) {
    const t = n as Text;
    if (idx <= pos + t.data.length) return { node: t, offset: idx - pos };
    pos += t.data.length;
    last = t;
  }
  return last ? { node: last, offset: last.data.length } : null;
}

type Action =
  | { kind: "link"; link: LinkSpan }
  | { kind: "secret"; id: string }
  | { kind: "attachment"; id: string }
  | { kind: "url"; url: string };

interface Segment {
  text: string;
  cls?: string;
  /** Present when clicking the segment follows something. */
  action?: Action;
  /** Index into `candidates` when this segment is a detected-secret highlight. */
  cand?: number;
}

const SECRET_CHIP_RE = /\[\[secret:([^|\]\n]+)(?:\|([^\]\n]*))?\]\]/g;

/**
 * Everything the editor folds into a pill: a `[[secret:<id>|Label]]` reference,
 * or an attachment link `[name](attachment:<id>)` / `![name](attachment:<id>)`.
 */
const FOLD_RE = /\[\[secret:([^|\]\n]+)(?:\|([^\]\n]*))?\]\]|(!?)\[([^\]\n]*)\]\(<?attachment:([0-9a-fA-F-]{36})>?\)/g;

/** Shown in place of a `[[secret:<id>|Label]]` reference. */
export const SECRET_CHIP_ICON = "🔒";
/** Shown in place of a file attachment link, and of an image attachment. */
export const ATTACHMENT_CHIP_ICON = "📎";
export const IMAGE_CHIP_ICON = "🖼";

/** The current names of this page's secrets and attachments, by id. */
export interface ChipNames {
  secrets?: Record<string, string>;
  attachments?: Record<string, string>;
}

/**
 * A reference (page-text offsets `s`..`e`) that the editor shows as a compact
 * pill such as `🔒 Label` or `📎 file.p12` (view offsets `ds`..`de`).
 */
interface Fold {
  s: number;
  e: number;
  ds: number;
  de: number;
  id: string;
  kind: "secret" | "attachment" | "link-open" | "link-close";
}

/** A resolved wiki link whose Markdown markers are hidden (page-text and view offsets). */
interface HiddenLink {
  s: number;
  e: number;
  ds: number;
  de: number;
}

/** What the text area shows: the page text with secret references folded into chips. */
export interface FoldedView {
  text: string;
  folds: Fold[];
  hiddenLinks?: HiddenLink[];
}

const isLinkMarker = (f: Fold) => f.kind === "link-open" || f.kind === "link-close";

/**
 * Fold every `[[secret:<id>|Label]]` in the page text into `🔒 Label` and every
 * attachment link into `📎 name`. A secret's pill shows its *current* label from
 * `names` (falling back to the label stored in the text, e.g. once the secret
 * is deleted); an attachment pill shows the link text, else the file's name.
 * The page text itself (what is saved and synced) never changes.
 */
export function foldSecrets(stored: string, names: ChipNames = {}): FoldedView {
  const folds: Fold[] = [];
  let text = "";
  let pos = 0;
  for (const m of stored.matchAll(FOLD_RE)) {
    const s = m.index ?? 0;
    const e = s + m[0].length;
    const norm = (v: string | undefined) => (v ?? "").replace(/\s+/g, " ").trim();
    let id: string;
    let kind: Fold["kind"];
    let icon: string;
    let label: string;
    if (m[5]) {
      id = m[5].toLowerCase();
      kind = "attachment";
      icon = m[3] ? IMAGE_CHIP_ICON : ATTACHMENT_CHIP_ICON;
      label = norm(m[4]) || names.attachments?.[id] || "Attachment";
    } else {
      id = m[1].trim();
      kind = "secret";
      icon = SECRET_CHIP_ICON;
      label = norm(names.secrets?.[id]) || norm(m[2]) || "Secret";
    }
    text += stored.slice(pos, s);
    const ds = text.length;
    text += `${icon}\u00a0${label}`;
    folds.push({ s, e, ds, de: text.length, id, kind });
    pos = e;
  }
  if (folds.length === 0) return { text: stored, folds };
  text += stored.slice(pos);
  return { text, folds };
}

/** Logical lines touched by a selection, as inclusive page-text offsets. */
export function activeLinkLines(stored: string, start: number, end: number): { start: number; end: number } {
  const a = Math.max(0, Math.min(start, stored.length));
  const b = Math.max(a, Math.min(end, stored.length));
  const lineStart = a === 0 ? 0 : stored.lastIndexOf("\n", a - 1) + 1;
  // Selecting whole lines ends just after a newline; the next line is not included.
  const probe = b > a && stored[b - 1] === "\n" ? b - 1 : b;
  const nl = stored.indexOf("\n", probe);
  return { start: lineStart, end: nl < 0 ? stored.length : nl };
}

/**
 * Hide the markers of resolved explicit wiki links, except on the lines holding
 * the caret or selection. Aliases show the same label as in Preview. Both the
 * textarea and its backdrop use this text, so the caret stays aligned.
 */
export function hideWikiLinks(
  stored: string,
  base: FoldedView,
  links: readonly LinkSpan[],
  active: { start: number; end: number } | null,
): FoldedView {
  const pieces: { s: number; e: number; text: string; id: string; kind: Fold["kind"] }[] = [];
  const chips = base.folds;
  let chip = 0;
  let lastEnd = 0;
  const chosen: { s: number; e: number; open: number; close: number }[] = [];
  const sorted = links.some((l, i) => i > 0 && links[i - 1].start_utf16 > l.start_utf16)
    ? [...links].sort((a, b) => a.start_utf16 - b.start_utf16)
    : links;

  for (const l of sorted) {
    if (!l.explicit || !isResolvedLink(l)) continue;
    const s = l.start_utf16;
    const e = l.end_utf16;
    if (s < lastEnd || s < 0 || e > stored.length || e - s < 5) continue;
    // The active lines show the original Markdown for editing.
    if (active && s >= active.start && s <= active.end) continue;
    const raw = stored.slice(s, e);
    if (!raw.startsWith("[[") || !raw.endsWith("]]")) continue;
    const inner = raw.slice(2, -2);
    if (/[\]\n]/.test(inner) || /^(secret:|attachment:)/i.test(inner)) continue;
    while (chip < chips.length && chips[chip].e <= s) chip += 1;
    if (chip < chips.length && chips[chip].s < e) continue;

    let open = s + 2;
    let close = e - 2;
    const bar = inner.indexOf("|");
    if (bar >= 0) {
      if (bar < inner.length - 1) open = s + 2 + bar + 1;
      else if (bar > 0) close = s + 2 + bar;
    }
    if (open >= close) continue;
    chosen.push({ s, e, open, close });
    lastEnd = e;
  }
  if (chosen.length === 0) return base;

  for (const f of chips) pieces.push({ s: f.s, e: f.e, text: base.text.slice(f.ds, f.de), id: f.id, kind: f.kind });
  for (const l of chosen) {
    pieces.push({ s: l.s, e: l.open, text: "", id: "", kind: "link-open" });
    pieces.push({ s: l.close, e: l.e, text: "", id: "", kind: "link-close" });
  }
  pieces.sort((a, b) => a.s - b.s);

  const folds: Fold[] = [];
  let text = "";
  let pos = 0;
  for (const p of pieces) {
    text += stored.slice(pos, p.s);
    const ds = text.length;
    text += p.text;
    folds.push({ s: p.s, e: p.e, ds, de: text.length, id: p.id, kind: p.kind });
    pos = p.e;
  }
  text += stored.slice(pos);
  const byStart = new Map(folds.map((f) => [f.s, f]));
  const hiddenLinks = chosen.map((l) => ({
    s: l.s,
    e: l.e,
    ds: byStart.get(l.s)!.ds,
    de: byStart.get(l.close)!.ds,
  }));
  return { text, folds, hiddenLinks };
}

/** Page-text offset → view offset. Inside a reference: its start or end. */
export function toView(v: FoldedView, i: number, bias: "start" | "end" = "end"): number {
  // Last fold starting before i.
  let lo = 0;
  let hi = v.folds.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (v.folds[mid].s < i) lo = mid + 1;
    else hi = mid;
  }
  if (lo === 0) return i;
  const f = v.folds[lo - 1];
  if (i < f.e) return bias === "start" ? f.ds : f.de;
  return i + f.de - f.e;
}

/**
 * View offset → page-text offset. Inside a chip: the reference's start or end.
 * At hidden link markers the caret sits outside the link (before its opening
 * or after its closing markers), unless `edge` asks for a specific side.
 */
export function toStored(
  v: FoldedView,
  d: number,
  bias: "start" | "end" = "end",
  edge: "outside" | "before" | "after" = "outside",
): number {
  // First fold that can still affect d.
  let lo = 0;
  let hi = v.folds.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    const f = v.folds[mid];
    const finished = isLinkMarker(f) ? f.ds < d : f.ds < d && f.de <= d;
    if (finished) lo = mid + 1;
    else hi = mid;
  }
  let delta = lo > 0 ? v.folds[lo - 1].e - v.folds[lo - 1].de : 0;
  for (let k = lo; k < v.folds.length; k += 1) {
    const f = v.folds[k];
    if (isLinkMarker(f) && d === f.ds) {
      const cross = edge === "after" || (edge === "outside" && f.kind === "link-close");
      if (!cross) return f.s;
      delta = f.e - f.de;
      continue;
    }
    if (d <= f.ds) break;
    if (d < f.de) return bias === "start" ? f.s : f.e;
    delta = f.e - f.de;
  }
  return d + delta;
}

/**
 * Page-text range for a view selection. Deleting or copying visible characters
 * keeps the hidden markers of a link unless the whole displayed link is included.
 */
export function viewRangeToStored(v: FoldedView, start: number, end: number): [number, number] {
  if (!v.hiddenLinks?.length) return [toStored(v, start, "start"), toStored(v, end, "end")];
  if (start === end) {
    const at = toStored(v, start, "end");
    return [at, at];
  }
  let from = toStored(v, start, "start", "after");
  let to = toStored(v, end, "end", "before");
  for (const l of v.hiddenLinks) {
    if (l.de > l.ds && start <= l.ds && end >= l.de) {
      from = Math.min(from, l.s);
      to = Math.max(to, l.e);
    }
  }
  return [from, to];
}

/**
 * Apply an edit made to the folded view (`prev` → `next`, caret now at
 * `caret`) to the page text `stored`. A chip is atomic: deleting any part of
 * it removes the whole reference, and typing inside one lands after it.
 */
export function applyViewEdit(stored: string, v: FoldedView, next: string, caret: number): { stored: string; caret: number } {
  const prev = v.text;
  // The text after the caret is usually untouched; fall back to a plain diff.
  let suffix = Math.max(0, Math.min(next.length - caret, prev.length));
  if (prev.slice(prev.length - suffix) !== next.slice(next.length - suffix)) {
    suffix = 0;
    const max = Math.min(prev.length, next.length);
    while (suffix < max && prev.charCodeAt(prev.length - 1 - suffix) === next.charCodeAt(next.length - 1 - suffix)) suffix += 1;
  }
  let prefix = 0;
  const maxPrefix = Math.min(prev.length - suffix, next.length - suffix);
  while (prefix < maxPrefix && prev.charCodeAt(prefix) === next.charCodeAt(prefix)) prefix += 1;
  const oldEnd = prev.length - suffix;
  const inserted = next.slice(prefix, next.length - suffix);
  let from: number;
  let to: number;
  if (prefix === oldEnd) {
    // Pure insertion: never inside a reference.
    from = to = toStored(v, prefix, "end");
  } else {
    [from, to] = viewRangeToStored(v, prefix, oldEnd);
  }
  return { stored: stored.slice(0, from) + inserted + stored.slice(to), caret: from + inserted.length };
}
const URL_RE = /https?:\/\/[^\s<>[\]"'`]+/g;

/** Longest phrase "Make Link" accepts. */
const MAX_LINK_TITLE = 120;

const isWordChar = (c: string | undefined) => !!c && /[\p{L}\p{N}_]/u.test(c);

/** The word around UTF-16 offset `idx` (the caret may sit just after it). */
export function wordAt(text: string, idx: number): { title: string; start: number; end: number } | null {
  let s = idx;
  let e = idx;
  if (!isWordChar(text[s]) && s > 0 && isWordChar(text[s - 1])) {
    s -= 1;
    e = s;
  }
  if (!isWordChar(text[s])) return null;
  while (s > 0 && isWordChar(text[s - 1])) s -= 1;
  while (e < text.length && isWordChar(text[e])) e += 1;
  return { title: text.slice(s, e), start: s, end: e };
}

/** A candidate's span in UTF-16 indices (falls back to converting the UTF-8 byte offsets). */
function candRange(body: string, c: SecretCandidate): [number, number] {
  if (typeof c.start_utf16 === "number" && typeof c.end_utf16 === "number") return [c.start_utf16, c.end_utf16];
  const enc = new TextEncoder();
  const dec = new TextDecoder();
  const bytes = enc.encode(body);
  return [dec.decode(bytes.slice(0, c.start)).length, dec.decode(bytes.slice(0, c.end)).length];
}

/** UTF-16 offset of the character under a mouse position, from the backdrop layer. */
function offsetAtPoint(root: HTMLElement, x: number, y: number): number | null {
  const doc = document as Document & {
    caretRangeFromPoint?: (x: number, y: number) => Range | null;
    caretPositionFromPoint?: (x: number, y: number) => { offsetNode: Node; offset: number } | null;
  };
  let node: Node | null = null;
  let off = 0;
  if (doc.caretRangeFromPoint) {
    const r = doc.caretRangeFromPoint(x, y);
    if (r) {
      node = r.startContainer;
      off = r.startOffset;
    }
  } else if (doc.caretPositionFromPoint) {
    const p = doc.caretPositionFromPoint(x, y);
    if (p) {
      node = p.offsetNode;
      off = p.offset;
    }
  }
  if (!node) return null;
  let target: Node = node;
  if (node.nodeType !== Node.TEXT_NODE) {
    // Element + child index: use the text inside/after that child.
    const child = node.childNodes[off] ?? node.childNodes[off - 1] ?? null;
    if (!child) return null;
    target = child;
    off = node.childNodes[off] ? 0 : (child.textContent ?? "").length;
  }
  if (!root.contains(target)) return null;
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  let pos = 0;
  for (let n = walker.nextNode(); n; n = walker.nextNode()) {
    if (n === target) return pos + (target.nodeType === Node.TEXT_NODE ? off : 0);
    pos += (n as Text).data.length;
  }
  return null;
}

/** Map a pointer hit in the displayed text to the character actually clicked. */
function hitToStored(v: FoldedView, hit: TextHit): number {
  if (hit.char < 0) return toStored(v, hit.offset, "end");
  if (hit.right) return toStored(v, hit.offset, "end", "before");
  return toStored(v, hit.offset, "start", "after");
}

/** The word under the pointer, without crossing hidden boundaries between links. */
function hitWord(v: FoldedView, hit: TextHit): { start: number; end: number } | null {
  const text = v.text;
  const at = hit.char;
  if (at < 0) return null;
  const barriers = new Set(v.folds.filter(isLinkMarker).map((f) => f.ds));
  const barrier = (d: number) => barriers.has(d);
  const word = (d: number) => isWordChar(text[d]);
  if (!word(at)) return null;
  let s = at;
  let e = at + 1;
  while (s > 0 && word(s - 1) && !barrier(s)) s -= 1;
  while (e < text.length && word(e) && !barrier(e)) e += 1;
  return { start: toStored(v, s, "start", "after"), end: toStored(v, e, "end", "before") };
}

/** Find secret chips and http(s) URLs in the (folded) view text. */
function inlineTargets(view: FoldedView): { s: number; e: number; cls: string; action: Action }[] {
  const text = view.text;
  const chips = view.folds.filter((f): f is Fold & { kind: "secret" | "attachment" } => f.kind === "secret" || f.kind === "attachment");
  const out: { s: number; e: number; cls: string; action: Action }[] = chips.map((f) => ({
    s: f.ds,
    e: f.de,
    cls: f.kind === "attachment" ? "hl-chip hl-attach" : "hl-chip",
    action: { kind: f.kind, id: f.id } as Action,
  }));
  for (const m of text.matchAll(SECRET_CHIP_RE)) {
    const s = m.index ?? 0;
    out.push({ s, e: s + m[0].length, cls: "hl-chip", action: { kind: "secret", id: m[1].trim() } });
  }
  for (const m of text.matchAll(URL_RE)) {
    let url = m[0].replace(/[.,;:!?\]]+$/, "");
    // Drop an unmatched closing paren (e.g. a Markdown link or "(see https://x)").
    while (url.endsWith(")") && url.split(")").length > url.split("(").length) url = url.slice(0, -1).replace(/[.,;:!?]+$/, "");
    const s = m.index ?? 0;
    if (url.length > 8) out.push({ s, e: s + url.length, cls: "hl-url", action: { kind: "url", url } });
  }
  return out;
}

/** Split the text into plain / link / chip / secret segments for the highlight layer. */
function segments(view: FoldedView, links: LinkSpan[], candidates: [number, number][]): Segment[] {
  const text = view.text;
  const marks: { s: number; e: number; cls: string; action?: Action; cand?: number }[] = [
    ...inlineTargets(view),
    ...links.map((l) => ({ s: l.start_utf16, e: l.end_utf16, cls: isResolvedLink(l) ? "hl-link" : "hl-newlink", action: { kind: "link", link: l } as Action })),
    ...candidates.map(([s, e], i) => ({ s, e, cls: "hl-secret", cand: i })),
  ]
    .filter((m) => m.e > m.s && m.e <= text.length)
    .sort((a, b) => a.s - b.s || b.e - b.s - (a.e - a.s));
  const out: Segment[] = [];
  let pos = 0;
  for (const m of marks) {
    if (m.s < pos) continue; // overlapping — keep the first
    if (m.s > pos) out.push({ text: text.slice(pos, m.s) });
    out.push({ text: text.slice(m.s, m.e), cls: m.cls, action: m.action, cand: m.cand });
    pos = m.e;
  }
  out.push({ text: text.slice(pos) + "\n" });
  return out;
}

/**
 * Monospace Markdown editor: a transparent textarea over a layer that draws
 * the text, colours links blue and flags detected secrets. Secret references
 * (`[[secret:<id>|Label]]` in the saved text) show as compact `🔒 Label`
 * chips, and attachment links (`[name](attachment:<id>)`) as `📎 name` chips;
 * clicking one opens that secret / attachment in the drawer. A plain click on a
 * link opens it in a new tab (Cmd/Ctrl-click: this tab; Option/Alt-click, or
 * arrowing into it, edits the link instead). Resolved wiki links hide their
 * brackets except on the lines containing the caret or selection. Paste is plain text;
 * Cmd/Ctrl+Shift+V converts HTML.
 */
export const Editor = forwardRef<EditorHandle, Props>(function Editor(props, ref) {
  const ta = useRef<HTMLTextAreaElement>(null);
  // Straight quotes and "--" stay as typed: undo the OS smart quotes / smart dashes.
  const smartPunctuation = useRef(createSmartPunctuationGuard()).current;
  const back = useRef<HTMLDivElement>(null);
  const htmlPasteNext = useRef(false);
  const downAt = useRef<{ x: number; y: number } | null>(null);
  const hoverFrame = useRef<number | null>(null);
  const flashTimer = useRef<number | null>(null);
  const handledJump = useRef(0);
  const [flash, setFlash] = useState<{ nonce: number; rects: FlashRect[] } | null>(null);
  const [menu, setMenu] = useState<{ x: number; y: number; items: MenuItem[] } | null>(null);
  const closeMenu = useCallback(() => setMenu(null), []);
  const [ac, setAc] = useState<{ start: number; end: number; query: string; idx: number } | null>(null);

  const acMatches = useMemo(() => {
    if (!ac || !props.linkSuggestions || props.linkSuggestions.length === 0) return [];
    const q = ac.query.toLowerCase();
    return props.linkSuggestions
      .filter((s) => !q || s.label.toLowerCase().includes(q) || s.insert.toLowerCase().includes(q) || s.group.toLowerCase().includes(q))
      .slice(0, 12);
  }, [ac, props.linkSuggestions]);

  const updateAutocomplete = (text: string, caretPos: number) => {
    if (!props.linkSuggestions || props.linkSuggestions.length === 0) {
      if (ac) setAc(null);
      return;
    }
    const before = text.slice(0, caretPos);
    const openIdx = before.lastIndexOf("[[");
    if (openIdx === -1) {
      if (ac) setAc(null);
      return;
    }
    const afterOpen = before.slice(openIdx + 2);
    if (afterOpen.includes("]]") || afterOpen.includes("\n") || afterOpen.startsWith("secret:")) {
      if (ac) setAc(null);
      return;
    }
    setAc({ start: openIdx, end: caretPos, query: afterOpen, idx: 0 });
  };

  const applyAutocomplete = (s: WikiLinkSuggestion) => {
    if (!ac) return;
    const inserted = `[[${s.insert}]]`;
    const nextText = view.text.slice(0, ac.start) + inserted + view.text.slice(ac.end);
    const nextCaret = ac.start + inserted.length;
    setAc(null);
    commitView(nextText, nextCaret);
    requestAnimationFrame(() => {
      ta.current?.focus();
      ta.current?.setSelectionRange(nextCaret, nextCaret);
    });
  };

  // The text area shows the page with `[[secret:…]]` references folded into
  // compact chips; every offset handed in or out is a page-text offset.
  const names = useMemo<ChipNames>(
    () => ({
      secrets: Object.fromEntries((props.secrets ?? []).map((s) => [s.id, cleanSecretLabel(s.label)])),
      attachments: Object.fromEntries((props.attachments ?? []).map((a) => [a.id.toLowerCase(), a.filename])),
    }),
    [props.secrets, props.attachments],
  );
  const namesRef = useRef(names);
  namesRef.current = names;
  const baseView = useMemo(() => foldSecrets(props.value, names), [props.value, names]);
  /** Active lines (page-text offsets); null before focus and after blur. */
  const [active, setActive] = useState<{ start: number; end: number } | null>(null);
  const activeRef = useRef(active);
  activeRef.current = active;
  const view = useMemo(() => hideWikiLinks(props.value, baseView, props.links, active), [props.value, baseView, props.links, active]);
  const viewRef = useRef(view);
  viewRef.current = view;
  const valueRef = useRef(props.value);
  valueRef.current = props.value;

  type Caret = { start: number; end: number; direction: "forward" | "backward" | "none" };
  /** Latest caret in page-text offsets, used to restore it when markers appear or disappear. */
  const knownCaret = useRef<{ caret: Caret; value: string; view: FoldedView; ds: number; de: number } | null>(null);
  /** Caret (page-text offsets) to restore after React rewrote the text area. */
  const pendingCaret = useRef<{ caret: Caret; input?: string; top: number; left: number; displayOnly: boolean } | null>(null);
  const composing = useRef(false);
  const mouseHeld = useRef(false);
  const pointerTimer = useRef<number | null>(null);

  const rememberCaret = (caret: Caret | null) => {
    const el = ta.current;
    knownCaret.current = caret && el
      ? { caret, value: valueRef.current, view: viewRef.current, ds: el.selectionStart, de: el.selectionEnd }
      : null;
  };

  const readCaret = (el: HTMLTextAreaElement): Caret => {
    const v = viewRef.current;
    const known = knownCaret.current;
    // Several page-text positions can coincide in the folded view. Keep the
    // exact one while the displayed selection has not moved.
    if (known && known.value === valueRef.current && known.view.text === v.text &&
        known.ds === el.selectionStart && known.de === el.selectionEnd &&
        ((known.caret.start === known.caret.end) === (el.selectionStart === el.selectionEnd))) {
      return { ...known.caret, direction: el.selectionDirection };
    }
    const [start, end] = viewRangeToStored(v, el.selectionStart, el.selectionEnd);
    return { start, end, direction: el.selectionDirection };
  };

  const setActiveFrom = (caret: Caret | null, text: string) => {
    const next = caret ? activeLinkLines(text, caret.start, caret.end) : null;
    const cur = activeRef.current;
    if (next === null ? cur === null : cur !== null && cur.start === next.start && cur.end === next.end) return false;
    activeRef.current = next;
    setActive(next);
    return true;
  };

  /** Show the markers on the lines now holding the caret or selection. */
  const syncCaret = (el: HTMLTextAreaElement) => {
    if (composing.current || mouseHeld.current || pendingCaret.current) return;
    if (el.value !== viewRef.current.text) return;
    const caret = readCaret(el);
    rememberCaret(caret);
    if (setActiveFrom(caret, valueRef.current)) {
      pendingCaret.current = { caret, top: el.scrollTop, left: el.scrollLeft, displayOnly: true };
    }
  };

  /** Apply what the text area now shows to the page text. */
  const commitView = (next: string, caret: number) => {
    cancelCorrection();
    const v = viewRef.current;
    const el = ta.current;
    const r = v.folds.length === 0 ? { stored: next, caret } : applyViewEdit(props.value, v, next, caret);
    const at: Caret = { start: r.caret, end: r.caret, direction: "none" };
    knownCaret.current = null;
    const activeChanged = setActiveFrom(at, r.stored);
    // When the result folds back to exactly what is shown, the caret stays put.
    pendingCaret.current = {
      caret: at,
      input: next,
      top: el?.scrollTop ?? 0,
      left: el?.scrollLeft ?? 0,
      displayOnly: false,
    };
    if (r.stored === props.value && !activeChanged) pendingCaret.current = null;
    props.onChange(r.stored);
  };

  const lastCaret = useRef(0);
  const lastRendered = useRef({ value: props.value, view });
  useLayoutEffect(() => {
    const el = ta.current;
    if (!el) return;
    const prev = lastRendered.current;
    lastRendered.current = { value: props.value, view };
    let p = pendingCaret.current;
    pendingCaret.current = null;

    // Links can arrive after a scan and change the display without an edit.
    if (!p && prev.value === props.value && prev.view.text !== view.text && knownCaret.current) {
      p = { caret: knownCaret.current.caret, top: el.scrollTop, left: el.scrollLeft, displayOnly: true };
    }

    // The parent replaced the page or its text.
    if (!p && prev.value !== props.value) {
      knownCaret.current = null;
      if (document.activeElement === el) {
        const caret = readCaret(el);
        rememberCaret(caret);
        setActiveFrom(caret, props.value);
      } else {
        setActiveFrom(null, props.value);
      }
      return;
    }
    if (!p) {
      // Async scan: keep the remembered caret valid for the new view.
      if (prev.view !== view && knownCaret.current && prev.view.text === view.text) {
        knownCaret.current = { ...knownCaret.current, view };
      }
      return;
    }
    if (el.value !== view.text) return;

    if (!(p.input !== undefined && p.input === view.text)) {
      const len = props.value.length;
      const st = Math.min(p.caret.start, len);
      const en = Math.min(p.caret.end, len);
      const s = toView(view, st, st === en ? "end" : "start");
      const e = st === en ? s : toView(view, en, "end");
      if (el.selectionStart !== s || el.selectionEnd !== e || (s !== e && el.selectionDirection !== p.caret.direction)) {
        el.setSelectionRange(s, e, p.caret.direction);
      }
      if (p.displayOnly && !composing.current) {
        if (el.scrollTop !== p.top) el.scrollTop = p.top;
        if (el.scrollLeft !== p.left) el.scrollLeft = p.left;
      }
      if (back.current) {
        back.current.scrollTop = el.scrollTop;
        back.current.scrollLeft = el.scrollLeft;
      }
    }
    lastCaret.current = el.selectionStart;
    if (p.input !== undefined && p.input === view.text) {
      knownCaret.current = null;
      rememberCaret(readCaret(el));
    } else {
      rememberCaret(p.caret);
    }
  });

  type WordRange = { start: number; end: number };
  interface PointerGesture {
    id: number;
    touch: boolean;
    x: number;
    y: number;
    lastX: number;
    lastY: number;
    time: number;
    value: string;
    view: FoldedView;
    hit: TextHit;
    anchor: number;
    count: number;
    shift: boolean;
    moved: boolean;
    word: WordRange | null;
    line: WordRange | null;
    cancelled: boolean;
    mayDragText: boolean;
  }
  const gesture = useRef<PointerGesture | null>(null);
  const previousPress = useRef<PointerGesture | null>(null);
  /** iOS may focus the text area after the touch has ended. */
  const pendingTouch = useRef<PointerGesture | null>(null);
  const pendingTouchTimer = useRef<number | null>(null);
  const correctionFrame = useRef<number | null>(null);
  const vertical = useRef<{
    goal: number;
    start: number;
    end: number;
    direction: Caret["direction"];
    value: string;
    wrappedEnd: boolean;
  } | null>(null);

  const cancelCorrection = () => {
    if (correctionFrame.current !== null) {
      window.cancelAnimationFrame(correctionFrame.current);
      correctionFrame.current = null;
    }
  };

  const hasWikiLinks = () => props.links.some((l) => l.explicit && isResolvedLink(l));

  const geometry = (): EditorGeometry | null => {
    const root = back.current;
    const el = ta.current;
    if (!root || !el || el.value !== viewRef.current.text) return null;
    if (root.scrollTop !== el.scrollTop) root.scrollTop = el.scrollTop;
    if (root.scrollLeft !== el.scrollLeft) root.scrollLeft = el.scrollLeft;
    return new EditorGeometry(root, viewRef.current.text);
  };

  /** Restore a page-text selection without changing the text or its undo history. */
  const writeCaret = (el: HTMLTextAreaElement, caret: Caret, repaint = false) => {
    const v = viewRef.current;
    if (composing.current || el.value !== v.text) return;
    const len = valueRef.current.length;
    const st = Math.max(0, Math.min(caret.start, len));
    const en = Math.max(st, Math.min(caret.end, len));
    const a = toView(v, st, st === en ? "end" : "start");
    const b = st === en ? a : toView(v, en, "end");
    const top = el.scrollTop;
    const left = el.scrollLeft;
    // WebKit can retain the highlight painted before the markers were revealed.
    if (repaint && a !== b && a === el.selectionStart && b === el.selectionEnd) {
      el.setSelectionRange(a, a);
    }
    if (repaint || el.selectionStart !== a || el.selectionEnd !== b ||
        (a !== b && el.selectionDirection !== caret.direction)) {
      el.setSelectionRange(a, b, caret.direction);
    }
    if (el.scrollTop !== top) el.scrollTop = top;
    if (el.scrollLeft !== left) el.scrollLeft = left;
    if (back.current) {
      back.current.scrollTop = el.scrollTop;
      back.current.scrollLeft = el.scrollLeft;
    }
    lastCaret.current = a;
    knownCaret.current = null;
    rememberCaret(caret);
  };

  const ensureCaretVisible = (el: HTMLTextAreaElement, focus: number) => {
    const g = geometry();
    if (!g) return;
    const d = toView(viewRef.current, focus, "end");
    const row = g.rowAt(d);
    const top = g.originY + row.row * g.lineHeight;
    const rect = el.getBoundingClientRect();
    const upper = rect.top + el.clientTop;
    const lower = upper + el.clientHeight;
    if (top < upper) el.scrollTop -= upper - top;
    else if (top + g.lineHeight > lower) el.scrollTop += top + g.lineHeight - lower;
    g.root.scrollTop = el.scrollTop;
  };

  const placeCaret = (caret: Caret, repaint = false, keyboard = false) => {
    const el = ta.current;
    if (!el || composing.current || el.value !== viewRef.current.text) return;
    cancelCorrection();
    writeCaret(el, caret, repaint);
    if (setActiveFrom(caret, valueRef.current) || pendingCaret.current) {
      pendingCaret.current = {
        caret,
        top: el.scrollTop,
        left: el.scrollLeft,
        displayOnly: true,
      };
    }
    const value = valueRef.current;
    correctionFrame.current = window.requestAnimationFrame(() => {
      correctionFrame.current = null;
      if (ta.current !== el || document.activeElement !== el || composing.current ||
          gesture.current || valueRef.current !== value || el.value !== viewRef.current.text) return;
      writeCaret(el, caret, repaint);
      if (keyboard) ensureCaretVisible(el, caret.direction === "backward" ? caret.start : caret.end);
    });
  };

  /** Extend a selection from a page-text anchor to a displayed hit. */
  const extendCaret = (anchor: number, hit: TextHit, v: FoldedView): Caret => {
    const focus = hitToStored(v, hit);
    const a = toView(v, anchor, "end");
    const b = hit.offset;
    if (anchor === focus) return { start: anchor, end: anchor, direction: "forward" };
    let start = Math.min(anchor, focus);
    let end = Math.max(anchor, focus);
    if (a !== b) {
      // Include both markers when the selection covers a complete displayed link.
      for (const l of v.hiddenLinks ?? []) {
        if (Math.min(a, b) <= l.ds && Math.max(a, b) >= l.de) {
          start = Math.min(start, l.s);
          end = Math.max(end, l.e);
        }
      }
    }
    const backward = focus < anchor;
    return { start, end, direction: backward ? "backward" : "forward" };
  };

  const beginPointer = (e: React.PointerEvent<HTMLTextAreaElement>) => {
    cancelCorrection();
    vertical.current = null;
    if (!e.isPrimary) return;
    if (pendingTouch.current) {
      if (document.activeElement === e.currentTarget) completePendingTouch();
      else {
        pendingTouch.current = null;
        mouseHeld.current = false;
      }
    }
    if (gesture.current) finishPointer();

    const el = e.currentTarget;
    const touch = e.pointerType !== "mouse";
    if (!touch && e.button !== 0) return;

    if (pointerTimer.current !== null) {
      window.clearTimeout(pointerTimer.current);
      pointerTimer.current = null;
    }
    if (!touch || hasWikiLinks()) mouseHeld.current = true;

    if (composing.current || !hasWikiLinks()) {
      previousPress.current = null;
      return;
    }
    // Scrollbar presses do not select text.
    const rect = el.getBoundingClientRect();
    if (!touch && (e.clientX >= rect.left + el.clientLeft + el.clientWidth ||
        e.clientY >= rect.top + el.clientTop + el.clientHeight)) {
      previousPress.current = null;
      return;
    }
    const g = geometry();
    if (!g) return;
    const v = viewRef.current;
    const hit = g.hit(e.clientX, e.clientY);
    const at = hitToStored(v, hit);
    const now = Date.now();
    const prev = previousPress.current;
    const repeated = !!prev && prev.value === valueRef.current && prev.touch === touch &&
      now - prev.time < 500 && Math.hypot(e.clientX - prev.x, e.clientY - prev.y) <= (touch ? 12 : 5);

    const initial = readCaret(el);
    const initialAnchor = initial.direction === "backward" ? initial.end : initial.start;
    const count = repeated && prev && !e.shiftKey ? Math.min(3, prev.count + 1) : 1;
    let anchor = at;
    if (e.shiftKey && document.activeElement === el) anchor = initialAnchor;

    const line = activeLinkLines(valueRef.current, at, at);
    let word = hitWord(v, hit);
    let tripleLine: WordRange = {
      start: line.start,
      end: line.end < valueRef.current.length ? line.end + 1 : line.end,
    };
    if (count > 1 && prev) {
      word = prev.word;
      tripleLine = prev.line ?? tripleLine;
    }

    const mayDragText = !e.shiftKey && el.selectionStart !== el.selectionEnd &&
      hit.offset >= el.selectionStart && hit.offset < el.selectionEnd;

    gesture.current = {
      id: e.pointerId,
      touch,
      x: e.clientX,
      y: e.clientY,
      lastX: e.clientX,
      lastY: e.clientY,
      time: now,
      value: valueRef.current,
      view: v,
      hit,
      anchor,
      count,
      shift: e.shiftKey,
      moved: false,
      word,
      line: tripleLine,
      cancelled: false,
      mayDragText,
    };
  };

  const finishPointer = () => {
    const el = ta.current;
    const press = gesture.current;
    gesture.current = null;
    if (pointerTimer.current !== null) {
      window.clearTimeout(pointerTimer.current);
      pointerTimer.current = null;
    }
    mouseHeld.current = false;
    if (press) previousPress.current = press.cancelled ? null : press;
    if (!el || document.activeElement !== el) {
      if (el && press?.touch && !press.cancelled && !press.moved && !composing.current) {
        pendingTouch.current = press;
        mouseHeld.current = true;
        if (pendingTouchTimer.current !== null) window.clearTimeout(pendingTouchTimer.current);
        pendingTouchTimer.current = window.setTimeout(() => {
          pendingTouchTimer.current = null;
          if (pendingTouch.current) {
            pendingTouch.current = null;
            mouseHeld.current = false;
            if (document.activeElement === el) pointerHandlers.current.sync(el);
          }
        }, 700);
      }
      return;
    }
    if (!press || press.cancelled || composing.current || press.value !== valueRef.current ||
        el.value !== viewRef.current.text) {
      syncCaret(el);
      return;
    }

    const v = viewRef.current;
    // iOS long presses select a word natively; retain that selection if the
    // displayed text is still the one in which the selection was made.
    if (press.touch && Date.now() - press.time >= 500 && el.selectionStart !== el.selectionEnd) {
      previousPress.current = null;
      syncCaret(el);
      return;
    }
    if (press.touch && press.moved) {
      previousPress.current = null;
      syncCaret(el);
      return;
    }

    const sameView = press.view.text === v.text;
    let caret: Caret | null = null;
    let repaint = false;

    if (press.count === 2 && !press.shift && press.word) {
      if (!press.moved || press.touch) {
        caret = { ...press.word, direction: "forward" };
        repaint = true;
      } else {
        const g = geometry();
        if (g) {
          const hit = g.hit(press.lastX, press.lastY);
          const w = hitWord(v, hit);
          const at = hitToStored(v, hit);
          caret = at < press.word.start
            ? { start: w?.start ?? at, end: press.word.end, direction: "backward" }
            : { start: press.word.start, end: Math.max(press.word.end, w?.end ?? at), direction: "forward" };
          repaint = true;
        }
      }
    } else if (press.count === 3 && !press.shift && press.line && (!press.moved || press.touch)) {
      caret = { ...press.line, direction: "forward" };
      repaint = true;
    } else if (press.count > 1 && !press.shift) {
      syncCaret(el);
      return;
    } else if (press.shift) {
      const g = geometry();
      const hit = g ? g.hit(press.lastX, press.lastY) : press.hit;
      caret = extendCaret(press.anchor, hit, g ? v : press.view);
    } else if (press.moved) {
      if (press.mayDragText) {
        // Native dragging of selected text is left to the browser.
        syncCaret(el);
        return;
      }
      const g = geometry();
      const hit = g ? g.hit(press.lastX, press.lastY) : press.hit;
      caret = extendCaret(press.anchor, hit, g ? v : press.view);
    } else {
      caret = { start: press.anchor, end: press.anchor, direction: "forward" };
    }

    if (!caret) {
      if (press.count === 1) previousLayoutChanged.current = false;
      syncCaret(el);
      return;
    }

    // On an already active line, preserve native selections such as selecting
    // punctuation. Only override the native result when the displayed text
    // changes or the pointer started on a folded line.
    const next = activeLinkLines(valueRef.current, caret.start, caret.end);
    const cur = activeRef.current;
    const changesLines = !cur || cur.start !== next.start || cur.end !== next.end;
    const touchedFoldedLine =
      !!press.view.hiddenLinks?.some((l) => l.s >= press.line!.start && l.s <= press.line!.end);
    if (sameView && !changesLines && !touchedFoldedLine &&
        !(press.count > 1 && previousLayoutChanged.current)) {
      // Leave the browser's own selection alone when nothing needs revealing.
      previousLayoutChanged.current = false;
      syncCaret(el);
      return;
    }
    previousLayoutChanged.current = changesLines || touchedFoldedLine || (press.count > 1 && previousLayoutChanged.current);
    placeCaret(caret, repaint);
  };

  const previousLayoutChanged = useRef(false);

  const completePendingTouch = () => {
    const press = pendingTouch.current;
    if (!press) return false;
    pendingTouch.current = null;
    if (pendingTouchTimer.current !== null) window.clearTimeout(pendingTouchTimer.current);
    pendingTouchTimer.current = null;
    gesture.current = press;
    finishPointer();
    return true;
  };

  // Store the clicked word before the browser changes the selection.
  const pointerMouseDown = (e: React.MouseEvent<HTMLTextAreaElement>) => {
    downAt.current = { x: e.clientX, y: e.clientY };
    const press = gesture.current;
    if (!press || e.button !== 0) return;
    if (!press.touch && e.detail > 0) {
      const prev = previousPress.current;
      if (e.detail === 1) press.count = 1;
      else if (prev && prev.value === press.value && Math.hypot(press.x - prev.x, press.y - prev.y) <= 8) {
        press.count = Math.min(3, e.detail);
        press.word = prev.word;
        press.line = prev.line;
      }
    }
    if (e.shiftKey && !press.shift) {
      press.shift = true;
    }
  };

  const pointerHandlers = useRef({
    finish: finishPointer,
    sync: syncCaret,
    cancel: cancelCorrection,
    completeTouch: completePendingTouch,
    move: (_e: PointerEvent) => {},
    up: (_e: PointerEvent) => {},
  });
  pointerHandlers.current = {
    finish: finishPointer,
    sync: syncCaret,
    cancel: cancelCorrection,
    completeTouch: completePendingTouch,
    move: (e: PointerEvent) => {
      const press = gesture.current;
      if (!press || e.pointerId !== press.id) return;
      press.lastX = e.clientX;
      press.lastY = e.clientY;
      if (Math.hypot(e.clientX - press.x, e.clientY - press.y) > (press.touch ? 10 : 4)) press.moved = true;
    },
    up: (e: PointerEvent) => {
      const press = gesture.current;
      if (press && e.pointerId === press.id) {
        if (e.type === "pointercancel") press.cancelled = true;
        else {
          press.lastX = e.clientX;
          press.lastY = e.clientY;
          if (Math.hypot(e.clientX - press.x, e.clientY - press.y) > (press.touch ? 10 : 4)) press.moved = true;
        }
      }
    },
  };

  // selectionchange also covers touch selection handles on iOS.
  useEffect(() => {
    const el = ta.current;
    if (!el) return;
    const selectionChanged = () => {
      if (document.activeElement === el) pointerHandlers.current.sync(el);
    };
    const move = (e: PointerEvent) => pointerHandlers.current.move(e);
    const release = (e: PointerEvent) => {
      if (!mouseHeld.current) return;
      pointerHandlers.current.up(e);
      // Let click (and the browser's double-click selection) use the layout
      // that was under the pointer before revealing or hiding markers.
      if (pointerTimer.current !== null) window.clearTimeout(pointerTimer.current);
      pointerTimer.current = window.setTimeout(() => {
        pointerTimer.current = null;
        pointerHandlers.current.finish();
      }, 0);
    };
    const beforeInput = () => {
      pointerHandlers.current.cancel();
      vertical.current = null;
    };
    document.addEventListener("selectionchange", selectionChanged);
    window.addEventListener("pointermove", move, true);
    window.addEventListener("pointerup", release, true);
    window.addEventListener("pointercancel", release, true);
    el.addEventListener("beforeinput", beforeInput);
    return () => {
      document.removeEventListener("selectionchange", selectionChanged);
      window.removeEventListener("pointermove", move, true);
      window.removeEventListener("pointerup", release, true);
      window.removeEventListener("pointercancel", release, true);
      el.removeEventListener("beforeinput", beforeInput);
      if (pointerTimer.current !== null) window.clearTimeout(pointerTimer.current);
      if (correctionFrame.current !== null) window.cancelAnimationFrame(correctionFrame.current);
      if (pendingTouchTimer.current !== null) window.clearTimeout(pendingTouchTimer.current);
      pendingTouchTimer.current = null;
      pendingTouch.current = null;
      pointerTimer.current = null;
      correctionFrame.current = null;
      gesture.current = null;
      mouseHeld.current = false;
    };
  }, []);

  /** Page-text range for a view range. */
  const storedRange = (s: number, e: number): [number, number] => viewRangeToStored(viewRef.current, s, e);

  const insert = (text: string) => {
    const el = ta.current;
    if (!el) return;
    el.focus();
    // execCommand keeps the browser's undo stack; fall back to manual splice.
    if (!smartPunctuation.withoutGuard(() => document.execCommand("insertText", false, text))) {
      const { selectionStart: s, selectionEnd: e, value } = el;
      const next = value.slice(0, s) + text + value.slice(e);
      commitView(next, s + text.length);
    }
  };

  const hadCaret = useRef(false);

  useImperativeHandle(ref, () => ({
    insert,
    insertReference: (text: string) => {
      const el = ta.current;
      if (!el) return;
      let t = text;
      if (!hadCaret.current) {
        const end = el.value.length;
        el.setSelectionRange(end, end);
        if (end > 0 && !el.value.endsWith("\n")) t = "\n" + text;
      }
      insert(t);
    },
    selection: () => {
      const el = ta.current;
      if (!el) return "";
      const [s, e] = storedRange(el.selectionStart, el.selectionEnd);
      return props.value.slice(s, e);
    },
    focus: () => ta.current?.focus(),
    selectionInfo: () => {
      const el = ta.current;
      if (!el || el.selectionStart === el.selectionEnd) return null;
      const [s, e] = storedRange(el.selectionStart, el.selectionEnd);
      return { text: props.value.slice(s, e), start: s, end: e };
    },
    caret: () => {
      const el = ta.current;
      if (!el) return null;
      const [s, e] = storedRange(el.selectionStart, el.selectionEnd);
      return { text: props.value.slice(s, e), start: s, end: e };
    },
    findRanges: (ranges: { start: number; end: number }[]) => {
      const root = back.current;
      if (!root) return ranges.map(() => null);
      const v = viewRef.current;
      const map = domMap(root);
      return ranges.map((r) => {
        let a = toView(v, r.start, "start");
        let b = toView(v, r.end, "end");
        if (b <= a) {
          const link = v.hiddenLinks?.find((l) => r.start < l.e && r.end > l.s);
          if (link) {
            a = link.ds;
            b = link.de;
          }
        }
        return rangeInMap(map, a, b);
      });
    },
    replaceRange: (start: number, end: number, expected: string, text: string) => {
      const el = ta.current;
      if (!el || props.value.slice(start, end) !== expected) return false;
      el.focus();
      const v = viewRef.current;
      el.setSelectionRange(toView(v, start, "start"), toView(v, end, "end"));
      insert(text);
      return true;
    },
    replaceAll: (text: string) => {
      const el = ta.current;
      if (!el) return;
      el.focus();
      el.select();
      if (!smartPunctuation.withoutGuard(() => document.execCommand("insertText", false, text))) props.onChange(text);
      el.setSelectionRange(0, 0);
      el.scrollTop = 0;
    },
  }));


  // Jump requests from the Secrets drawer: select the range, centre it in the
  // editor and flash a warm highlight over it.
  const jump = props.jump ?? null;
  const onJumpDone = props.onJumpDone;
  useLayoutEffect(() => {
    const el = ta.current;
    const root = back.current;
    if (!jump || !el || !root || handledJump.current === jump.nonce) return;
    handledJump.current = jump.nonce;
    const len = el.value.length;
    const v = viewRef.current;
    const from = Math.max(0, Math.min(toView(v, jump.from, "start"), len));
    const to = Math.max(from, Math.min(toView(v, jump.to, "end"), len));
    el.setSelectionRange(from, to);
    const jumpCaret: Caret = { start: jump.from, end: jump.to, direction: "forward" };
    knownCaret.current = null;
    rememberCaret(jumpCaret);
    if (jump.from !== jump.to && document.activeElement === el && setActiveFrom(jumpCaret, props.value)) {
      pendingCaret.current = { caret: jumpCaret, top: el.scrollTop, left: el.scrollLeft, displayOnly: true };
    }

    // Measure on the backdrop layer, which lays the text out exactly like the textarea.
    let rects: FlashRect[] = [];
    const a = locate(root, from);
    const b = locate(root, to);
    if (a && b) {
      const range = document.createRange();
      try {
        range.setStart(a.node, a.offset);
        range.setEnd(b.node, b.offset);
        if (range.collapsed) {
          // Empty range: use the neighbouring character so there is something to show.
          if (b.offset < b.node.data.length) range.setEnd(b.node, b.offset + 1);
          else if (a.offset > 0) range.setStart(a.node, a.offset - 1);
        }
        const origin = root.getBoundingClientRect();
        rects = Array.from(range.getClientRects())
          .filter((r) => r.width > 0 || r.height > 0)
          .map((r) => ({
            top: r.top - origin.top - root.clientTop + root.scrollTop,
            left: r.left - origin.left - root.clientLeft + root.scrollLeft,
            width: Math.max(r.width, 2),
            height: r.height,
          }));
      } catch {
        rects = [];
      }
    }

    let target: number;
    if (rects.length > 0) {
      const top = Math.min(...rects.map((r) => r.top));
      const bottom = Math.max(...rects.map((r) => r.top + r.height));
      target = (top + bottom) / 2 - el.clientHeight / 2;
    } else {
      // Fallback: count lines (exact only when lines don't wrap).
      const line = el.value.slice(0, from).split("\n").length - 1;
      const lh = parseFloat(getComputedStyle(el).lineHeight) || 20;
      target = el.clientTop + 14 + line * lh - el.clientHeight / 2;
    }
    const max = Math.max(0, el.scrollHeight - el.clientHeight);
    const reduceMotion = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches ?? false;
    el.scrollTo({ top: Math.max(0, Math.min(target, max)), behavior: reduceMotion ? "auto" : "smooth" });
    root.scrollTop = el.scrollTop;

    setFlash(rects.length > 0 ? { nonce: jump.nonce, rects } : null);
    if (flashTimer.current !== null) window.clearTimeout(flashTimer.current);
    flashTimer.current = window.setTimeout(() => {
      flashTimer.current = null;
      setFlash(null);
    }, FLASH_MS);
    onJumpDone?.(jump.nonce);
  }, [jump, onJumpDone]);

  useEffect(
    () => () => {
      if (flashTimer.current !== null) window.clearTimeout(flashTimer.current);
    },
    [],
  );

  // Links and detections arrive in page-text offsets; the layer draws the view.
  const vLinks = useMemo(
    () =>
      view.folds.length === 0
        ? props.links
        : props.links.map((l) => ({ ...l, start_utf16: toView(view, l.start_utf16, "start"), end_utf16: toView(view, l.end_utf16, "end") })),
    [view, props.links],
  );
  const vCands = useMemo(
    () =>
      props.candidates.map((c): [number, number] => {
        const [s, e] = candRange(props.value, c);
        return [toView(view, s, "start"), toView(view, e, "end")];
      }),
    [view, props.value, props.candidates],
  );
  const segs = useMemo(() => segments(view, vLinks, vCands), [view, vLinks, vCands]);

  // The textarea can show a classic (non-overlay) scrollbar that narrows its
  // text column; the highlight layer has none. Give the layer the same
  // right-hand gutter so both wrap every line at exactly the same column.
  const syncGutter = useCallback(() => {
    const t = ta.current;
    const b = back.current;
    if (!t || !b) return;
    const w = Math.max(0, t.offsetWidth - t.clientWidth);
    if (b.style.getPropertyValue("--sbw") !== `${w}px`) b.style.setProperty("--sbw", `${w}px`);
  }, []);
  useLayoutEffect(() => {
    syncGutter();
  }, [props.value, syncGutter]);
  useEffect(() => {
    const t = ta.current;
    if (!t || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(syncGutter);
    ro.observe(t);
    return () => ro.disconnect();
  }, [syncGutter]);

  // Native listener: it must see the real InputEvent (inputType, target ranges)
  // before the text changes, and run before React's own handlers.
  useEffect(() => {
    const el = ta.current;
    if (!el) return;
    el.addEventListener("beforeinput", smartPunctuation.onBeforeInput);
    return () => el.removeEventListener("beforeinput", smartPunctuation.onBeforeInput);
  }, [smartPunctuation]);

  const syncScroll = () => {
    if (ta.current && back.current) {
      back.current.scrollTop = ta.current.scrollTop;
      back.current.scrollLeft = ta.current.scrollLeft;
    }
  };

  // iOS can move the text area's scroll position on its own (rotation, the
  // keyboard opening, revealing the caret) without always firing a scroll event
  // the backdrop hears. Re-sync the backdrop, re-measure the scrollbar gutter and
  // drop cached glyph positions whenever the viewport changes, then keep the
  // caret line in view.
  useEffect(() => {
    let frame = 0;
    const realign = () => {
      window.cancelAnimationFrame(frame);
      frame = window.requestAnimationFrame(() => {
        const el = ta.current;
        if (!el) return;
        syncScroll();
        syncGutter();
        if (document.activeElement === el) {
          ensureCaretVisible(el, el.selectionDirection === "backward" ? el.selectionStart : el.selectionEnd);
          syncScroll();
        }
      });
    };
    const later = () => {
      realign();
      window.setTimeout(realign, 300);
    };
    window.addEventListener("resize", later);
    window.addEventListener("orientationchange", later);
    window.addEventListener("rvw-keyboard", later);
    window.visualViewport?.addEventListener("resize", later);
    return () => {
      window.cancelAnimationFrame(frame);
      window.removeEventListener("resize", later);
      window.removeEventListener("orientationchange", later);
      window.removeEventListener("rvw-keyboard", later);
      window.visualViewport?.removeEventListener("resize", later);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [syncGutter]);

  const onKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (!["Shift", "Control", "Alt", "Meta"].includes(e.key)) {
      cancelCorrection();
      if (gesture.current && pointerTimer.current !== null) finishPointer();
      else {
        gesture.current = null;
        mouseHeld.current = false;
      }
      previousPress.current = null;
      if (e.key !== "ArrowUp" && e.key !== "ArrowDown") vertical.current = null;
    }
    if (ac && acMatches.length > 0) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setAc({ ...ac, idx: (ac.idx + 1) % acMatches.length });
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setAc({ ...ac, idx: (ac.idx - 1 + acMatches.length) % acMatches.length });
        return;
      }
      if (e.key === "Enter" || e.key === "Tab") {
        e.preventDefault();
        applyAutocomplete(acMatches[ac.idx] ?? acMatches[0]);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        setAc(null);
        return;
      }
    }
    if (moveVertical(e)) return;
    if (hasMod(e) && e.shiftKey && e.key.toLowerCase() === "v") {
      htmlPasteNext.current = true;
      window.setTimeout(() => (htmlPasteNext.current = false), 800);
      return;
    }
    if (hasMod(e) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "l") {
      e.preventDefault();
      const el = e.currentTarget;
      const t = selectionOrWord(el, el.selectionStart, el.selectionEnd);
      if (t && !overlapsLink(t.start, t.end)) props.onMakeLink(t.title, ...storedRange(t.start, t.end), false);
      else props.onError("Select a word or short phrase to make a link.");
      return;
    }
    if (e.key === "Tab" && !e.shiftKey && !hasMod(e)) {
      e.preventDefault();
      insert("  ");
    }
  };

  /**
   * Move vertically by the logical column: the width of the characters that
   * remain visible when wiki-link markers are hidden. Consecutive moves keep
   * the same goal column, including across short lines.
   */
  const moveVertical = (e: React.KeyboardEvent<HTMLTextAreaElement>): boolean => {
    if ((e.key !== "ArrowUp" && e.key !== "ArrowDown") || e.altKey || e.ctrlKey || e.metaKey ||
        composing.current || e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229 || !hasWikiLinks()) return false;
    const el = e.currentTarget;
    const g = geometry();
    if (!g) return false;
    const v = viewRef.current;
    const stored = valueRef.current;
    const canonical = hideWikiLinks(stored, baseView, props.links, null);
    const markers = canonical.folds.filter(isLinkMarker);

    const caret = readCaret(el);
    const backward = caret.direction === "backward";
    let focus = backward ? caret.start : caret.end;
    const anchor = backward ? caret.end : caret.start;
    if (!e.shiftKey && caret.start !== caret.end) {
      focus = e.key === "ArrowUp" ? caret.start : caret.end;
    }
    const d = toView(v, focus, "end");
    let row = g.rowAt(d);
    const memory = vertical.current;
    const continuing = !!memory && memory.value === stored && memory.start === caret.start &&
      memory.end === caret.end && memory.direction === caret.direction;
    if (continuing && memory!.wrappedEnd && d === row.start && row.row > 0) {
      row = g.row(row.row - 1);
    }

    interface Column {
      offset: number;
      x: number;
    }
    const isMarker = (displayed: number): boolean => {
      const at = toStored(v, displayed, "start", "after");
      let lo = 0;
      let hi = markers.length;
      while (lo < hi) {
        const mid = (lo + hi) >>> 1;
        if (markers[mid].e <= at) lo = mid + 1;
        else hi = mid;
      }
      return lo < markers.length && markers[lo].s <= at && at < markers[lo].e;
    };
    const columns = (r: TextRow) => {
      const points: Column[] = [{ offset: r.start, x: 0 }];
      const hidden: boolean[] = [];
      let x = 0;
      for (const c of g.chars(r)) {
        const marker = isMarker(c.start);
        hidden.push(marker);
        if (!marker) x += Math.max(0, c.right - c.left);
        points.push({ offset: c.end, x });
      }
      return { points, hidden };
    };

    const from = columns(row);
    let goal = 0;
    if (continuing) goal = memory!.goal;
    else {
      const point = from.points.find((q) => q.offset === d) ?? from.points[from.points.length - 1];
      goal = point.x;
    }

    const targetIndex = row.row + (e.key === "ArrowUp" ? -1 : 1);
    e.preventDefault();
    let target: number;
    let wrappedEnd = false;
    if (targetIndex < 0) target = 0;
    else if (targetIndex > g.lastRow) target = stored.length;
    else {
      const dest = g.row(targetIndex);
      const to = columns(dest);
      let distance = Infinity;
      for (const q of to.points) distance = Math.min(distance, Math.abs(q.x - goal));
      const candidates = to.points
        .map((q, i) => ({ q, i }))
        .filter(({ q }) => Math.abs(q.x - goal) <= distance + 0.01);

      // Prefer the inside of a link when the column falls on its visible text.
      let chosen = candidates[0];
      const score = ({ q, i }: { q: Column; i: number }) => {
        const before = i > 0 ? !to.hidden[i - 1] : false;
        const after = i < to.hidden.length ? !to.hidden[i] : false;
        if (q.x === 0 && goal === 0 && i === 0) return 4;
        return (before ? 1 : 0) + (after ? 2 : 0);
      };
      for (const c of candidates) if (score(c) > score(chosen)) chosen = c;

      const q = chosen.q;
      target = toStored(v, q.offset, "end");
      const before = chosen.i > 0 ? !to.hidden[chosen.i - 1] : false;
      const after = chosen.i < to.hidden.length ? !to.hidden[chosen.i] : false;

      // Mapped through hidden markers: enter the link when landing inside it.
      for (const l of v.hiddenLinks ?? []) {
        if (q.offset === l.ds && goal > 0 && after) target = toStored(v, l.ds, "start", "after");
        if (q.offset === l.de && before && goal <= q.x + 0.01) {
          // At the end of a link, keep the caret after its last visible letter
          // unless the goal column continues beyond that link.
          target = toStored(v, l.de, "end", "before");
        }
      }
      // Adjacent links share a displayed boundary.
      const nextLink = v.hiddenLinks?.find((l) => l.ds === q.offset);
      if (nextLink && goal > 0 && after) target = toStored(v, nextLink.ds, "start", "after");

      const lastPoint = to.points[to.points.length - 1];
      wrappedEnd = q.offset === lastPoint.offset && dest.end < v.text.length &&
        dest.end === q.offset && v.text[dest.end - 1] !== "\n";
    }

    let next: Caret;
    if (e.shiftKey) {
      next = {
        start: Math.min(anchor, target),
        end: Math.max(anchor, target),
        direction: target < anchor ? "backward" : "forward",
      };
    } else {
      next = { start: target, end: target, direction: e.key === "ArrowUp" ? "backward" : "forward" };
    }
    placeCaret(next, false, true);
    vertical.current = {
      goal,
      start: next.start,
      end: next.end,
      direction: next.direction,
      value: stored,
      wrappedEnd,
    };
    return true;
  };

  /** Copy / cut / drag the real page text, so a copied chip keeps its secret reference. */
  const storedSelection = (el: HTMLTextAreaElement): string | null => {
    if (el.selectionStart === el.selectionEnd || viewRef.current.folds.length === 0) return null;
    const [s, e] = storedRange(el.selectionStart, el.selectionEnd);
    return props.value.slice(s, e);
  };
  const onCopy = (e: React.ClipboardEvent<HTMLTextAreaElement>) => {
    const text = storedSelection(e.currentTarget);
    if (text === null) return;
    e.preventDefault();
    e.clipboardData.setData("text/plain", text);
  };
  const onCut = (e: React.ClipboardEvent<HTMLTextAreaElement>) => {
    const text = storedSelection(e.currentTarget);
    if (text === null) return;
    e.preventDefault();
    e.clipboardData.setData("text/plain", text);
    if (!document.execCommand("delete")) insert("");
  };
  const onDragStart = (e: React.DragEvent<HTMLTextAreaElement>) => {
    cancelCorrection();
    gesture.current = null;
    previousPress.current = null;
    mouseHeld.current = false;
    const text = storedSelection(e.currentTarget);
    if (text !== null) e.dataTransfer.setData("text/plain", text);
  };

  // A chip is one unit: a caret that lands inside it moves to its edge, in the
  // direction it was travelling.
  const onSelect = (e: React.SyntheticEvent<HTMLTextAreaElement>) => {
    const el = e.currentTarget;
    const at = el.selectionStart;
    if (at === el.selectionEnd) {
      const f = viewRef.current.folds.find((x) => at > x.ds && at < x.de);
      let to = at;
      if (f) {
        const prev = lastCaret.current;
        to = prev >= f.de ? f.ds : prev <= f.ds ? f.de : at - f.ds < f.de - at ? f.ds : f.de;
        el.setSelectionRange(to, to);
      }
      lastCaret.current = to;
    }
    if (document.activeElement === el) syncCaret(el);
  };

  const onPaste = (e: React.ClipboardEvent<HTMLTextAreaElement>) => {
    const cd = e.clipboardData;
    const files = Array.from(cd.files ?? []);
    if (files.length > 0) {
      e.preventDefault();
      props.onPasteFiles(files);
      return;
    }
    const asMarkdown = htmlPasteNext.current;
    htmlPasteNext.current = false;
    e.preventDefault();
    if (asMarkdown) {
      const html = cd.getData("text/html");
      if (html) {
        try {
          insert(htmlToMarkdown(html));
          return;
        } catch (err) {
          props.onError(`Couldn't convert the copied HTML: ${String(err)}`);
        }
      }
    }
    insert(cd.getData("text/plain"));
  };

  /** The link/chip/URL segment under a mouse position, if any. */
  const actionAt = (x: number, y: number): Action | null => {
    const root = back.current;
    if (!root) return null;
    for (const el of Array.from(root.querySelectorAll<HTMLElement>("mark[data-seg]"))) {
      for (const r of Array.from(el.getClientRects())) {
        if (x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) {
          return segs[Number(el.dataset.seg)]?.action ?? null;
        }
      }
    }
    return null;
  };

  const onDoubleClick = () => {
    const press = gesture.current ?? previousPress.current;
    const el = ta.current;
    if (!press || !el || press.cancelled || press.count !== 2 || press.shift || press.moved ||
        !press.word || press.value !== valueRef.current || composing.current) return;
    if (gesture.current) {
      // The release handler will apply the same word after this event.
      if (previousLayoutChanged.current || press.view.hiddenLinks?.some(
        (l) => l.s >= press.line!.start && l.s <= press.line!.end)) {
        writeCaret(el, { ...press.word!, direction: "forward" }, true);
      }
      return;
    }
    if (previousLayoutChanged.current) {
      placeCaret({ ...press.word, direction: "forward" }, true);
    }
  };

  const onClick = (e: React.MouseEvent<HTMLTextAreaElement>) => {
    const el = e.currentTarget;
    const down = downAt.current;
    downAt.current = null;
    const pressedAction = clickTarget.current;
    clickTarget.current = null;
    if (pendingTouch.current && document.activeElement === el) completePendingTouch();
    // Only a plain click follows: not Alt (edit), not Shift (extend selection),
    // not a double/triple click, and never when text is selected or dragged.
    if (e.altKey || e.shiftKey || e.detail > 1) return;
    if (el.selectionStart !== el.selectionEnd) return;
    if (down && Math.hypot(e.clientX - down.x, e.clientY - down.y) > 4) return;
    const a = pressedAction && Math.hypot(e.clientX - pressedAction.x, e.clientY - pressedAction.y) <= 10
      ? pressedAction.action
      : actionAt(e.clientX, e.clientY);
    if (!a) return;
    e.preventDefault();
    // Plain click → a new tab (or the tab already showing it); ⌘/Ctrl-click → this tab.
    if (a.kind === "link") props.onOpenLink(a.link, !hasMod(e));
    else if (a.kind === "secret") props.onOpenSecret(a.id);
    else if (a.kind === "attachment") props.onOpenAttachment?.(a.id);
    else props.onOpenUrl(a.url);
  };

  /** Does view range `[s, e)` overlap a link, secret chip, URL or `[[…]]`? */
  const overlapsLink = (s: number, e: number) =>
    vLinks.some((l) => l.start_utf16 < e && l.end_utf16 > s) ||
    inlineTargets(view).some((t) => t.s < e && t.e > s) ||
    Array.from(view.text.matchAll(/\[\[[^\]\n]*\]\]/g)).some((m) => (m.index ?? 0) < e && (m.index ?? 0) + m[0].length > s);

  const selectionOrWord = (el: HTMLTextAreaElement, s: number, e: number) => {
    if (s !== e) {
      const raw = el.value.slice(s, e);
      const lead = raw.length - raw.trimStart().length;
      const title = raw.trim().replace(/\s+/g, " ");
      if (!title || title.includes("\n") || title.length > MAX_LINK_TITLE) return null;
      return { title, start: s + lead, end: s + lead + raw.trim().length };
    }
    const w = wordAt(el.value, s);
    return w && w.title.length <= MAX_LINK_TITLE ? w : null;
  };

  const makeLinkItems = (t: { title: string; start: number; end: number }, named: boolean): MenuItem[] => [
    {
      label: named ? `Make Link to “${t.title}”` : "Make Link",
      hint: `${modKey}L`,
      onClick: () => props.onMakeLink(t.title, ...storedRange(t.start, t.end), false),
    },
    {
      label: named ? `Make Link & Open “${t.title}”` : "Make Link & Open",
      onClick: () => props.onMakeLink(t.title, ...storedRange(t.start, t.end), true),
    },
  ];

  /** The detected secret whose highlighted span holds UTF-16 offset `at`, if any. */
  const candidateAt = (at: number): SecretCandidate | null => {
    const i = vCands.findIndex(([from, to]) => at >= from && at < to);
    return i >= 0 ? (props.candidates[i] ?? null) : null;
  };

  const onContextMenu = (e: React.MouseEvent<HTMLTextAreaElement>) => {
    const el = e.currentTarget;
    const a = actionAt(e.clientX, e.clientY);
    // Prefer the highlight actually under the pointer (a caret offset can land
    // just past the last character); fall back to the character offset.
    let cand: SecretCandidate | null = null;
    for (const m of Array.from(back.current?.querySelectorAll<HTMLElement>("mark.hl-secret[data-cand]") ?? [])) {
      if (Array.from(m.getClientRects()).some((r) => e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom)) {
        cand = props.candidates[Number(m.dataset.cand)] ?? null;
        break;
      }
    }
    if (!cand) {
      const pointerAt = offsetAtPoint(back.current ?? el, e.clientX, e.clientY);
      cand = pointerAt === null ? null : candidateAt(pointerAt);
    }
    // Right-clicking a highlight makes WebKit select it; that isn't a user selection.
    const withinCand = !!cand && (() => {
      const [from, to] = vCands[props.candidates.indexOf(cand)] ?? [0, 0];
      return el.selectionStart >= from && el.selectionEnd <= to;
    })();
    // WebKit selects the word under a right-click; that isn't a user selection.
    const withinLink =
      a?.kind === "link" && el.selectionStart >= a.link.start_utf16 && el.selectionEnd <= a.link.end_utf16;
    const hasSel = el.selectionStart !== el.selectionEnd && !withinLink && !withinCand;
    const items: MenuItem[] = [];
    if (a?.kind === "link") {
      const l = a.link;
      const missing = !isResolvedLink(l);
      items.push(
        { label: missing ? "Create & Open in New Tab" : "Open in New Tab", onClick: () => props.onOpenLink(l, true) },
        { label: missing ? "Create & Open in This Tab" : "Open in This Tab", onClick: () => props.onOpenLink(l, false) },
      );
      if (!l.explicit) {
        const word = l.target.replace(/\s+/g, " ").trim();
        const target = l.page_id ? props.pageTitle(l.page_id) : undefined;
        items.push({ label: `Unlink “${word}” on this page`, separator: true, onClick: () => props.onUnlinkWord(word) });
        if (l.page_id) {
          const pid = l.page_id;
          items.push({ label: `Never auto-link “${target ?? word}”`, onClick: () => props.onNeverAutolink(pid) });
        } else {
          items.push({ label: `Never auto-link “${word}”`, onClick: () => props.onNeverAutolinkWord(word) });
        }
      }
    } else if (a?.kind === "url") {
      items.push({ label: "Open URL", onClick: () => props.onOpenUrl(a.url) });
    } else if (a?.kind === "secret") {
      items.push({ label: "Show in Secrets", onClick: () => props.onOpenSecret(a.id) });
    } else if (a?.kind === "attachment") {
      items.push({ label: "Show in Attachments", onClick: () => props.onOpenAttachment?.(a.id) });
      if (props.onSaveAttachment) items.push({ label: "Save Attachment As…", onClick: () => props.onSaveAttachment?.(a.id) });
    } else {
      // Plain text: offer Make Link for the selection, or the word under the pointer.
      let t: { title: string; start: number; end: number } | null = null;
      let named = false;
      if (hasSel) {
        t = selectionOrWord(el, el.selectionStart, el.selectionEnd);
      } else {
        const at = offsetAtPoint(back.current ?? el, e.clientX, e.clientY) ?? el.selectionStart;
        const w = wordAt(el.value, at);
        if (w && w.title.length <= MAX_LINK_TITLE) {
          t = w;
          named = true;
        }
      }
      if (t && !overlapsLink(t.start, t.end)) items.push(...makeLinkItems(t, named));
    }
    if (cand && (props.onNotSecret || props.onMoveCandidate)) {
      const top: MenuItem[] = [];
      if (props.onNotSecret) {
        top.push({ label: "Not a secret", onClick: () => props.onNotSecret?.(cand) });
      }
      if (props.onMoveCandidate) {
        top.push({ label: "Move to Secrets…", onClick: () => props.onMoveCandidate?.(cand) });
      }
      if (items.length > 0) items[0] = { ...items[0], separator: true };
      items.unshift(...top);
    }
    // Plain text with nothing to link keeps the system menu (spelling, paste…).
    if (items.length === 0 && !hasSel) return;
    e.preventDefault();
    if (hasSel) {
      const [s, e2] = storedRange(el.selectionStart, el.selectionEnd);
      const sel = { text: props.value.slice(s, e2), start: s, end: e2 };
      items.push(
        { label: "Move Selection to Secret…", separator: items.length > 0, onClick: () => props.onMoveSelection(sel) },
        { label: "Cut", separator: true, onClick: () => { el.focus(); document.execCommand("cut"); } },
        { label: "Copy", onClick: () => { el.focus(); document.execCommand("copy"); } },
      );
    }
    setMenu({ x: e.clientX, y: e.clientY, items });
  };

  const clickTarget = useRef<{ x: number; y: number; action: Action | null } | null>(null);

  const onMouseMove = (e: React.MouseEvent<HTMLTextAreaElement>) => {
    const el = e.currentTarget;
    if (hoverFrame.current !== null || e.buttons !== 0) return;
    const { clientX, clientY, altKey } = e;
    hoverFrame.current = requestAnimationFrame(() => {
      hoverFrame.current = null;
      const a = actionAt(clientX, clientY);
      el.style.cursor = !altKey && a ? "pointer" : "";
      const tip =
        a?.kind === "link" && a.link.resolved?.kind === "outline"
          ? `Outline: ${a.link.resolved.title}`
          : a?.kind === "link" && !isResolvedLink(a.link)
            ? `Click to create ‘${a.link.target}’ in a new tab · ${modKey}-click here`
            : a?.kind === "secret"
              ? "Click to show this secret in the Secrets drawer"
              : a?.kind === "attachment"
                ? "Click to show this attachment · right-click to save it"
                : "";
      if (el.title !== tip) el.title = tip;
    });
  };

  return (
    <div className="editor">
      <div className="editor-backdrop" ref={back} aria-hidden="true">
        {segs.map((s, i) =>
          s.cls ? (
            <mark key={i} className={s.cls} data-seg={s.action ? i : undefined} data-cand={s.cand}>
              {s.text}
              {s.action?.kind === "link" &&
                s.action.link.resolved?.kind === "outline" &&
                props.changedOutlineIds?.has(s.action.link.resolved.id) && (
                  <span className="outline-changed-dot" title="This outline changed since you last looked" />
                )}
            </mark>
          ) : (
            <span key={i}>{s.text}</span>
          ),
        )}
        {flash?.rects.map((r, i) => (
          <span key={`${flash.nonce}-${i}`} className="editor-flash" style={{ top: r.top, left: r.left, width: r.width, height: r.height }} />
        ))}
      </div>
      <textarea
        ref={ta}
        className="editor-input"
        value={view.text}
        spellCheck={true}
        autoCapitalize="sentences"
        autoCorrect="on"
        onChange={(e) => {
          commitView(e.target.value, e.target.selectionEnd);
          updateAutocomplete(e.target.value, e.target.selectionEnd);
        }}
        onCopy={onCopy}
        onCut={onCut}
        onDragStart={onDragStart}
        onSelect={onSelect}
        onFocus={(e) => {
          hadCaret.current = true;
          if (pendingTouch.current) {
            const press = pendingTouch.current;
            window.setTimeout(() => {
              if (pendingTouch.current === press) pointerHandlers.current.completeTouch();
            }, 0);
            return;
          }
          syncCaret(e.currentTarget);
        }}
        onBlur={(e) => {
          const el = e.currentTarget;
          pendingTouch.current = null;
          cancelCorrection();
          gesture.current = null;
          vertical.current = null;
          if (pointerTimer.current !== null) {
            window.clearTimeout(pointerTimer.current);
            pointerTimer.current = null;
          }
          mouseHeld.current = false;
          composing.current = false;
          if (activeRef.current !== null) {
            const pending = pendingCaret.current;
            const caret = pending ? pending.caret : readCaret(el);
            rememberCaret(caret);
            if (setActiveFrom(null, valueRef.current)) {
              pendingCaret.current = { caret, top: el.scrollTop, left: el.scrollLeft, displayOnly: true };
            }
          }
        }}
        onPointerDown={(e) => {
          clickTarget.current = e.button === 0 && hasWikiLinks()
            ? { x: e.clientX, y: e.clientY, action: actionAt(e.clientX, e.clientY) }
            : null;
          beginPointer(e);
        }}
        onCompositionStart={() => {
          cancelCorrection();
          vertical.current = null;
          composing.current = true;
        }}
        onCompositionEnd={(e) => {
          composing.current = false;
          const el = e.currentTarget;
          window.setTimeout(() => {
            if (document.activeElement === el) pointerHandlers.current.sync(el);
          }, 0);
        }}
        onDoubleClick={onDoubleClick}
        onScroll={syncScroll}
        onKeyDown={onKeyDown}
        onPaste={onPaste}
        onDragOver={(e) => {
          if (props.onDropFiles && Array.from(e.dataTransfer?.types ?? []).includes("Files")) e.preventDefault();
        }}
        onDrop={(e) => {
          const files = Array.from(e.dataTransfer?.files ?? []);
          if (props.onDropFiles && files.length > 0) {
            e.preventDefault();
            props.onDropFiles(files);
          }
        }}
        onClick={onClick}
        onContextMenu={onContextMenu}
        onMouseDown={pointerMouseDown}
        onMouseMove={onMouseMove}
        placeholder="Start writing… Page names become links automatically. [[New Page]] creates a page."
      />
      {ac && acMatches.length > 0 && (
        <div className="wiki-autocomplete" role="listbox" aria-label="Link suggestions">
          {acMatches.map((s, i) => (
            <button
              key={`${s.group}:${s.insert}`}
              type="button"
              role="option"
              aria-selected={i === ac.idx}
              className={`wiki-ac-item ${i === ac.idx ? "active" : ""}`}
              onMouseDown={(e) => {
                e.preventDefault();
                applyAutocomplete(s);
              }}
            >
              <span className="wiki-ac-label">
                {s.kind === "outline" ? "≡ " : ""}
                {s.label}
              </span>
              <span className="wiki-ac-group tiny muted">{s.group}</span>
            </button>
          ))}
        </div>
      )}
      {menu && <ContextMenu x={menu.x} y={menu.y} items={menu.items} onClose={closeMenu} />}
    </div>
  );
});
