import { useEffect, useMemo, useRef, useState, useSyncExternalStore, type RefObject } from "react";
import { errorText } from "../api";
import {
  domRanges,
  findText,
  getOutlineFindAdapter,
  replaceSpans,
  subscribeOutlineFind,
  type FindMatch,
} from "../lib/find";
import type { EditorHandle } from "./Editor";
import "../find.css";

interface Props {
  viewKey: string;
  outline: boolean;
  body: string;
  preview: boolean;
  editor: RefObject<EditorHandle | null>;
  focusNonce: number;
  initialQuery: string;
  onQueryChange: (query: string) => void;
  onClose: () => void;
  onShowEditor: () => void;
  replacePage: (expected: string, next: string) => Promise<void>;
}

function contentRoot() {
  return document.querySelector<HTMLElement>(".app .main > .content");
}

function outlineElement(id: string): HTMLElement | null {
  return contentRoot()?.querySelector<HTMLElement>(`.outline-row[data-node-id="${CSS.escape(id)}"] .outline-node-text`) ?? null;
}

function elementRange(el: Element): Range {
  const r = document.createRange();
  r.selectNodeContents(el);
  return r;
}

function scrollTo(range: Range) {
  const start = range.startContainer;
  const el = start.nodeType === Node.ELEMENT_NODE ? (start as Element) : start.parentElement;
  if (!el) return;
  let details = el.closest("details");
  while (details) {
    if (!details.open && !el.closest("summary")) details.open = true;
    details = details.parentElement?.closest("details") ?? null;
  }
  let r = Array.from(range.getClientRects()).find((x) => x.height > 0) ?? range.getBoundingClientRect();
  const editor = el.closest(".editor");
  if (editor) {
    const ta = editor.querySelector<HTMLTextAreaElement>(".editor-input");
    const back = editor.querySelector<HTMLElement>(".editor-backdrop");
    if (ta && back) {
      const b = ta.getBoundingClientRect();
      if (r.top < b.top + 4 || r.bottom > b.bottom - 4) {
        ta.scrollTop += r.top - b.top - ta.clientHeight / 2 + r.height / 2;
        back.scrollTop = ta.scrollTop;
      }
      if (r.left < b.left || r.right > b.right) {
        ta.scrollLeft += r.left - b.left - ta.clientWidth / 2;
        back.scrollLeft = ta.scrollLeft;
      }
    }
    return;
  }
  for (let p: HTMLElement | null = el.parentElement; p; p = p.parentElement) {
    const cs = getComputedStyle(p);
    r = Array.from(range.getClientRects()).find((x) => x.height > 0) ?? range.getBoundingClientRect();
    const b = p.getBoundingClientRect();
    if (/(auto|scroll)/.test(cs.overflowY) && p.scrollHeight > p.clientHeight) {
      if (r.top < b.top + 4 || r.bottom > b.bottom - 4) {
        p.scrollTop += r.top - b.top - p.clientHeight / 2 + r.height / 2;
      }
    }
    if (/(auto|scroll)/.test(cs.overflowX) && p.scrollWidth > p.clientWidth) {
      const h = range.getBoundingClientRect();
      if (h.left < b.left || h.right > b.right) p.scrollLeft += h.left - b.left - p.clientWidth / 2;
    }
  }
}

interface Clip {
  left: number;
  right: number;
  top: number;
  bottom: number;
}

function clipFor(range: Range, cache: Map<Element, Clip>): Clip {
  const start = range.startContainer;
  const el = start.nodeType === Node.ELEMENT_NODE ? (start as Element) : start.parentElement;
  if (el && cache.has(el)) return cache.get(el)!;
  const clip: Clip = { left: 0, top: 0, right: window.innerWidth, bottom: window.innerHeight };
  for (let p: Element | null = el; p; p = p.parentElement) {
    const cs = getComputedStyle(p);
    if (cs.overflowX !== "visible" || cs.overflowY !== "visible") {
      const b = p.getBoundingClientRect();
      clip.left = Math.max(clip.left, b.left);
      clip.right = Math.min(clip.right, b.right);
      clip.top = Math.max(clip.top, b.top);
      clip.bottom = Math.min(clip.bottom, b.bottom);
    }
    if (p.classList.contains("content")) break;
  }
  if (el) cache.set(el, clip);
  return clip;
}

