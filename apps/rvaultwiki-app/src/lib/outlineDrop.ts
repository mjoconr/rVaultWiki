/** Pure helpers for outline drag and drop placement. */

export type DropZone = "before" | "after" | "child";

export interface DropHint {
  /** Row the pointer is over, or the outline root for the empty area below the tree. */
  targetId: string;
  zone: DropZone;
}

export interface DropTreeIndex {
  parentOf: Map<string, string | null>;
  childrenOf: Map<string, string[]>;
  rootId: string;
}

export interface MoveRequest {
  newParentId: string;
  beforeId: string | null;
  afterId: string | null;
}

/** Which zone of a row the pointer is in, from its vertical position. */
export function zoneForPointer(rowTop: number, rowHeight: number, y: number, allowChild = true): DropZone {
  const rel = rowHeight > 0 ? (y - rowTop) / rowHeight : 0.5;
  if (!allowChild) return rel < 0.5 ? "before" : "after";
  if (rel < 0.28) return "before";
  if (rel > 0.72) return "after";
  return "child";
}

export function isInSubtree(index: DropTreeIndex, candidate: string, ancestor: string): boolean {
  let cur: string | null | undefined = candidate;
  let hops = 0;
  while (cur) {
    if (cur === ancestor) return true;
    cur = index.parentOf.get(cur);
    if (++hops > 10000) break;
  }
  return false;
}

/**
 * Turn a drop hint into the move request (new parent plus before/after sibling).
 * Returns null when the drop is not allowed: into the dragged node's own
 * subtree, or onto the dragged node itself.
 */
export function dropToMove(
  index: DropTreeIndex,
  dragId: string,
  hint: DropHint,
  /** Children currently shown under a row. Empty when the row is collapsed or has none. */
  visibleChildren?: (id: string) => string[]
): MoveRequest | null {
  if (dragId === index.rootId) return null;
  const { targetId, zone } = hint;
  if (targetId === dragId) return null;
  if (zone === "child" || targetId === index.rootId) {
    if (isInSubtree(index, targetId, dragId)) return null;
    return { newParentId: targetId, beforeId: null, afterId: null };
  }
  const parent = index.parentOf.get(targetId);
  if (!parent) return null;
  if (isInSubtree(index, parent, dragId)) return null;
  if (zone === "after" && visibleChildren) {
    // The line under an expanded row sits above its children, so land there:
    // as the first visible child, not after the whole branch.
    const kids = visibleChildren(targetId).filter((id) => id !== dragId);
    if (kids.length > 0) {
      if (isInSubtree(index, targetId, dragId)) return null;
      return { newParentId: targetId, beforeId: kids[0], afterId: null };
    }
  }
  // Dropping right next to itself in the same place is a no-op, but still valid.
  return zone === "before"
    ? { newParentId: parent, beforeId: targetId, afterId: null }
    : { newParentId: parent, beforeId: null, afterId: targetId };
}

/** Outdent: the node becomes the next sibling right after its old parent. */
export function outdentMove(index: DropTreeIndex, id: string): MoveRequest | null {
  const parent = index.parentOf.get(id);
  if (!parent || parent === index.rootId) return null;
  const grand = index.parentOf.get(parent);
  if (!grand) return null;
  return { newParentId: grand, beforeId: null, afterId: parent };
}
