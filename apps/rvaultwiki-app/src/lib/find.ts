export interface Span {
  start: number;
  end: number;
}
export interface FindMatch extends Span {
  doc: string;
}

// Secret and attachment references are atomic in the editor and are left unchanged.
const PROTECTED = /\[\[secret:([^|\]\n]+)(?:\|([^\]\n]*))?\]\]|(!?)\[([^\]\n]*)\]\(<?attachment:([0-9a-fA-F-]{36})>?\)/g;
const OUTLINE_SECRET = /\[\[secret:[^|\]]+(?:\|[^\]]*)?\]\]/g;

export function findText(text: string, query: string, mode: "page" | "outline" | "plain" = "plain"): Span[] {
  if (!query) return [];
  const escaped = query.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const re = new RegExp(escaped, "gi");
  const protectedSpans: Span[] =
    mode === "plain"
      ? []
      : Array.from(text.matchAll(mode === "page" ? PROTECTED : OUTLINE_SECRET), (m) => ({
          start: m.index ?? 0,
          end: (m.index ?? 0) + m[0].length,
        }));
  const out: Span[] = [];
  let p = 0;
  for (const m of text.matchAll(re)) {
    const start = m.index ?? 0;
    const end = start + m[0].length;
    while (p < protectedSpans.length && protectedSpans[p].end <= start) p++;
    if (p < protectedSpans.length && protectedSpans[p].start < end) continue;
    out.push({ start, end });
  }
  return out;
}

export function replaceSpans(text: string, spans: Span[], replacement: string): string {
  let out = "";
  let pos = 0;
  for (const s of spans) {
    out += text.slice(pos, s.start) + replacement;
    pos = s.end;
  }
  return out + text.slice(pos);
}

export function domMap(root: Element): { text: string; parts: { node: Text; start: number; end: number }[] } {
  let text = "";
  const parts: { node: Text; start: number; end: number }[] = [];
  const blocks = /^(P|DIV|H[1-6]|LI|UL|OL|PRE|BLOCKQUOTE|TR|TD|TH|TABLE|DETAILS|SUMMARY|HR|SECTION|ARTICLE)$/;
  const separate = () => {
    if (text && !text.endsWith("\u0000")) text += "\u0000";
  };
  const visit = (n: Node) => {
    if (n.nodeType === Node.TEXT_NODE) {
      const t = n as Text;
      if (!t.data.length) return;
      const start = text.length;
      text += t.data;
      parts.push({ node: t, start, end: text.length });
      return;
    }
    if (n.nodeType !== Node.ELEMENT_NODE) return;
    const el = n as Element;
    if (
      el.matches(
        'script,style,textarea,input,select,.sealed-chip,.outline-changed-dot,.editor-flash,a[href^="secret:"],a[href^="attachment:"]',
      )
    ) {
      separate();
      return;
    }
    const block = blocks.test(el.tagName) || el.tagName === "BR";
    if (block) separate();
    for (const c of Array.from(el.childNodes)) visit(c);
    if (block) separate();
  };
  visit(root);
  return { text, parts };
}

export function rangeInMap(map: ReturnType<typeof domMap>, start: number, end: number): Range | null {
  const find = (pos: number, isEnd: boolean) => {
    let lo = 0;
    let hi = map.parts.length - 1;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      const p = map.parts[mid];
      if (isEnd ? pos <= p.start : pos < p.start) hi = mid - 1;
      else if (isEnd ? pos > p.end : pos >= p.end) lo = mid + 1;
      else return { node: p.node, offset: pos - p.start };
    }
    return null;
  };
  if (end <= start) return null;
  const a = find(start, false);
  const b = find(end, true);
  if (!a || !b) return null;
  const r = document.createRange();
  r.setStart(a.node, a.offset);
  r.setEnd(b.node, b.offset);
  return r;
}

export function domRanges(root: Element | null | undefined, query: string): Range[] {
  if (!root || !query) return [];
  const map = domMap(root);
  return findText(map.text, query)
    .map((s) => rangeInMap(map, s.start, s.end))
    .filter((r): r is Range => r !== null);
}

export interface OutlineFindAdapter {
  key: string;
  docs: { id: string; text: string }[];
  reveal: (id: string) => void;
  replace: (changes: { id: string; expected: string; text: string }[]) => Promise<void>;
}

let outline: OutlineFindAdapter | null = null;
const listeners = new Set<() => void>();
export function setOutlineFindAdapter(next: OutlineFindAdapter | null, previous?: OutlineFindAdapter) {
  if (previous && outline !== previous) return;
  outline = next;
  for (const l of listeners) l();
}
export function subscribeOutlineFind(l: () => void) {
  listeners.add(l);
  return () => {
    listeners.delete(l);
  };
}
export function getOutlineFindAdapter() {
  return outline;
}
