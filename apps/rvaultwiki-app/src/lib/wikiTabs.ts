import type { OpenTab, UiState } from "../types";

/** The single outline remembered outside the saved wiki tabs. Only identifiers are stored here. */
export interface RememberedOutline {
  id: string;
  vaultId?: string;
  active: boolean;
}

const lastOutlineKey = (vaultId: string) => "rvw.lastOutline." + vaultId;

export function outlineKey(id: string, vaultId?: string): string {
  return `outline:${vaultId ?? "primary"}:${id}`;
}

export function readLastOutline(vaultId: string): RememberedOutline | null {
  try {
    const raw = localStorage.getItem(lastOutlineKey(vaultId));
    if (!raw) return null;
    const v: unknown = JSON.parse(raw);
    if (!v || typeof v !== "object") return null;
    const o = v as Partial<RememberedOutline>;
    if (typeof o.id !== "string" || !o.id) return null;
    if (o.vaultId !== undefined && typeof o.vaultId !== "string") return null;
    return { id: o.id, vaultId: o.vaultId || undefined, active: o.active === true };
  } catch {
    return null;
  }
}

export function writeLastOutline(vaultId: string, outline: RememberedOutline | null): boolean {
  try {
    const key = lastOutlineKey(vaultId);
    if (!outline) localStorage.removeItem(key);
    else {
      const value: RememberedOutline = { id: outline.id, active: outline.active };
      if (outline.vaultId) value.vaultId = outline.vaultId;
      const raw = JSON.stringify(value);
      if (localStorage.getItem(key) !== raw) localStorage.setItem(key, raw);
    }
    return true;
  } catch {
    // The outline still works for this session when storage is unavailable.
    return false;
  }
}

export function isOutlineTabId(id: string): boolean {
  return id.startsWith("outline:");
}

/** Keep all wiki-page tabs and restore at most one outline as the main-area view. */
export function restoreWikiNavigation(
  ui: UiState,
  remembered: RememberedOutline | null,
): { extras: OpenTab[]; activeKey: string | null; outline: OpenTab | null; migrated: boolean } {
  const saved = Array.isArray(ui.open_extra_tabs) ? ui.open_extra_tabs : [];
  const valid: OpenTab[] = saved
    .filter((t) => t && t.key && t.id && (t.kind === "page" || t.kind === "outline"))
    .map((t) => ({
      key: t.key,
      kind: t.kind,
      id: t.id,
      vaultId: t.vault_id ?? undefined,
      title: t.title || t.id,
      mountName: t.mount_name ?? undefined,
    }));
  const wiki = valid.filter((t) => t.kind === "page" && !isOutlineTabId(t.key));
  const legacy = valid.filter((t) => t.kind === "outline" || isOutlineTabId(t.key));
  const savedActive = ui.active_extra_tab_key ?? null;
  const migrated =
    saved.some((t) => t && (t.kind === "outline" || (typeof t.key === "string" && isOutlineTabId(t.key)))) ||
    (savedActive !== null && isOutlineTabId(savedActive));

  let outline: OpenTab | null =
    legacy.find((t) => t.key === savedActive && t.kind === "outline") ?? null;
  if (!outline && remembered) {
    outline = {
      key: outlineKey(remembered.id, remembered.vaultId),
      kind: "outline",
      id: remembered.id,
      vaultId: remembered.vaultId,
      title: "Outline",
    };
  }

  let activeKey: string | null = null;
  if (savedActive && wiki.some((t) => t.key === savedActive)) {
    activeKey = savedActive;
  } else if (savedActive && isOutlineTabId(savedActive)) {
    if (outline?.key === savedActive) activeKey = savedActive;
  } else if (remembered?.active && outline && !savedActive) {
    activeKey = outline.key;
  } else if (savedActive && !isOutlineTabId(savedActive)) {
    // Preserve the previous restoration behaviour for other saved page keys.
    activeKey = savedActive;
  }

  return {
    extras: outline ? [...wiki, outline] : wiki,
    activeKey,
    outline,
    migrated,
  };
}

/** Opening an outline replaces the previous outline and leaves every wiki tab intact. */
export function withSingleOutline(prev: OpenTab[], outline: OpenTab): OpenTab[] {
  const existing = prev.find((t) => t.kind === "outline" && t.key === outline.key);
  const next: OpenTab = existing
    ? {
        ...existing,
        title: outline.title || existing.title,
        mountName: outline.mountName ?? existing.mountName,
      }
    : outline;
  if (
    existing &&
    prev.every((t) => t.kind !== "outline" || t === existing) &&
    next.title === existing.title &&
    next.mountName === existing.mountName
  ) {
    return prev;
  }
  return [...prev.filter((t) => t.kind !== "outline"), next];
}
