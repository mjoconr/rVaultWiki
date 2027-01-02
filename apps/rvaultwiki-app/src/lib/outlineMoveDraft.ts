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

/** Moves and added attachments keep the item's text, so an open text edit can still be saved. */
export function onlyMovesOrAttachmentsSince(revisions: OutlineRev[], base: string, current: string): boolean {
  const byId = new Map(revisions.map((rev) => [rev.id, rev]));
  const seen = new Set<string>();
  let id: string | null | undefined = current;
  let attachments = 0;
  while (id && id !== base) {
    if (seen.has(id)) return false;
    seen.add(id);
    const rev = byId.get(id);
    if (!rev) return false;
    if (rev.op !== "move") {
      const before = rev.prev_links;
      const after = rev.new_links;
      const added =
        rev.op === "edit" &&
        rev.prev_text === rev.new_text &&
        Array.isArray(before) && Array.isArray(after) &&
        after.length === before.length + 1 &&
        before.every((l, i) => l.label === after[i].label && l.target === after[i].target) &&
        /^(attachment:|https?:\/\/)/.test(after[after.length - 1].target);
      if (!added) return false;
      attachments++;
    }
    id = rev.base_rev;
  }
  return id === base && attachments > 0;
}
