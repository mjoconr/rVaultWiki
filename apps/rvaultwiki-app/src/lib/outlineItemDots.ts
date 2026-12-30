import type { OutlineTreeNode } from "../types";

/**
 * Blue "changed since you last looked" dots on outline items.
 *
 * An item counts as changed when its current author is someone other than the
 * local user (the same author rule as the outline dot in the sidebar and tabs)
 * and it was changed after the outline was last looked at, measured from the
 * point recorded before this visit opened it.
 */

export function isOtherAuthor(author: string, localAuthor: string): boolean {
  const a = author.trim();
  return a !== "" && a.toLowerCase() !== localAuthor.trim().toLowerCase();
}

export function nodeChangedByOther(
  node: { modified_by: string; modified_at: number },
  localAuthor: string,
  seenBefore: number | null
): boolean {
  if (!isOtherAuthor(node.modified_by, localAuthor)) return false;
  if (seenBefore == null) return true;
  return node.modified_at > seenBefore;
}

export interface ChangedDotInput {
  /** Tree as displayed (deleted items left out). */
  displayRoots: OutlineTreeNode[];
  /** Same tree including deleted items, so a deletion by someone else can mark its parent. */
  fullRoots?: OutlineTreeNode[] | null;
  /** The outline root, or the zoomed item whose children are drawn. */
  activeRootId: string;
  collapsed: Record<string, boolean>;
  /** True while a search is active: every branch is drawn open. */
  searching: boolean;
  isHidden: (tn: OutlineTreeNode) => boolean;
  localAuthor: string;
  seenBefore: number | null;
}

/** Marker used for the outline title when no drawn row can carry the dot. */
export const TITLE_DOT = "__title__";

interface Indexed {
  byId: Map<string, OutlineTreeNode>;
  parentOf: Map<string, string | null>;
}

function index(roots: OutlineTreeNode[]): Indexed {
  const byId = new Map<string, OutlineTreeNode>();
  const parentOf = new Map<string, string | null>();
  const walk = (nodes: OutlineTreeNode[], parent: string | null) => {
    for (const tn of nodes) {
      byId.set(tn.node.id, tn);
      parentOf.set(tn.node.id, parent);
      walk(tn.children, tn.node.id);
    }
  };
  walk(roots, null);
  return { byId, parentOf };
}

/**
 * Rows that carry a dot. Each changed item marks itself when it is drawn, or
 * otherwise the nearest drawn ancestor (a collapsed, filtered or deleted
 * item's change shows on the closest visible row above it). Each row gets at
 * most one dot, and an expanded ancestor is not marked as well.
 */
export function changedDotRows(input: ChangedDotInput): Set<string> {
  const display = index(input.displayRoots);
  const full = input.fullRoots ? index(input.fullRoots) : display;
  const visible = new Set<string>();

  const draw = (tn: OutlineTreeNode) => {
    if (input.isHidden(tn)) return;
    visible.add(tn.node.id);
    const folded = !!input.collapsed[tn.node.id] && !input.searching;
    if (folded) return;
    for (const c of tn.children) draw(c);
  };
  const active = display.byId.get(input.activeRootId);
  if (active) for (const c of active.children) draw(c);

  const dots = new Set<string>();
  for (const tn of full.byId.values()) {
    const id = tn.node.id;
    if (id === input.activeRootId) {
      // The root itself is the title, not a row.
      if (!tn.node.deleted && nodeChangedByOther(tn.node, input.localAuthor, input.seenBefore)) {
        dots.add(TITLE_DOT);
      }
      continue;
    }
    if (!nodeChangedByOther(tn.node, input.localAuthor, input.seenBefore)) continue;
    // Only items inside the drawn subtree can be shown.
    let cur: string | null | undefined = id;
    let inside = false;
    while (cur) {
      if (cur === input.activeRootId) {
        inside = true;
        break;
      }
      cur = full.parentOf.get(cur);
    }
    if (!inside) continue;
    cur = id;
    let placed = false;
    while (cur && cur !== input.activeRootId) {
      if (visible.has(cur)) {
        dots.add(cur);
        placed = true;
        break;
      }
      cur = full.parentOf.get(cur);
    }
    if (!placed) dots.add(TITLE_DOT);
  }
  return dots;
}
