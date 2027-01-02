/**
 * Files dropped onto an outline are attached to the outline's wiki page.
 * The page is remembered by ID on the outline (synced with the vault), so later
 * drops reach the same page after the outline or the page is renamed.
 */
import type { AttachmentInfo, AttachmentSource, OutlineSummary, Page, PageRef } from "../types.ts";
import { fileKind, formatSize, videoTooLarge } from "./attachmentLimits.ts";

export interface OutlineDropFile {
  name: string;
  mime: string;
  size: number;
  blob?: Blob;
  path?: string;
}

export interface OutlineDropTarget {
  outlineId: string;
  /** Undefined for the primary vault. */
  vaultId?: string;
  /** Explicit vault id, so a vault switch can't send the file to another vault. */
  storageVaultId: string;
  generation: number;
  /** The outline item under the pointer when the file was dropped. */
  nodeId?: string;
}

export interface OutlineDropPage {
  id: string;
  title: string;
}

interface DropElement {
  closest(selector: string): DropElement | null;
  getAttribute(name: string): string | null;
}

export function fileDropTarget(el: DropElement | null): { kind: "page" } | { kind: "outline"; key: string; nodeId?: string } | null {
  if (!el) return null;
  if (el.closest(".editor, .editor-input, .page-view")) return { kind: "page" };
  const outline = el.closest("[data-outline-file-drop]");
  if (!outline || el.closest('.modal-backdrop, [role="dialog"], [role="menu"]')) return null;
  const key = outline.getAttribute("data-outline-file-drop");
  if (!key) return null;
  const row = el.closest("[data-node-id]");
  const rowOutline = row?.closest("[data-outline-file-drop]");
  const nodeId = row && rowOutline && rowOutline.getAttribute("data-outline-file-drop") === key ? row.getAttribute("data-node-id") : null;
  return nodeId ? { kind: "outline", key, nodeId } : { kind: "outline", key };
}

const titleKey = (s: string) => s.split(/\s+/u).filter(Boolean).join(" ").toLowerCase();

export function appendAttachmentLink(body: string, link: string): string {
  if (!body) return link + "\n";
  const nl = body.includes("\r\n") ? "\r\n" : "\n";
  const sep = body.endsWith(nl + nl) ? "" : body.endsWith("\n") ? nl : nl + nl;
  return body + sep + link + nl;
}

export function attachmentMarkdown(a: Pick<AttachmentInfo, "id" | "filename" | "mime_type">): string {
  return (a.mime_type.startsWith("image/") ? "!" : "") + "[" + a.filename + "](attachment:" + a.id + ")";
}

export interface OutlineDropBackend {
  listOutlines(vaultId?: string): Promise<Pick<OutlineSummary, "id" | "title" | "page_id">[]>;
  listPages(vaultId?: string): Promise<Pick<PageRef, "id" | "display_name">[]>;
  createPage(name: string, bodyMd?: string, vaultId?: string): Promise<Pick<Page, "id" | "display_name">>;
  /** Remember the outline's page by ID in the outline's own vault. */
  linkOutlinePage?(target: OutlineDropTarget, pageId: string): Promise<unknown>;
}

export type OutlineDropOutline = Pick<OutlineSummary, "title" | "page_id">;

/**
 * Use the page this outline is linked to by ID. Without a link (or if that page
 * was deleted), use the page with the outline's title in the outline's own
 * vault, or create it there, and link the outline to it. Never renames a page.
 */
export async function resolveOutlinePage(
  backend: OutlineDropBackend,
  target: OutlineDropTarget,
  guard: () => void,
  known?: OutlineDropOutline,
): Promise<{ page: OutlineDropPage; created: boolean }> {
  guard();
  let outline = known;
  if (outline === undefined) {
    const outlines = await backend.listOutlines(target.storageVaultId);
    guard();
    outline = outlines.find((o) => o.id === target.outlineId);
    if (!outline) throw new Error("This outline is no longer available, so the file wasn’t added.");
  }
  const pages = await backend.listPages(target.storageVaultId);
  guard();
  const linkedId = outline.page_id || null;
  const linked = linkedId ? pages.find((p) => p.id === linkedId) : undefined;
  if (linked) return { page: { id: linked.id, title: linked.display_name }, created: false };

  const title = outline.title;
  const key = titleKey(title);
  if (!key) throw new Error("Give this outline a title before dropping files onto it.");
  const remember = async (page: OutlineDropPage) => {
    if (!backend.linkOutlinePage || page.id === linkedId) return;
    try {
      await backend.linkOutlinePage(target, page.id);
    } catch {
      // The file still goes to this page; the next drop tries to link it again.
    }
    guard();
  };
  const byTitle = (list: Pick<PageRef, "id" | "display_name">[]) => list.find((p) => titleKey(p.display_name) === key);
  const found = async (p: Pick<PageRef, "id" | "display_name">, created: boolean) => {
    const page = { id: p.id, title: p.display_name };
    await remember(page);
    return { page, created };
  };
  const existing = byTitle(pages);
  if (existing) return found(existing, false);
  let made: Pick<Page, "id" | "display_name">;
  try {
    made = await backend.createPage(title.trim(), "", target.storageVaultId);
  } catch (e) {
    // Another writer may have created the same page in the meantime.
    guard();
    const again = await backend.listPages(target.storageVaultId).catch(() => []);
    guard();
    const raced = byTitle(again);
    if (raced) return found(raced, false);
    throw e;
  }
  guard();
  return found(made, true);
}

