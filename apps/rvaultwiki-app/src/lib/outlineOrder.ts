import type { OutlineTreeNode } from "../types";

/** Display-only order: blocked siblings first, preserving the order within both groups. */
export function blockedFirst(siblings: readonly OutlineTreeNode[]): OutlineTreeNode[] {
  const blocked: OutlineTreeNode[] = [];
  const rest: OutlineTreeNode[] = [];
  for (const item of siblings) {
    (item.node.status === "blocked" ? blocked : rest).push(item);
  }
  return blocked.concat(rest);
}
