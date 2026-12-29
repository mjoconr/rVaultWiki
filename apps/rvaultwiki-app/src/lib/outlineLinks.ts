import type { LinkSpan, MountedVaultView, OutlineSummary } from "../types";

export type SharedLinkTarget =
  | { kind: "outline"; id: string; vaultId?: string; title: string }
  | { kind: "page"; id: string; vaultId: string; title: string };

export const isResolvedLink = (l: LinkSpan): boolean => Boolean(l.page_id || l.resolved);

const normalise = (s: string) => s.trim().toLowerCase();
const pageKey = (s: string) => s.trim().split(/\s+/).join(" ").toLowerCase();

function prefixedMount(name: string, mounts: MountedVaultView[]): { mount: MountedVaultView; target: string } | null {
  const colon = name.indexOf(":");
  if (colon <= 0) return null;
  const prefix = normalise(name.slice(0, colon));
  const target = name.slice(colon + 1).trim();
  const mount = mounts.find((m) => m.open && normalise(m.link_prefix) === prefix);
  return mount && target ? { mount, target } : null;
}

function inMount(mv: MountedVaultView, name: string): SharedLinkTarget | null {
  const outline = mv.outlines.find((o) => normalise(o.title) === normalise(name));
  if (outline) return { kind: "outline", id: outline.id, vaultId: mv.shared_vault_id, title: outline.title };
  const page = mv.pages.find((p) => pageKey(p.display_name) === pageKey(name));
  return page ? { kind: "page", id: page.id, vaultId: mv.shared_vault_id, title: page.display_name } : null;
}

/**
 * Resolve wiki links to outlines and mounted-vault pages. An outline takes
 * precedence over a page with the same title. Links inside a mounted vault
 * never look outside that vault.
 */
export function resolveSharedLink(
  name: string,
  vaultId: string | undefined,
  primaryOutlines: OutlineSummary[],
  mountedVaults: MountedVaultView[],
): SharedLinkTarget | null {
  if (vaultId) {
    const mv = mountedVaults.find((m) => m.shared_vault_id === vaultId);
    return mv ? inMount(mv, name) : null;
  }
  const prefixed = prefixedMount(name, mountedVaults);
  if (prefixed) return inMount(prefixed.mount, prefixed.target);
  const outline = primaryOutlines.find((o) => normalise(o.title) === normalise(name));
  return outline ? { kind: "outline", id: outline.id, title: outline.title } : null;
}

export function resolveOutlineLinks(
  links: LinkSpan[],
  vaultId: string | undefined,
  primaryOutlines: OutlineSummary[],
  mountedVaults: MountedVaultView[],
): LinkSpan[] {
  if (links.length === 0) return links;
  return links.map((l) => {
    const resolved = resolveSharedLink(l.target, vaultId, primaryOutlines, mountedVaults);
    if (resolved) return { ...l, page_id: null, resolved };
    // A cross-vault link whose mounted target is missing must not resolve to a
    // primary page with the same full name.
    if (!vaultId && l.page_id && prefixedMount(l.target, mountedVaults)) {
      return { ...l, page_id: null };
    }
    return l;
  });
}
