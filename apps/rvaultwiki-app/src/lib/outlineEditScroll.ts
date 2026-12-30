/** Geometry for keeping a focused outline row visible above the phone keyboard. */
export interface OutlineEditGeometry {
  rowTop: number;
  rowBottom: number;
  containerTop: number;
  containerBottom: number;
  viewportTop: number;
  viewportHeight: number;
  /** Top of the phone editing toolbar, if it is shown. */
  toolbarTop?: number | null;
  /** Bottom of a sticky element at the top of the outline, if present. */
  stickyBottom?: number | null;
  margin?: number;
}

export function outlineEditVisibleArea(g: OutlineEditGeometry): { top: number; bottom: number } {
  let top = Math.max(g.containerTop, g.viewportTop);
  if (g.stickyBottom != null && g.stickyBottom > top) top = g.stickyBottom;
  let bottom = Math.min(g.containerBottom, g.viewportTop + g.viewportHeight);
  if (g.toolbarTop != null) bottom = Math.min(bottom, g.toolbarTop);
  return { top, bottom };
}

/** Pixels to add to the outline's scrollTop. Zero when the row is already visible. */
export function outlineEditScrollDelta(g: OutlineEditGeometry): number {
  const { top, bottom } = outlineEditVisibleArea(g);
  if (bottom <= top) return 0;
  const margin = Math.min(g.margin ?? 12, Math.max(0, (bottom - top) / 4));
  const upper = top + margin;
  const lower = bottom - margin;
  // A row taller than the space above the keyboard cannot fit completely.
  // Keep the visible area inside the row and otherwise show its beginning.
  if (g.rowBottom - g.rowTop > lower - upper) {
    if (g.rowTop > upper) return g.rowTop - upper;
    if (g.rowBottom < lower) return g.rowBottom - lower;
    return 0;
  }
  if (g.rowBottom > lower + 0.5) return g.rowBottom - lower;
  if (g.rowTop < upper - 0.5) return g.rowTop - upper;
  return 0;
}

export interface OutlineEditPadding {
  viewportTop: number;
  viewportHeight: number;
  toolbarHeight: number;
  containerBottom: number;
  toolbarTop?: number | null;
  margin?: number;
}

/**
 * Bottom padding that lets even the last row scroll above the keyboard and toolbar.
 * Only the part of the scroll container that is actually covered needs padding:
 * the app itself may already shrink to the visual viewport.
 */
export function outlineEditBottomPadding(p: OutlineEditPadding): number {
  const margin = p.margin ?? 12;
  const viewportBottom = p.viewportTop + p.viewportHeight;
  const barTop = p.toolbarTop ?? viewportBottom - p.toolbarHeight;
  const visibleBottom = Math.min(viewportBottom, barTop);
  const overlap = Math.max(0, p.containerBottom - visibleBottom);
  return Math.ceil(Math.max(72, overlap + margin));
}
