/** Geometry of the displayed text, independent of the transparent text area above it. */
export interface TextRow {
  row: number;
  start: number;
  end: number;
}

export interface TextHit {
  /** Offset in the displayed text. */
  offset: number;
  /** Displayed character directly under the pointer, or -1 outside the text. */
  char: number;
  /** Whether the pointer is on the right half of that character. */
  right: boolean;
}

interface CharBox {
  start: number;
  end: number;
  left: number;
  right: number;
  top: number;
  bottom: number;
  row: number;
}

export class EditorGeometry {
  private nodes: { node: Text; start: number }[] = [];
  private cache = new Map<number, CharBox>();
  readonly lineHeight: number;
  readonly originY: number;
  readonly left: number;

  constructor(readonly root: HTMLElement, readonly text: string) {
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    let start = 0;
    for (let n = walker.nextNode(); n; n = walker.nextNode()) {
      const node = n as Text;
      this.nodes.push({ node, start });
      start += node.data.length;
    }
    const style = getComputedStyle(root);
    const rect = root.getBoundingClientRect();
    this.lineHeight = parseFloat(style.lineHeight) || parseFloat(style.fontSize) * 1.55 || 20;
    this.originY = rect.top + root.clientTop + (parseFloat(style.paddingTop) || 0) - root.scrollTop;
    this.left = rect.left + root.clientLeft + (parseFloat(style.paddingLeft) || 0) - root.scrollLeft;
  }

  private boundary(i: number): number {
    if (i > 0 && i < this.text.length) {
      const c = this.text.charCodeAt(i);
      const p = this.text.charCodeAt(i - 1);
      if (c >= 0xdc00 && c <= 0xdfff && p >= 0xd800 && p <= 0xdbff) return i - 1;
    }
    return i;
  }

  /** The backdrop appends one extra newline, which also locates a final empty row. */
  char(index: number): CharBox {
    const i = this.boundary(Math.max(0, Math.min(index, this.text.length)));
    const cached = this.cache.get(i);
    if (cached) return cached;
    let end = Math.min(i + 1, this.text.length);
    if (end < this.text.length && this.boundary(end) !== end) end += 1;
    if (i === this.text.length) end = i;

    let lo = 0;
    let hi = this.nodes.length;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      const n = this.nodes[mid];
      if (n.start + n.node.data.length <= i) lo = mid + 1;
      else hi = mid;
    }
    const n = this.nodes[Math.min(lo, this.nodes.length - 1)];
    let rect: DOMRect | null = null;
    if (n) {
      const range = document.createRange();
      const a = Math.min(i - n.start, n.node.data.length);
      range.setStart(n.node, a);
      if (i === this.text.length) {
        range.setEnd(n.node, Math.min(a + 1, n.node.data.length));
      } else {
        range.setEnd(n.node, Math.min(end - n.start, n.node.data.length));
      }
      rect = range.getBoundingClientRect();
    }
    const top = rect?.top ?? this.originY;
    const bottom = rect?.bottom ?? top;
    const box: CharBox = {
      start: i,
      end,
      left: rect?.left ?? this.left,
      right: rect?.right ?? this.left,
      top,
      bottom,
      row: Math.max(0, Math.floor(((top + bottom) / 2 - this.originY) / this.lineHeight)),
    };
    this.cache.set(i, box);
    return box;
  }

  /** First offset whose character is on or below the given row. */
  private lowerBound(row: number): number {
    let lo = 0;
    let hi = this.text.length + 1;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (this.char(mid).row < row) lo = mid + 1;
      else hi = mid;
    }
    return lo;
  }

  row(row: number): TextRow {
    const last = this.char(this.text.length).row;
    const r = Math.max(0, Math.min(row, last));
    const start = this.lowerBound(r);
    const next = this.lowerBound(r + 1);
    return { row: r, start, end: Math.min(next, this.text.length) };
  }

  rowAt(offset: number): TextRow {
    return this.row(this.char(offset).row);
  }

  get lastRow(): number {
    return this.char(this.text.length).row;
  }

  chars(row: TextRow): CharBox[] {
    const out: CharBox[] = [];
    for (let i = row.start; i < row.end; ) {
      const c = this.char(i);
      if (this.text[c.start] === "\n") break;
      out.push(c);
      if (c.end <= i) break;
      i = c.end;
    }
    return out;
  }

  hit(x: number, y: number): TextHit {
    const row = this.row(Math.floor((y - this.originY) / this.lineHeight));
    const chars = this.chars(row);
    if (chars.length === 0) return { offset: Math.min(row.start, this.text.length), char: -1, right: false };
    let under = -1;
    for (let k = 0; k < chars.length; k += 1) {
      const c = chars[k];
      if (x >= c.left && x <= c.right && (x < c.right || k === chars.length - 1)) {
        under = k;
        break;
      }
    }
    if (under >= 0) {
      const c = chars[under];
      const right = x >= (c.left + c.right) / 2;
      return { offset: right ? c.end : c.start, char: c.start, right };
    }
    let best = row.start;
    let distance = Infinity;
    for (let k = 0; k <= chars.length; k += 1) {
      const at = k === 0 ? row.start : chars[k - 1].end;
      const bx = k === 0 ? chars[0].left : chars[k - 1].right;
      const d = Math.abs(x - bx);
      if (d < distance) {
        distance = d;
        best = at;
      }
    }
    return { offset: best, char: -1, right: false };
  }
}
