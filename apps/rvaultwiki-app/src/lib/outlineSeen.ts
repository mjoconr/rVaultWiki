/**
 * "Changed since you last looked" for outlines.
 * The last-seen point is stored locally on this device, per vault and outline.
 */

export interface OutlineChangeSummary {
  id: string;
  latest_local_change_at?: number | null;
  latest_other_change_at?: number | null;
}

const PREFIX = "rvw.outlineSeen.";

export function outlineSeenKey(vaultId: string | undefined, outlineId: string): string {
  return `${PREFIX}${vaultId ?? "primary"}:${outlineId}`;
}

export function readOutlineSeen(vaultId: string | undefined, outlineId: string): number | null {
  try {
    const raw = localStorage.getItem(outlineSeenKey(vaultId, outlineId));
    if (raw == null) return null;
    const n = Number(raw);
    return Number.isFinite(n) ? n : null;
  } catch {
    return null;
  }
}

export function markOutlineSeen(vaultId: string | undefined, outlineId: string, at: number): void {
  try {
    const prev = readOutlineSeen(vaultId, outlineId);
    if (prev != null && prev >= at) return;
    localStorage.setItem(outlineSeenKey(vaultId, outlineId), String(at));
  } catch {
    // Storage unavailable: the indicator simply stays off next time.
  }
}

/**
 * True when someone other than the local user changed the outline after it was
 * last opened on this device. An outline that was never opened counts as unseen.
 */
export function outlineChangedSinceSeen(
  summary: OutlineChangeSummary,
  vaultId: string | undefined,
  seenAt: number | null = readOutlineSeen(vaultId, summary.id)
): boolean {
  const other = summary.latest_other_change_at;
  if (other == null) return false;
  if (seenAt == null) return true;
  return other > seenAt;
}

/** Point to record as seen: the newest change known for the outline. */
export function seenPointFor(summary: OutlineChangeSummary, now = Date.now()): number {
  return Math.max(now, summary.latest_local_change_at ?? 0, summary.latest_other_change_at ?? 0);
}