/** The original page was deleted and the attachment is still linked from another page. */
export class AttachmentKeptElsewhere extends Error {}

export interface OutlineDropDeps extends OutlineDropBackend {
  readAttachmentSource(path: string): Promise<AttachmentSource>;
  decode(data: string, mime: string): Blob;
  encode(data: Blob): Promise<string>;
  preparePicture(file: Blob, filename: string): Promise<{ blob: Blob; filename: string; shrunk: boolean; originalSize: number }>;
  addAttachmentBytes(pageId: string, filename: string, data: string, vaultId?: string): Promise<AttachmentInfo>;
  deleteAttachment(id: string, vaultId?: string): Promise<void>;
  appendLink(page: OutlineDropPage, target: OutlineDropTarget, link: string): Promise<void>;
  linkToItem?(target: OutlineDropTarget & { nodeId: string }, attachment: AttachmentInfo): Promise<void>;
  guard(): void;
  errorText(e: unknown): string;
}

export interface OutlineDropResult {
  page: OutlineDropPage | null;
  created: boolean;
  title: string;
  added: string[];
  notes: string[];
  errors: string[];
  bigVideos: { filename: string; size: number }[];
}

export async function dropFilesOnOutline(
  deps: OutlineDropDeps,
  target: OutlineDropTarget,
  files: OutlineDropFile[],
): Promise<OutlineDropResult> {
  deps.guard();
  const outlines = await deps.listOutlines(target.storageVaultId);
  deps.guard();
  const outline = outlines.find((o) => o.id === target.outlineId);
  if (!outline) throw new Error("This outline is no longer available, so the file wasn’t added.");
  const result: OutlineDropResult = {
    page: null,
    created: false,
    title: outline.title.trim().replace(/\s+/gu, " "),
    added: [],
    notes: [],
    errors: [],
    bigVideos: [],
  };
  for (const f of files) {
    deps.guard();
    try {
      let name = f.name;
      let mime = f.mime;
      let size = f.size;
      let blob: Blob | null = f.blob ?? null;
      if (f.path !== undefined) {
        const src = await deps.readAttachmentSource(f.path);
        name = src.filename;
        mime = src.mime_type;
        size = src.size;
        blob = src.data_b64 === null ? null : deps.decode(src.data_b64, mime);
      }
      if (!name || (name === "image.png" && f.path === undefined)) {
        name = "pasted-" + new Date().toISOString().replace(/[:.]/g, "-") + "." + (mime.split("/")[1] || "bin").replace("jpeg", "jpg");
      }
      const kind = fileKind(name, mime);
      if (kind === "video" && videoTooLarge(size)) {
        result.bigVideos.push({ filename: name, size });
        continue;
      }
      if (!blob) {
        result.errors.push("“" + name + "” is larger than 20 MB, so it can’t be stored in the vault.");
        continue;
      }
      let filename = name;
      let data = blob;
      let note = "";
      if (kind === "image") {
        const pic = await deps.preparePicture(blob, name);
        filename = pic.filename;
        data = pic.blob;
        if (pic.shrunk) note = "Shrunk “" + name + "” from " + formatSize(pic.originalSize) + " to " + formatSize(data.size) + ".";
      }
      const encoded = await deps.encode(data);
      deps.guard();
      if (!result.page) {
        const resolved = await resolveOutlinePage(deps, target, deps.guard, outline);
        result.page = resolved.page;
        result.created = resolved.created;
      }
      deps.guard();
      const a = await deps.addAttachmentBytes(result.page.id, filename, encoded, target.storageVaultId);
      try {
        deps.guard();
        await deps.appendLink(result.page, target, attachmentMarkdown(a));
      } catch (e) {
        deps.guard();
        if (!(e instanceof AttachmentKeptElsewhere)) {
          await deps.deleteAttachment(a.id, target.storageVaultId).catch(() => undefined);
        }
        throw e;
      }
      if (target.nodeId && deps.linkToItem) {
        deps.guard();
        try {
          await deps.linkToItem({ ...target, nodeId: target.nodeId }, a);
        } catch (e) {
          deps.guard();
          // The file is already linked from the wiki page, so keep it there.
          result.errors.push("“" + filename + "” was saved to the wiki page “" + result.page.title + "”, but wasn’t added to the outline item. " + deps.errorText(e));
          continue;
        }
      }
      result.added.push(filename);
      if (note) result.notes.push(note);
    } catch (e) {
      deps.guard();
      result.errors.push(deps.errorText(e));
    }
  }
  return result;
}

/** Serialise drops so two quick drops can't each create the outline's page. */
export function createDropQueue() {
  let tail: Promise<unknown> = Promise.resolve();
  return <T,>(job: () => Promise<T>): Promise<T> => {
    const next = tail.then(job, job);
    tail = next.catch(() => undefined);
    return next;
  };
}
