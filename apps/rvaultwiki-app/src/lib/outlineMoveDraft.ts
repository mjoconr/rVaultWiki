import type { OutlineRev } from "../types";

/** True when every change between two revisions of an item only moved it. */
export function onlyMovesSince(revisions: OutlineRev[], base: string, current: string): boolean {
  const byId = new Map(revisions.map((rev) => [rev.id, rev]));
  const seen = new Set<string>();
  let id: string | null | undefined = current;
  while (id && id !== base) {
    if (seen.has(id)) return false;
    seen.add(id);
    const rev = byId.get(id);
    if (!rev || rev.op !== "move") return false;
    id = rev.base_rev;
  }
  return id === base && seen.size > 0;
}
