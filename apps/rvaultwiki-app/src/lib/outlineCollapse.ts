/** Open/closed outline items, saved on this device only. */
export type CollapseState = Record<string, boolean>;

/**
 * The key earlier versions used for this view comes first, so existing saved
 * state is still read. The same vault can be opened directly or as a mount;
 * those views also read and write each other's key.
 */
export function outlineCollapseKeys(
  outlineId: string,
  vaultId?: string,
  storageVaultId?: string,
): string[] {
  const key = (vault: string) => "rvw.outline.collapsed." + vault + "." + outlineId;
  const current = key(vaultId ?? "primary");
  if (!storageVaultId) return [current];
  const other = key(vaultId ? "primary" : storageVaultId);
  return current === other ? [current] : [current, other];
}

export function readOutlineCollapse(keys: readonly string[]): CollapseState {
  for (const key of keys) {
    try {
      const raw = localStorage.getItem(key);
      if (!raw) continue;
      const value: unknown = JSON.parse(raw);
      if (value && typeof value === "object" && !Array.isArray(value)) {
        return value as CollapseState;
      }
    } catch {
      // Try the other saved copy.
    }
  }
  return {};
}

export function writeOutlineCollapse(keys: readonly string[], value: CollapseState): void {
  const raw = JSON.stringify(value);
  for (const key of keys) {
    try {
      localStorage.setItem(key, raw);
    } catch {
      // The outline still works for this session when storage is unavailable.
    }
  }
}
