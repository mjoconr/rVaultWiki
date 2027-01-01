/** Pure helpers for undoing an outline move (drag, reorder, indent, outdent). */
import type { MoveRequest } from "./outlineDrop";

/** Enough of the outline tree to find an item's parent and siblings. */
export interface UndoTreeIndex {
  parentOf: Map<string, string | null>;
  childrenOf: Map<string, string[]>;
}

/** Where an item sat among its siblings. */
export interface OutlineSpot {
  parentId: string;
  /** Sibling just above it, or null when it was first. */
  prevId: string | null;
  /** Sibling just below it, or null when it was last. */
  nextId: string | null;
}

/** One saved move that can be put back. */
export interface OutlineMoveRecord {
  nodeId: string;
  /** Place before the move. */
  from: OutlineSpot;
  /** Parent and order key right after the move, to notice a later change of place. */
  movedParentId: string;
  movedOrderKey: string;
}

export type UndoPlan = { ok: true; req: MoveRequest } | { ok: false; reason: string };

/** Current place of an item, or null for the outline root or an unknown item. */
export function spotOf(index: UndoTreeIndex, id: string): OutlineSpot | null {
  const parentId = index.parentOf.get(id);
  if (!parentId) return null;
  const sibs = index.childrenOf.get(parentId) ?? [];
  const i = sibs.indexOf(id);
  if (i < 0) return null;
  return {
    parentId,
    prevId: i > 0 ? sibs[i - 1] : null,
    nextId: i < sibs.length - 1 ? sibs[i + 1] : null,
  };
}

function inSubtree(index: UndoTreeIndex, candidate: string, ancestor: string): boolean {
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
 * Work out the move that puts an item back where it was before rec's move.
 * Refuses when the item has changed place since (someone else moved it), is
 * gone, or its old parent is gone. Children travel with the item.
 */
export function planUndoMove(
  index: UndoTreeIndex,
  rec: OutlineMoveRecord,
  current: { parent_id: string | null; order_key: string; deleted?: boolean } | undefined
): UndoPlan {
  if (!current || current.deleted || !index.parentOf.has(rec.nodeId)) {
    return { ok: false, reason: "Could not undo the move: the item is no longer in the outline." };
  }
  const curParent = index.parentOf.get(rec.nodeId);
  if (curParent !== rec.movedParentId || current.order_key !== rec.movedOrderKey) {
    return { ok: false, reason: "Could not undo the move: the item has been moved again since." };
  }
  const { parentId, prevId, nextId } = rec.from;
  if (!index.parentOf.has(parentId)) {
    return { ok: false, reason: "Could not undo the move: its old parent is no longer in the outline." };
  }
  if (inSubtree(index, parentId, rec.nodeId)) {
    return { ok: false, reason: "Could not undo the move: its old parent is now inside it." };
  }
  const kids = (index.childrenOf.get(parentId) ?? []).filter((id) => id !== rec.nodeId);
  if (prevId && kids.includes(prevId)) return { ok: true, req: { newParentId: parentId, beforeId: null, afterId: prevId } };
  if (nextId && kids.includes(nextId)) return { ok: true, req: { newParentId: parentId, beforeId: nextId, afterId: null } };
  if (!prevId && kids.length > 0) return { ok: true, req: { newParentId: parentId, beforeId: kids[0], afterId: null } };
  return { ok: true, req: { newParentId: parentId, beforeId: null, afterId: null } };
}

/** True for a focused element that takes typing, where Cmd/Ctrl+Z must stay text undo. */
export function isTypingTarget(el: unknown): boolean {
  if (!el || typeof el !== "object") return false;
  const e = el as { tagName?: string; isContentEditable?: boolean; type?: string };
  if (e.isContentEditable) return true;
  const tag = (e.tagName ?? "").toUpperCase();
  if (tag === "TEXTAREA" || tag === "SELECT") return true;
  if (tag === "INPUT") {
    const t = (e.type ?? "text").toLowerCase();
    return !["checkbox", "radio", "button", "submit", "reset", "range", "color", "file"].includes(t);
  }
  return false;
}

/** Cmd+Z on Mac, Ctrl+Z elsewhere; not redo (Shift) or other chords. */
export function isUndoShortcut(
  e: { key: string; metaKey: boolean; ctrlKey: boolean; shiftKey: boolean; altKey: boolean },
  mac: boolean
): boolean {
  if (e.key.toLowerCase() !== "z" || e.shiftKey || e.altKey) return false;
  return mac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
}