let lastFocusedFind = 0;

export function FindBar(p: Props) {
  const [query, setQuery] = useState(p.initialQuery);
  const [replacement, setReplacement] = useState("");
  const [showReplace, setShowReplace] = useState(false);
  const [index, setIndex] = useState(0);
  const [nav, setNav] = useState(p.initialQuery ? 1 : 0);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const [domVersion, setDomVersion] = useState(0);
  const busyRef = useRef(false);
  const input = useRef<HTMLInputElement>(null);
  const registered = useSyncExternalStore(subscribeOutlineFind, getOutlineFindAdapter);
  const outline = p.outline && registered?.key === p.viewKey ? registered : null;

  const previewSearch = !p.outline && p.preview;
  const matches = useMemo<FindMatch[]>(() => {
    if (!query) return [];
    if (p.outline) {
      const out: FindMatch[] = [];
      for (const d of outline?.docs ?? []) {
        for (const s of findText(d.text, query, "outline")) out.push({ ...s, doc: d.id });
      }
      return out;
    }
    if (previewSearch) {
      const root = contentRoot()?.querySelector(".page-view");
      if (!root) return [];
      return domRanges(root, query).map((_, i) => ({ doc: "preview", start: i, end: i + 1 }));
    }
    return findText(p.body, query, "page").map((s) => ({ ...s, doc: "page" }));
    // domVersion refreshes rendered preview matches.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [query, p.outline, p.body, outline, previewSearch, domVersion]);

  const current = matches.length ? Math.min(index, matches.length - 1) : -1;

  const state = useRef({ p, query, matches, current, outline, previewSearch });
  state.current = { p, query, matches, current, outline, previewSearch };

  const buildRanges = (): (Range | null)[] => {
    const s = state.current;
    if (!s.query || !s.matches.length) return [];
    if (s.p.outline) {
      const cache = new Map<string, { ranges: (Range | null)[]; el: HTMLElement | null }>();
      let ordinal = 0;
      let prev = "";
      return s.matches.map((m) => {
        ordinal = m.doc === prev ? ordinal + 1 : 0;
        prev = m.doc;
        let c = cache.get(m.doc);
        if (!c) {
          const el = outlineElement(m.doc);
          c = { el, ranges: el ? domRanges(el, s.query) : [] };
          cache.set(m.doc, c);
        }
        if (!c.el) return null;
        return c.ranges[ordinal] ?? elementRange(c.el);
      });
    }
    if (s.previewSearch) return domRanges(contentRoot()?.querySelector(".page-view"), s.query);
    const ed = s.p.editor.current;
    return ed ? ed.findRanges(s.matches) : [];
  };
  const buildRef = useRef(buildRanges);
  buildRef.current = buildRanges;

  const redrawRef = useRef<() => void>(() => {});
  useEffect(() => {
    const layer = document.createElement("div");
    layer.className = "find-highlights";
    layer.setAttribute("aria-hidden", "true");
    document.body.appendChild(layer);
    let ranges: (Range | null)[] = [];
    let frame = 0;
    let rebuild = true;
    const draw = () => {
      frame = 0;
      if (rebuild) {
        ranges = buildRef.current();
        rebuild = false;
      }
      const frag = document.createDocumentFragment();
      const clips = new Map<Element, Clip>();
      ranges.forEach((r, i) => {
        if (!r || !r.startContainer.isConnected) return;
        const rects = r.getClientRects();
        if (!rects.length) return;
        let clip: Clip | null = null;
        for (const rect of Array.from(rects)) {
          if (rect.width <= 0 || rect.height <= 0) continue;
          if (rect.bottom < 0 || rect.top > window.innerHeight || rect.right < 0 || rect.left > window.innerWidth) continue;
          clip ??= clipFor(r, clips);
          const left = Math.max(rect.left, clip.left);
          const right = Math.min(rect.right, clip.right);
          const top = Math.max(rect.top, clip.top);
          const bottom = Math.min(rect.bottom, clip.bottom);
          if (right <= left || bottom <= top) continue;
          const mark = document.createElement("span");
          mark.className = i === state.current.current ? "find-highlight current" : "find-highlight";
          mark.style.left = left + "px";
          mark.style.top = top + "px";
          mark.style.width = right - left + "px";
          mark.style.height = bottom - top + "px";
          frag.appendChild(mark);
        }
      });
      layer.replaceChildren(frag);
    };
    const schedule = (full = false) => {
      if (full) rebuild = true;
      if (!frame) frame = requestAnimationFrame(draw);
    };
    redrawRef.current = () => schedule(true);
    const onScroll = () => schedule(false);
    const onResize = () => schedule(true);
    const root = contentRoot();
    const observer = new MutationObserver(() => {
      schedule(true);
      if (state.current.previewSearch) setDomVersion((v) => v + 1);
    });
    if (root) observer.observe(root, { childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: ["open", "class"] });
    const resize = new ResizeObserver(() => schedule(true));
    if (root) resize.observe(root);
    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", onResize);
    window.visualViewport?.addEventListener("resize", onResize);
    schedule(true);
    return () => {
      if (frame) cancelAnimationFrame(frame);
      observer.disconnect();
      resize.disconnect();
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", onResize);
      window.visualViewport?.removeEventListener("resize", onResize);
      layer.remove();
      redrawRef.current = () => {};
    };
  }, []);

  useEffect(() => {
    redrawRef.current();
  }, [matches, current]);

  useEffect(() => {
    if (!nav) return;
    const s = state.current;
    const m = s.matches[s.current];
    if (!m) return;
    if (s.p.outline) s.outline?.reveal(m.doc);
    let second = 0;
    const first = requestAnimationFrame(() => {
      second = requestAnimationFrame(() => {
        const now = state.current;
        const r = buildRef.current()[now.current];
        if (r) scrollTo(r);
        redrawRef.current();
      });
    });
    return () => {
      cancelAnimationFrame(first);
      if (second) cancelAnimationFrame(second);
    };
    // Only user navigation should move the view or reopen collapsed branches.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [nav, outline === null]);

  useEffect(() => {
    if (lastFocusedFind === p.focusNonce) return;
    lastFocusedFind = p.focusNonce;
    const el = input.current;
    el?.focus({ preventScroll: true });
    el?.select();
  }, [p.focusNonce]);

  const queryChanged = useRef(p.onQueryChange);
  queryChanged.current = p.onQueryChange;
  useEffect(() => {
    queryChanged.current(query);
  }, [query]);

  // Switching views must not raise the phone keyboard unexpectedly.
  useEffect(() => {
    if (p.preview && showReplace) setShowReplace(false);
  }, [p.preview, showReplace]);

  const closeRef = useRef(p.onClose);
  closeRef.current = p.onClose;
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.isComposing || e.defaultPrevented) return;
      if (document.querySelector('[aria-modal="true"], .modal-backdrop')) return;
      const t = e.target instanceof Element ? e.target : null;
      if (t?.closest(".outline-edit-input, .outline-drawer, .drawer, [role='menu'], [role='dialog']")) return;
      if (t?.closest(".toolbar .search")) {
        t.closest(".search")!.querySelector("input")?.blur();
        // The first Escape in global search only dismisses that search.
        return;
      }
      closeRef.current();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const step = (delta: number) => {
    if (!matches.length) return;
    setIndex((current + delta + matches.length) % matches.length);
    setNav((n) => n + 1);
  };

  const replace = async (all: boolean) => {
    if (busyRef.current || !query || current < 0) return;
    if (previewSearch) {
      p.onShowEditor();
      return;
    }
    busyRef.current = true;
    setBusy(true);
    setMessage("");
    try {
      const m = matches[current];
      const chosen = all ? matches : [m];
      if (p.outline) {
        if (!outline) return;
        const changes: { id: string; expected: string; text: string }[] = [];
        for (const d of outline.docs) {
          const spans = chosen.filter((x) => x.doc === d.id);
          if (!spans.length) continue;
          const text = replaceSpans(d.text, spans, replacement).trim();
          if (text && text !== d.text) changes.push({ id: d.id, expected: d.text, text });
        }
        const emptied = Array.from(new Set(chosen.map((x) => x.doc))).some((id) => {
          const d = outline.docs.find((x) => x.id === id);
          return d && !replaceSpans(d.text, chosen.filter((x) => x.doc === id), replacement).trim();
        });
        if (changes.length) await outline.replace(changes);
        if (emptied) setMessage("Items that would become empty were left unchanged.");
        else if (all) setMessage(`Replaced ${chosen.length} ${chosen.length === 1 ? "match" : "matches"}.`);
      } else {
        const next = replaceSpans(p.body, chosen, replacement);
        if (next !== p.body) await p.replacePage(p.body, next);
        if (all) setMessage(`Replaced ${chosen.length} ${chosen.length === 1 ? "match" : "matches"}.`);
      }
      if (all) {
        setIndex(0);
      } else {
        // Move past the inserted text, even when it contains the search term.
        const after = m.start + replacement.length;
        const docs = p.outline ? outline!.docs : [{ id: "page", text: p.body }];
        let nextIndex = -1;
        let count = 0;
        let passed = false;
        for (const d of docs) {
          const spans = chosen.filter((x) => x.doc === d.id);
          let text = spans.length ? replaceSpans(d.text, spans, replacement) : d.text;
          if (p.outline && spans.length) text = text.trim();
          const found = findText(text, query, p.outline ? "outline" : "page");
          if (d.id === m.doc) {
            const trimmed = p.outline ? replaceSpans(d.text, spans, replacement) : text;
            const lead = p.outline ? trimmed.length - trimmed.trimStart().length : 0;
            const i = found.findIndex((f) => f.start >= after - lead);
            if (i >= 0) nextIndex = count + i;
            passed = true;
          } else if (passed && nextIndex < 0 && found.length) {
            nextIndex = count;
          }
          count += found.length;
        }
        setIndex(nextIndex >= 0 ? nextIndex : 0);
        setNav((n) => n + 1);
      }
    } catch (e) {
      setMessage(errorText(e));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  const label = p.outline ? "Find in this outline" : "Find in this page";
  return (
    <div className="find-bar safe-area safe-area-find" role="search" aria-label={label}>
      <div className="find-line">
        <div className="find-field">
          <input
            ref={input}
            type="text"
            value={query}
            placeholder={label}
            aria-label={label}
            autoCapitalize="off"
            autoCorrect="off"
            spellCheck={false}
            enterKeyHint="search"
            readOnly={busy}
            onChange={(e) => {
              setQuery(e.target.value);
              setIndex(0);
              setMessage("");
              setNav((n) => n + 1);
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.nativeEvent.isComposing) {
                e.preventDefault();
                step(e.shiftKey ? -1 : 1);
              }
            }}
          />
          {query && (
            <button
              type="button"
              className="find-clear"
              aria-label="Clear find"
              title="Clear"
              disabled={busy}
              onClick={() => {
                setQuery("");
                setIndex(0);
                setMessage("");
                input.current?.focus();
              }}
            >
              ×
            </button>
          )}
        </div>
        <span className="find-count" role="status" aria-live="polite">
          {query ? (matches.length ? `${current + 1} of ${matches.length}` : "0 of 0") : ""}
        </span>
        <div className="find-nav">
          <button type="button" aria-label="Previous match" title="Previous match (Shift+Enter)" disabled={!matches.length || busy} onClick={() => step(-1)}>
            ‹
          </button>
          <button type="button" aria-label="Next match" title="Next match (Enter)" disabled={!matches.length || busy} onClick={() => step(1)}>
            ›
          </button>
        </div>
        <label className="check find-replace-toggle">
          <input
            type="checkbox"
            checked={showReplace}
            disabled={busy}
            onChange={(e) => {
              setShowReplace(e.target.checked);
              if (e.target.checked && previewSearch) p.onShowEditor();
            }}
          />
          Replace
        </label>
        <button type="button" className="find-done" onClick={p.onClose}>
          Done
        </button>
      </div>
      {showReplace && !previewSearch && (
        <div className="find-line find-replace-line">
          <input
            type="text"
            className="find-replacement"
            value={replacement}
            placeholder="Replace with"
            aria-label="Replace with"
            readOnly={busy}
            onChange={(e) => setReplacement(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.nativeEvent.isComposing) {
                e.preventDefault();
                void replace(false);
              }
            }}
          />
          <button type="button" disabled={!matches.length || busy} onClick={() => void replace(false)}>
            Replace
          </button>
          <button type="button" disabled={!matches.length || busy} onClick={() => void replace(true)}>
            Replace All
          </button>
        </div>
      )}
      {message && <div className="find-message small" role="status">{message}</div>}
    </div>
  );
}
