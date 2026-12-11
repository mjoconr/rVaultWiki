import { forwardRef, useCallback, useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { LinkSpan, SecretCandidate } from "../types";
import { htmlToMarkdown } from "../lib/markdown";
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
  /** Currently selected text. */
  selection: () => string;
  focus: () => void;
  /** Replace the whole page text, keeping the editor's undo history. */
  replaceAll: (text: string) => void;
  /** The highlighted range, or `null` when nothing is selected. */
  selectionInfo: () => EditorSelection | null;
  /** Replace `[start, end)` with `text` if it still reads `expected`; keeps undo. */
  replaceRange: (start: number, end: number, expected: string, text: string) => boolean;
}

interface Props {
  value: string;
  onChange: (v: string) => void;
  links: LinkSpan[];
  candidates: SecretCandidate[];
  onOpenLink: (l: LinkSpan, newTab: boolean) => void;
  onOpenSecret: (secretId: string) => void;
  onOpenUrl: (url: string) => void;
  onPasteFiles: (files: File[]) => void;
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
  /** Never auto-link a word anywhere in the vault (CamelCase WikiWords). */
  onNeverAutolinkWord: (word: string) => void;
  /** Mark a detected secret "not a secret" on this page. */
  onNotSecret?: (c: SecretCandidate) => void;
  /** Open the Secrets drawer on a detected secret's pre-filled review form. */
  onMoveCandidate?: (c: SecretCandidate) => void;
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

type Action = { kind: "link"; link: LinkSpan } | { kind: "secret"; id: string } | { kind: "url"; url: string };

interface Segment {
  text: string;
  cls?: string;
  /** Present when clicking the segment follows something. */
  action?: Action;
  /** Index into `candidates` when this segment is a detected-secret highlight. */
  cand?: number;
}

const SECRET_CHIP_RE = /\[\[secret:([^|\]\n]+)(?:\|[^\]\n]*)?\]\]/g;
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

