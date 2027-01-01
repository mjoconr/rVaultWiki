import type { MountedVaultView, OpenTab, VaultInfo } from "../types";

export interface DeleteTarget {
  id: string;
  vaultId?: string;
  title: string;
}

/** Plain-language message for a delete that did not happen. */
export function deletePageError(e: unknown, target: DeleteTarget): string {
  const raw = typeof e === "string" ? e : e instanceof Error ? e.message : "";
  const text = raw.toLowerCase();
  let reason = "Check that the vault is unlocked and try again.";
  if (text.includes("mounted vault not found") || text.includes("mounted vault is not open")) {
    reason = "The shared vault isn't open. Unlock or reopen the shared vault and try again.";
  } else if (text.includes("locked") || text.includes("not open")) {
    reason = "The vault is locked. Unlock it and try again.";
  } else if (text.includes("not found")) {
    reason = target.vaultId
      ? "The page couldn't be found in its shared vault."
      : "The page couldn't be found in this vault.";
  } else if (text.includes("read-only") || text.includes("read only") || text.includes("permission") || text.includes("not allowed")) {
    reason = "You don't have permission to delete pages in this vault.";
  } else if (text.includes("access ended")) {
    reason = "You no longer have access to this shared vault.";
  } else if (text.includes("no space") || text.includes("disk full")) {
    reason = "There isn't enough disk space. Free some space and try again.";
  }
  return `Couldn't delete “${target.title}”. ${reason}`;
}

export function withoutDeletedPageTab(tabs: OpenTab[], target: Pick<DeleteTarget, "id" | "vaultId">): OpenTab[] {
  return tabs.filter(
    (t) => !(t.kind === "page" && t.id === target.id && (t.vaultId || undefined) === (target.vaultId || undefined)),
  );
}

export interface DeletePageContext {
  deletePage: (id: string, vaultId?: string) => Promise<VaultInfo>;
  /** Remove the deleted page from every local list and tab immediately. */
  removeLocally: (target: DeleteTarget, vault: VaultInfo) => void;
  /** Reload the primary and mounted page lists. */
  refresh: () => Promise<void>;
  /** Open another page or show the empty view. */
  openNext: (target: DeleteTarget, vault: VaultInfo) => Promise<void>;
  error: (message: string) => void;
}

/** Delete only from the vault that owns the page. Nothing in the view changes unless that succeeds. */
export async function performDeletePage(target: DeleteTarget, ctx: DeletePageContext): Promise<boolean> {
  let vault: VaultInfo;
  try {
    vault = await ctx.deletePage(target.id, target.vaultId);
  } catch (e) {
    ctx.error(deletePageError(e, target));
    return false;
  }
  ctx.removeLocally(target, vault);
  try {
    await ctx.refresh();
  } catch {
    ctx.error(`“${target.title}” was deleted, but the page list couldn't be refreshed. Reopen the vault to update it.`);
  }
  try {
    await ctx.openNext(target, vault);
  } catch {
    ctx.error(`“${target.title}” was deleted, but another page couldn't be opened. Choose a page from the list.`);
  }
  return true;
}

export function mountsWithoutPage(mounts: MountedVaultView[], target: Pick<DeleteTarget, "id" | "vaultId">): MountedVaultView[] {
  if (!target.vaultId) return mounts;
  return mounts.map((m) => {
    if (m.shared_vault_id !== target.vaultId) return m;
    const pages = m.pages.filter((p) => p.id !== target.id);
    return {
      ...m,
      pages,
      default_page_id: m.default_page_id === target.id ? (pages[0]?.id ?? null) : m.default_page_id,
    };
  });
}
