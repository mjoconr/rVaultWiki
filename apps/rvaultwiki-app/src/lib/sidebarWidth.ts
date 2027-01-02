/** Desktop sidebar width, dragged by its right edge and saved on this device only. */
export const SIDEBAR_WIDTH_KEY = "rvw.sidebar.width";
export const SIDEBAR_MIN_WIDTH = 160;
export const SIDEBAR_MAX_WIDTH = 600;
/** Room always left for the page beside the sidebar. */
export const SIDEBAR_PAGE_MIN_WIDTH = 360;
/** Arrow-key step on the resize handle. */
export const SIDEBAR_KEY_STEP = 16;

/** Keep the sidebar and the page both usable in a window of `viewport` pixels. */
export function clampSidebarWidth(width: number, viewport?: number): number {
  let max = SIDEBAR_MAX_WIDTH;
  if (viewport !== undefined && Number.isFinite(viewport)) {
    max = Math.min(max, viewport - SIDEBAR_PAGE_MIN_WIDTH);
  }
  max = Math.max(SIDEBAR_MIN_WIDTH, max);
  if (!Number.isFinite(width)) return SIDEBAR_MIN_WIDTH;
  return Math.round(Math.min(max, Math.max(SIDEBAR_MIN_WIDTH, width)));
}

/** The saved width, or null when none was saved (the stylesheet default applies). */
export function readSidebarWidth(): number | null {
  try {
    const raw = localStorage.getItem(SIDEBAR_WIDTH_KEY);
    if (!raw) return null;
    const value = Number(raw);
    if (!Number.isFinite(value) || value <= 0) return null;
    return clampSidebarWidth(value);
  } catch {
    return null;
  }
}

/** Save a width, or forget it (null) to go back to the default. */
export function writeSidebarWidth(width: number | null): void {
  try {
    if (width === null) localStorage.removeItem(SIDEBAR_WIDTH_KEY);
    else localStorage.setItem(SIDEBAR_WIDTH_KEY, String(clampSidebarWidth(width)));
  } catch {
    // ignore quota/private-mode storage errors
  }
}

/** Width for a drag that started at `startX` with the sidebar `startWidth` wide. */
export function dragSidebarWidth(startWidth: number, startX: number, x: number, viewport?: number): number {
  return clampSidebarWidth(startWidth + (x - startX), viewport);
}
