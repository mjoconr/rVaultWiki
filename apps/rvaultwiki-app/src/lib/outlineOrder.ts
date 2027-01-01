import type { OutlineTreeNode } from "../types";
import { dropToMove, type DropHint, type DropTreeIndex, type MoveRequest } from "./outlineDrop.ts";

/** Display-only order: blocked siblings first, preserving the order within both groups. */
export function blockedFirst(siblings: readonly OutlineTreeNode[]): OutlineTreeNode[] {
  const blocked: OutlineTreeNode[] = [];
  const rest: OutlineTreeNode[] = [];
  for (const item of siblings) {
    (item.node.status === "blocked" ? blocked : rest).push(item);
  }
  return blocked.concat(rest);
}

const isBlocked = (item: OutlineTreeNode): boolean => item.node.status === "blocked";

/**
 * Resolve a drop against the displayed order, but save only the moved item's position.
 * An item dropped into the other blocked/non-blocked group goes to the nearest edge
 * of its own group, because blocked items are always displayed first.
 */
export function displayedDropToMove(
  index: DropTreeIndex & { byId: Map<string, OutlineTreeNode> },
  dragId: string,
  hint: DropHint,
  visibleChildren?: (id: string) => string[],
  isHidden: (item: OutlineTreeNode) => boolean = () => false
): MoveRequest | null {
  const expanded = visibleChildren
    ? (id: string): string[] => {
        const shown = blockedFirst(
          visibleChildren(id).flatMap((child) => {
            const item = index.byId.get(child);
            return item ? [item] : [];
          })
        );
        return shown.map((item) => item.node.id);
      }
    : undefined;
  const req = dropToMove(index, dragId, hint, expanded);
  if (!req) return null;

  const anchorId = req.beforeId ?? req.afterId;
  // Nesting or dropping below the tree appends, which is already the end of the item's group.
  if (!anchorId) return req;
  const moved = index.byId.get(dragId);
  const anchor = index.byId.get(anchorId);
  const parent = index.byId.get(req.newParentId);
  if (!moved || !anchor || !parent) return req;
  // Within one group, saved order and displayed order are the same.
  if (isBlocked(moved) === isBlocked(anchor)) return req;

  const displayed = blockedFirst(
    parent.children.filter(
      (c) => c.node.id !== dragId && (c.node.id === anchorId || !isHidden(c))
    )
  );
  const at = displayed.findIndex((c) => c.node.id === anchorId);
  if (at < 0) return req;
  const gap = at + (req.beforeId ? 0 : 1);
  const group = (items: OutlineTreeNode[]) => items.filter((c) => isBlocked(c) === isBlocked(moved));
  const next = group(displayed.slice(gap))[0];
  if (next) return { newParentId: req.newParentId, beforeId: next.node.id, afterId: null };
  const before = group(displayed.slice(0, gap));
  const previous = before[before.length - 1];
  if (previous) return { newParentId: req.newParentId, beforeId: null, afterId: previous.node.id };
  return req;
}

/** Move one place in the displayed list, staying within the blocked or non-blocked group. */
export function displayedVerticalMove(
  siblings: readonly OutlineTreeNode[],
  parentId: string,
  id: string,
  dir: -1 | 1,
  isHidden: (item: OutlineTreeNode) => boolean = () => false
): MoveRequest | null {
  const displayed = blockedFirst(siblings.filter((c) => c.node.id === id || !isHidden(c)));
  const idx = displayed.findIndex((c) => c.node.id === id);
  if (idx < 0) return null;
  const target = displayed[idx + dir];
  if (!target || isBlocked(displayed[idx]) !== isBlocked(target)) return null;
  return {
    newParentId: parentId,
    beforeId: dir === -1 ? target.node.id : null,
    afterId: dir === 1 ? target.node.id : null,
  };
}