/** Find `[[secret:id|Label]]` chips and http(s) URLs in the text. */
function inlineTargets(text: string): { s: number; e: number; cls: string; action: Action }[] {
  const out: { s: number; e: number; cls: string; action: Action }[] = [];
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
function segments(text: string, links: LinkSpan[], candidates: SecretCandidate[]): Segment[] {
  const marks: { s: number; e: number; cls: string; action?: Action; cand?: number }[] = [
    ...links.map((l) => ({ s: l.start_utf16, e: l.end_utf16, cls: l.page_id ? "hl-link" : "hl-newlink", action: { kind: "link", link: l } as Action })),
    ...inlineTargets(text),
    ...candidates.map((c, i) => ({ s: c.start_utf16, e: c.end_utf16, cls: "hl-secret", cand: i })),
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
 * the text, colours links blue and flags detected secrets. A plain click on a
 * link opens it in a new tab (Cmd/Ctrl-click: this tab; Option/Alt-click, or
 * arrowing into it, edits the link instead). Paste is plain text;
 * Cmd/Ctrl+Shift+V converts HTML.
 */
export const Editor = forwardRef<EditorHandle, Props>(function Editor(props, ref) {
  const ta = useRef<HTMLTextAreaElement>(null);
  const back = useRef<HTMLDivElement>(null);
  const htmlPasteNext = useRef(false);
  const downAt = useRef<{ x: number; y: number } | null>(null);
  const hoverFrame = useRef<number | null>(null);
  const flashTimer = useRef<number | null>(null);
  const handledJump = useRef(0);
  const [flash, setFlash] = useState<{ nonce: number; rects: FlashRect[] } | null>(null);
  const [menu, setMenu] = useState<{ x: number; y: number; items: MenuItem[] } | null>(null);
  const closeMenu = useCallback(() => setMenu(null), []);

  const insert = (text: string) => {
    const el = ta.current;
    if (!el) return;
    el.focus();
    // execCommand keeps the browser's undo stack; fall back to manual splice.
    if (!document.execCommand("insertText", false, text)) {
      const { selectionStart: s, selectionEnd: e, value } = el;
      const next = value.slice(0, s) + text + value.slice(e);
      props.onChange(next);
      requestAnimationFrame(() => {
        el.selectionStart = el.selectionEnd = s + text.length;
      });
    }
  };

  useImperativeHandle(ref, () => ({
    insert,
    selection: () => {
      const el = ta.current;
      return el ? el.value.slice(el.selectionStart, el.selectionEnd) : "";
    },
    focus: () => ta.current?.focus(),
    selectionInfo: () => {
      const el = ta.current;
      if (!el || el.selectionStart === el.selectionEnd) return null;
      return { text: el.value.slice(el.selectionStart, el.selectionEnd), start: el.selectionStart, end: el.selectionEnd };
    },
    replaceRange: (start: number, end: number, expected: string, text: string) => {
      const el = ta.current;
      if (!el || el.value.slice(start, end) !== expected) return false;
      el.focus();
      el.setSelectionRange(start, end);
      insert(text);
      return true;
    },
    replaceAll: (text: string) => {
      const el = ta.current;
      if (!el) return;
      el.focus();
      el.select();
      if (!document.execCommand("insertText", false, text)) props.onChange(text);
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
    const from = Math.max(0, Math.min(jump.from, len));
    const to = Math.max(from, Math.min(jump.to, len));
    el.setSelectionRange(from, to);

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

  const segs = useMemo(() => segments(props.value, props.links, props.candidates), [props.value, props.links, props.candidates]);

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

  const syncScroll = () => {
    if (ta.current && back.current) {
      back.current.scrollTop = ta.current.scrollTop;
      back.current.scrollLeft = ta.current.scrollLeft;
    }
  };

  const onKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (hasMod(e) && e.shiftKey && e.key.toLowerCase() === "v") {
      htmlPasteNext.current = true;
      window.setTimeout(() => (htmlPasteNext.current = false), 800);
      return;
    }
    if (hasMod(e) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "l") {
      e.preventDefault();
      const el = e.currentTarget;
      const t = selectionOrWord(el, el.selectionStart, el.selectionEnd);
      if (t && !overlapsLink(t.start, t.end)) props.onMakeLink(t.title, t.start, t.end, false);
      else props.onError("Select a word or short phrase to make a link.");
      return;
    }
    if (e.key === "Tab" && !e.shiftKey && !hasMod(e)) {
      e.preventDefault();
      insert("  ");
    }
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

  const onMouseDown = (e: React.MouseEvent<HTMLTextAreaElement>) => {
    downAt.current = { x: e.clientX, y: e.clientY };
  };

  const onClick = (e: React.MouseEvent<HTMLTextAreaElement>) => {
    const el = e.currentTarget;
    const down = downAt.current;
    downAt.current = null;
    // Only a plain click follows: not Alt (edit), not Shift (extend selection),
    // not a double/triple click, and never when text is selected or dragged.
    if (e.altKey || e.shiftKey || e.detail > 1) return;
    if (el.selectionStart !== el.selectionEnd) return;
    if (down && Math.hypot(e.clientX - down.x, e.clientY - down.y) > 4) return;
    const a = actionAt(e.clientX, e.clientY);
    if (!a) return;
    e.preventDefault();
    // Plain click → a new tab (or the tab already showing it); ⌘/Ctrl-click → this tab.
    if (a.kind === "link") props.onOpenLink(a.link, !hasMod(e));
    else if (a.kind === "secret") props.onOpenSecret(a.id);
    else props.onOpenUrl(a.url);
  };

  /** Does `[s, e)` overlap a link, secret chip, URL or `[[…]]`? */
  const overlapsLink = (s: number, e: number) =>
    props.links.some((l) => l.start_utf16 < e && l.end_utf16 > s) ||
    inlineTargets(props.value).some((t) => t.s < e && t.e > s) ||
    Array.from(props.value.matchAll(/\[\[[^\]\n]*\]\]/g)).some((m) => (m.index ?? 0) < e && (m.index ?? 0) + m[0].length > s);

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
      onClick: () => props.onMakeLink(t.title, t.start, t.end, false),
    },
    {
      label: named ? `Make Link & Open “${t.title}”` : "Make Link & Open",
      onClick: () => props.onMakeLink(t.title, t.start, t.end, true),
    },
  ];

  /** The detected secret whose highlighted span holds UTF-16 offset `at`, if any. */
  const candidateAt = (at: number): SecretCandidate | null =>
    props.candidates.find((c) => {
      const [from, to] = candRange(props.value, c);
      return at >= from && at < to;
    }) ?? null;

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
      const [from, to] = candRange(props.value, cand);
      return el.selectionStart >= from && el.selectionEnd <= to;
    })();
    // WebKit selects the word under a right-click; that isn't a user selection.
    const withinLink =
      a?.kind === "link" && el.selectionStart >= a.link.start_utf16 && el.selectionEnd <= a.link.end_utf16;
    const hasSel = el.selectionStart !== el.selectionEnd && !withinLink && !withinCand;
    const items: MenuItem[] = [];
    if (a?.kind === "link") {
      const l = a.link;
      const missing = !l.page_id;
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
      const sel = { text: el.value.slice(el.selectionStart, el.selectionEnd), start: el.selectionStart, end: el.selectionEnd };
      items.push(
        { label: "Move Selection to Secret…", separator: items.length > 0, onClick: () => props.onMoveSelection(sel) },
        { label: "Cut", separator: true, onClick: () => { el.focus(); document.execCommand("cut"); } },
        { label: "Copy", onClick: () => { el.focus(); document.execCommand("copy"); } },
      );
    }
    setMenu({ x: e.clientX, y: e.clientY, items });
  };

  const onMouseMove = (e: React.MouseEvent<HTMLTextAreaElement>) => {
    const el = e.currentTarget;
    if (hoverFrame.current !== null || e.buttons !== 0) return;
    const { clientX, clientY, altKey } = e;
    hoverFrame.current = requestAnimationFrame(() => {
      hoverFrame.current = null;
      const a = actionAt(clientX, clientY);
      el.style.cursor = !altKey && a ? "pointer" : "";
      const tip =
        a?.kind === "link" && !a.link.page_id
          ? `Click to create ‘${a.link.target}’ in a new tab · ${modKey}-click here`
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
        value={props.value}
        spellCheck={false}
        autoCapitalize="off"
        autoCorrect="off"
        onChange={(e) => props.onChange(e.target.value)}
        onScroll={syncScroll}
        onKeyDown={onKeyDown}
        onPaste={onPaste}
        onClick={onClick}
        onContextMenu={onContextMenu}
        onMouseDown={onMouseDown}
        onMouseMove={onMouseMove}
        placeholder="Start writing… Page names become links automatically. [[New Page]] creates a page."
      />
      {menu && <ContextMenu x={menu.x} y={menu.y} items={menu.items} onClose={closeMenu} />}
    </div>
  );
});
