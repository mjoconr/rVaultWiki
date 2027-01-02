/** Coordinates files dropped onto outline items with the open outline editor. */
import type { OutlineLink, OutlineMutationOutcome } from "../types";

export interface OutlineAttachmentLinkParams {
  /** Explicit vault id. */
  vaultId: string;
  outlineId: string;
  id: string;
  link: OutlineLink;
}

export function attachmentLinkId(target: string): string | null {
  const match = /^attachment:([0-9a-fA-F-]{36})$/.exec(target);
  return match ? match[1] : null;
}

export interface OutlineItemAddress {
  outlineId: string;
  vaultId?: string;
  nodeId: string;
}

type Writer = () => Promise<OutlineMutationOutcome>;
type ViewHandler = (nodeId: string, write: Writer) => Promise<OutlineMutationOutcome>;

const views = new Map<string, { current: ViewHandler | null }>();
const drops = new Map<string, Set<Promise<void>>>();
const attachedItems = new Set<string>();

const viewKey = (outlineId: string, vaultId?: string) => JSON.stringify([vaultId ?? null, outlineId]);
const itemKey = (a: OutlineItemAddress) => JSON.stringify([a.vaultId ?? null, a.outlineId, a.nodeId]);

export function registerOutlineAttachmentView(
  outlineId: string,
  vaultId: string | undefined,
  handler: { current: ViewHandler | null },
): () => void {
  const key = viewKey(outlineId, vaultId);
  views.set(key, handler);
  return () => {
    if (views.get(key) === handler) views.delete(key);
  };
}

/** Remember a drop from the moment it arrives, including while the file is being read. */
export function beginOutlineItemDrop(address: OutlineItemAddress): () => void {
  const key = itemKey(address);
  let finish!: () => void;
  const done = new Promise<void>((resolve) => { finish = resolve; });
  let set = drops.get(key);
  if (!set) {
    set = new Set();
    drops.set(key, set);
  }
  set.add(done);
  return () => {
    set!.delete(done);
    if (set!.size === 0 && drops.get(key) === set) drops.delete(key);
    finish();
  };
}

export function pendingOutlineItemDrops(address: OutlineItemAddress): Promise<void>[] {
  return Array.from(drops.get(itemKey(address)) ?? []);
}

export function outlineItemReceivedAttachment(address: OutlineItemAddress): boolean {
  return attachedItems.has(itemKey(address));
}

export function markOutlineItemAttached(address: OutlineItemAddress): void {
  attachedItems.add(itemKey(address));
}

export async function linkOutlineItemAttachment(
  address: OutlineItemAddress,
  write: Writer,
): Promise<OutlineMutationOutcome> {
  const handler = views.get(viewKey(address.outlineId, address.vaultId))?.current;
  const out = handler ? await handler(address.nodeId, write) : await write();
  if (out.outcome === "conflict") {
    throw new Error("The outline item changed, so the file couldn’t be linked to it.");
  }
  if (out.node.deleted) throw new Error("This outline item is no longer available.");
  markOutlineItemAttached(address);
  return out;
}
