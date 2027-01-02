/** Pick a photo for the outline item being edited. */
import { beginOutlineItemDrop } from "./outlineAttachmentLinks.ts";
import type { OutlineDropFile, OutlineDropTarget } from "./outlineFileDrop.ts";

/** iOS dialogs return file URLs; the attachment reader expects a filesystem path. */
export function pickedImagePath(picked: string): string {
  if (!/^file:/i.test(picked)) return picked;
  const url = new URL(picked);
  if (url.host && url.host !== "localhost") throw new Error("Couldn’t read the selected image.");
  return decodeURIComponent(url.pathname);
}

export async function pickImageForOutline(
  target: OutlineDropTarget & { nodeId: string },
  deps: {
    open(): Promise<string | string[] | null>;
    guard(): void;
    attach(target: OutlineDropTarget & { nodeId: string }, files: OutlineDropFile[]): Promise<unknown>;
    onError(e: unknown): void;
  },
): Promise<void> {
  // Opening the picker can end editing. Keep a new, empty item until the picker finishes.
  const finish = beginOutlineItemDrop({
    outlineId: target.outlineId,
    vaultId: target.vaultId,
    nodeId: target.nodeId,
  });
  try {
    deps.guard();
    const picked = await deps.open();
    if (typeof picked !== "string") return;
    deps.guard();
    await deps.attach(target, [{ name: "", mime: "", size: 0, path: pickedImagePath(picked) }]);
  } catch (e) {
    deps.onError(e);
  } finally {
    finish();
  }
}
