import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { backend, errorText } from "../api";
import { setOutlineFindAdapter } from "../lib/find";
import { FindButton } from "./FindButton";
import type {
  OutlineLink,
  OutlineNode,
  OutlinePruneReport,
  OutlineMutationOutcome,
  OutlineStatus,
  OutlineTree,
  OutlineTreeNode,
} from "../types";
import { OutlineTimeline } from "./OutlineTimeline";
import { SealedSecretsPanel } from "./SealedSecretsPanel";
import { Modal } from "./Modal";
import { ContextMenu, type MenuItem } from "./ContextMenu";
import { guardOutlineTouchSelection } from "../lib/outlineTouchSelection";
import { OutlineStatusPopup, STATUS_MARKS } from "./OutlineStatusPopup";
import { confirmDialog, isPromptDialogOpen } from "./PromptDialog";
import { splitOutlineText, classifyLinkTarget, storedLinkTarget } from "../lib/outlineTextLinks";
import { resolveSharedLink } from "../lib/outlineLinks";
import {
  buildTagTargets,
  filterTagTargets,
  insertTag,
  parseTagLink,
  resolveTagInItem,
  sameLinks,
  tagSlug,
  tagQueryAt,
  withTagLinks,
  type TagTarget,
} from "../lib/outlineTags";
import { outlineEditBottomPadding, outlineEditScrollDelta, type OutlineEditGeometry } from "../lib/outlineEditScroll";
import {
  outdentMove,
  zoneForPointer,
  type DropHint,
  type DropTreeIndex,
} from "../lib/outlineDrop";
import { changedDotRows, TITLE_DOT } from "../lib/outlineItemDots";
import {
  outlineCollapseKeys,
  readOutlineCollapse,
  writeOutlineCollapse,
  type CollapseState,
} from "../lib/outlineCollapse";
import { blockedFirst, displayedDropToMove, displayedVerticalMove } from "../lib/outlineOrder";
import {
  isTypingTarget,
  isUndoShortcut,
  planUndoMove,
  spotOf,
  type OutlineMoveRecord,
  type OutlineSpot,
} from "../lib/outlineUndo";
import { OutlineEditingFlag, outlineIsBeingEdited } from "../lib/outlineEditingFlag";
import { onlyMovesOrAttachmentsSince, onlyMovesSince } from "../lib/outlineMoveDraft";
import {
  attachmentLinkId,
  outlineItemReceivedAttachment,
  pendingOutlineItemDrops,
  registerOutlineAttachmentView,
} from "../lib/outlineAttachmentLinks";

interface EditSession {
  id: string;
  text: string;
  savedText: string;
  /** The previous save failed; stop the next move so the person can review the text. */
  needsReview?: boolean;
}

class MoveStopped extends Error {}

/** Alt+Shift+Up / Alt+Shift+Down moves the item being edited. */
function isMoveShortcut(e: {
  key: string;
  altKey?: boolean;
  shiftKey?: boolean;
  metaKey?: boolean;
  ctrlKey?: boolean;
}): boolean {
  return (e.key === "ArrowUp" || e.key === "ArrowDown") && !!e.altKey && !!e.shiftKey && !e.metaKey && !e.ctrlKey;
}

interface Props {
  vaultId?: string;
  /** Actual vault id, including when the vault is opened directly. */
  storageVaultId?: string;
  outlineId: string;
  mountName?: string;
  isOwner: boolean;
  phone?: boolean;
  refreshTick?: number;
  onOutlineChanged?: () => void;
  onRootTitleChange?: (title: string) => void;
  onOpenArchivedPage?: (pageId: string, vaultId?: string) => void;
  onToast?: (msg: ReactNode) => void;
  /** Called after this outline was deleted, so the tab can be closed. */
  onOutlineDeleted?: () => void;
  /** Open a wiki page or outline that an item links to. */
  onOpenLinked?: (target: LinkedTarget) => void;
  /**
   * Last-looked point recorded before this visit opened the outline. Item dots
   * compare against it, because opening the outline marks it seen straight away.
   * Undefined means the caller does not track it, and no item dots are shown.
   */
  seenBeforeOpen?: number | null;
  /** Author name this device writes as in this vault ("Owner" unless a member label is set). */
  localAuthor?: string;
  onFind?: () => void;
  onSaveAttachment?: (id: string, filename: string) => Promise<void>;
  onAddImage?: (nodeId: string) => Promise<void>;
}

export type LinkedTarget =
  | { kind: "outline"; id: string; vaultId?: string; title?: string }
  | { kind: "page"; id: string; vaultId?: string }
  | { kind: "node"; id: string; outlineId: string; vaultId?: string };

/** Node to highlight after opening another outline from a node link. */
let pendingNodeHighlight: string | null = null;

/** Show one outline item, as when opening a result from global search. */
export function showOutlineItem(id: string) {
  pendingNodeHighlight = id;
  window.dispatchEvent(new Event("rvw-show-outline-item"));
}

/** How many recent outline moves can be undone. */
const MOVE_UNDO_LIMIT = 20;

const IS_MAC_LIKE = typeof navigator !== "undefined" && /Mac|iPhone|iPad|iPod/.test(navigator.platform || navigator.userAgent);

const STATUSES: OutlineStatus[] = ["open", "decided", "done", "blocked", "info"];

const LONG_PRESS_MS = 500;
/** Hold synced outline refreshes while an edit is focused and typing is recent. */
const HOLD_REFRESH_IDLE_MS = 5000;
const LONG_PRESS_MOVE_PX = 10;

function countDescendants(tn: OutlineTreeNode): number {
  return tn.children.reduce((n, c) => n + 1 + countDescendants(c), 0);
}

function countStatus(tn: OutlineTreeNode, status: OutlineStatus): number {
  return tn.children.reduce(
    (n, c) => n + (c.node.status === status ? 1 : 0) + countStatus(c, status),
    0
  );
}

/** A done item stays visible while it still has an unfinished item below it. */
function hasUnfinishedDescendant(tn: OutlineTreeNode): boolean {
  return tn.children.some((c) => c.node.status !== "done" || hasUnfinishedDescendant(c));
}

function subtreeMatches(tn: OutlineTreeNode, q: string): boolean {
  if (tn.node.text.toLowerCase().includes(q)) return true;
  return tn.children.some((c) => subtreeMatches(c, q));
}

function formatRelative(ms: number): string {
  const diff = Math.max(0, Date.now() - ms);
  const s = Math.floor(diff / 1000);
  if (s < 60) return "just now";
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ago`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h ago`;
  return `${Math.floor(h / 24)}d ago`;
}

function formatExactLocal(ms: number): string {
  try {
    return new Intl.DateTimeFormat(undefined, {
      year: "numeric",
      month: "short",
      day: "numeric",
      hour: "2-digit",
      minute: "2-digit",
      timeZoneName: "short",
    }).format(new Date(ms));
  } catch {
    return new Date(ms).toLocaleString();
  }
}

function wordCount(text: string): number {
  const cleaned = text.replace(/\[\[secret:[^\]]+\]\]/g, "").trim();
  if (!cleaned) return 0;
  return cleaned.split(/\s+/).filter(Boolean).length;
}

function hasMultiSentence(text: string): boolean {
  const cleaned = text.replace(/\[\[secret:[^\]]+\]\]/g, "").trim();
  const matches = cleaned.match(/[.!?]+\s+[A-Z0-9]/g);
  return !!matches && matches.length > 0;
}

/** Render node text with links clickable and `[[secret:ssec_...|Label]]` folded into masked chips. */
function NodeTextDisplay({
  text,
  onClickText,
  onClickSecret,
  onOpenUrl,
  onOpenWiki,
  onOpenNode,
  onOpenTag,
  tagLinks,
  tagTargets,
}: {
  text: string;
  onClickText: () => void;
  onClickSecret: (secretId: string) => void;
  onOpenUrl: (url: string) => void;
  onOpenWiki: (target: string) => void;
  onOpenNode: (nodeId: string) => void;
  onOpenTag?: (tag: string) => void;
  /** The item's stored links, which can hold @ tag links with the target's ID. */
  tagLinks?: OutlineLink[];
  /** Current pages and outlines, so a renamed @ tag target shows its new name. */
  tagTargets?: TagTarget[] | null;
}) {
  const parts = splitOutlineText(text);
  const stop = (e: React.SyntheticEvent) => {
    e.stopPropagation();
  };
  return (
    <span className="outline-node-text" onClick={onClickText}>
      {parts.map((part, idx) => {
        switch (part.kind) {
          case "secret":
            return (
              <button
                key={idx}
                type="button"
                className="sealed-chip"
                onClick={(e) => {
                  e.stopPropagation();
                  onClickSecret(part.id);
                }}
                title="Open sealed secret"
              >
                🔒 {part.label}
              </button>
            );
          case "url":
            return (
              <a
                key={idx}
                href={part.value}
                className="outline-inline-link"
                title={part.value}
                onPointerDown={stop}
                onClick={(e) => {
                  e.preventDefault();
                  e.stopPropagation();
                  onOpenUrl(part.value);
                }}
              >
                {part.value}
              </a>
            );
          case "wiki":
            return (
              <button
                key={idx}
                type="button"
                className="outline-inline-link outline-wiki-link"
                title={`Open ${part.target}`}
                onPointerDown={stop}
                onClick={(e) => {
                  e.stopPropagation();
                  onOpenWiki(part.target);
                }}
              >
                {part.value}
              </button>
            );
          case "tag": {
            const shown = tagTargets ? resolveTagInItem(part.tag, tagLinks ?? [], tagTargets).display : part.value;
            return (
              <button
                key={idx}
                type="button"
                className="outline-inline-link outline-tag-link"
                title={`Open ${shown}`}
                onPointerDown={stop}
                onClick={(e) => {
                  e.stopPropagation();
                  onOpenTag?.(part.tag);
                }}
              >
                {shown}
              </button>
            );
          }
          case "node":
            return (
              <button
                key={idx}
                type="button"
                className="outline-inline-link outline-node-link"
                title="Go to this item"
                onPointerDown={stop}
                onClick={(e) => {
                  e.stopPropagation();
                  onOpenNode(part.value);
                }}
              >
                {part.value}
              </button>
            );
          default:
            return <span key={idx}>{part.value}</span>;
        }
      })}
    </span>
  );
}

interface FlatIndex {
  byId: Map<string, OutlineTreeNode>;
  parentOf: Map<string, string | null>;
  siblingsOf: Map<string, OutlineTreeNode[]>;
  allIds: string[];
  childrenOf: Map<string, string[]>;
}

function useAttachmentData(id: string, load: boolean) {
  const [data, setData] = useState<{ id: string; url: string | null; error: string | null } | null>(null);
  useEffect(() => {
    if (!load) return;
    let alive = true;
    void backend.attachmentDataUrl(id).then((url) => {
      if (alive) setData({ id, url, error: null });
    }).catch((e) => {
      if (alive) setData({ id, url: null, error: errorText(e) });
    });
    return () => { alive = false; };
  }, [id, load]);
  return data?.id === id ? data : { id, url: null, error: null };
}

function OutlineAttachmentThumbnail({ id, label }: { id: string; label: string }) {
  const { url } = useAttachmentData(id, /\.(png|jpe?g|gif|webp|svg|bmp|avif)$/i.test(label));
  return url?.startsWith("data:image/") ? <img className="outline-attachment-thumb" src={url} alt="" draggable={false} /> : <>📎</>;
}

function OutlineAttachmentPreview({ id, label, onClose, onSave }: {
  id: string;
  label: string;
  onClose: () => void;
  onSave?: (id: string, filename: string) => Promise<void>;
}) {
  const { url, error } = useAttachmentData(id, true);
  const [saveError, setSaveError] = useState<string | null>(null);
  return (
    <Modal title={label} onClose={onClose} wide>
      {error || saveError ? <p className="error">{error || saveError}</p> : null}
      {url?.startsWith("data:image/") ? <img className="outline-attachment-preview" src={url} alt={label} /> :
        !error && <p>{url ? "Save this file to open it." : "Loading…"}</p>}
      <div className="row gap-sm">
        {onSave && (
          <button type="button" onClick={() => {
            setSaveError(null);
            void onSave(id, label).catch((e) => setSaveError(errorText(e)));
          }}>Save As…</button>
        )}
        <button type="button" onClick={onClose}>Close</button>
      </div>
    </Modal>
  );
}

function indexTree(roots: OutlineTreeNode[]): FlatIndex {
  const byId = new Map<string, OutlineTreeNode>();
  const parentOf = new Map<string, string | null>();
  const siblingsOf = new Map<string, OutlineTreeNode[]>();
  const childrenOf = new Map<string, string[]>();
  const allIds: string[] = [];

  const walk = (nodes: OutlineTreeNode[], parentId: string | null) => {
    if (parentId) childrenOf.set(parentId, nodes.map((n) => n.node.id));
    for (const tn of nodes) {
      byId.set(tn.node.id, tn);
      parentOf.set(tn.node.id, parentId);
      siblingsOf.set(tn.node.id, nodes);
      allIds.push(tn.node.id);
      walk(tn.children, tn.node.id);
    }
  };
  walk(roots, null);
  return { byId, parentOf, siblingsOf, allIds, childrenOf };
}

/** Places held updates beside the title without changing the header's layout. */
function OutlineUpdatesPill({ count, onApply }: { count: number; onApply: () => void }) {
  const ref = useRef<HTMLButtonElement>(null);

  useLayoutEffect(() => {
    const pill = ref.current;
    const group = pill?.parentElement;
    if (!pill || !group) return;
    const headings = () =>
      Array.from(group.querySelectorAll<HTMLElement>(":scope > .shared-badge, :scope > .outline-title"));
    const clearMasks = (elements: HTMLElement[]) => {
      for (const el of elements) {
        el.style.removeProperty("mask-image");
        el.style.removeProperty("-webkit-mask-image");
      }
    };
    let masked: HTMLElement[] = [];
    const resize = new ResizeObserver(() => place());

    function place() {
      if (!pill || !group) return;
      clearMasks(masked);
      masked = [];
      pill.classList.remove("is-compact");
      const g = group.getBoundingClientRect();
      const elements = headings();
      const anchor = elements[elements.length - 1];
      const height = pill.offsetHeight;
      const gap = document.documentElement.classList.contains("phone-layout") ? 6 : 8;
      const lines: { right: number; center: number; top: number; bottom: number }[] = [];
      if (anchor) {
        const range = document.createRange();
        range.selectNodeContents(anchor);
        for (const r of Array.from(range.getClientRects())) {
          if (!r.width || !r.height) continue;
          const center = (r.top + r.bottom) / 2;
          const line = lines.find((l) => {
            const overlap = Math.min(l.bottom, r.bottom) - Math.max(l.top, r.top);
            return overlap > Math.min(l.bottom - l.top, r.height) / 2;
          });
          if (line) line.right = Math.max(line.right, r.right);
          else lines.push({ right: r.right, center, top: r.top, bottom: r.bottom });
        }
      }
      const findSpace = () =>
        [...lines].reverse().find((l) => Math.max(0, l.right - g.left + gap) + pill.offsetWidth <= g.width);
      let line = findSpace();
      if (lines.length > 0 && !line) {
        // Use a smaller label when the title leaves little room, especially on iPhone.
        pill.classList.add("is-compact");
        line = findSpace();
      }
      const width = pill.offsetWidth;
      const fits = lines.length === 0 || line !== undefined;
      line ??= lines[0];
      const maxLeft = Math.max(0, g.width - width);
      const left = fits ? (line ? Math.max(0, line.right - g.left + gap) : 0) : maxLeft;
      const center = line ? line.center - g.top : g.height / 2;
      const top =
        g.height < height
          ? (g.height - height) / 2
          : Math.max(0, Math.min(center - height / 2, g.height - height));
      pill.style.left = `${left}px`;
      pill.style.top = `${top}px`;

      if (!fits) {
        for (const el of elements) {
          const r = el.getBoundingClientRect();
          const x = g.left + left - r.left;
          const y1 = g.top + top - r.top;
          const y2 = y1 + height;
          if (r.right <= g.left + left || r.left >= g.left + left + width || y2 <= 0 || y1 >= r.height) continue;
          // Hide only the part behind the pill; masking does not change layout.
          const mask = [
            `linear-gradient(to right, #000 ${Math.max(0, x - 10)}px, transparent ${Math.max(0, x - 2)}px)`,
            `linear-gradient(to bottom, #000 ${y1}px, transparent ${y1}px)`,
            `linear-gradient(to bottom, transparent ${y2}px, #000 ${y2}px)`,
          ].join(", ");
          el.style.setProperty("mask-image", mask);
          el.style.setProperty("-webkit-mask-image", mask);
          masked.push(el);
        }
      }
    }

    const observe = () => {
      resize.disconnect();
      resize.observe(group);
      resize.observe(pill);
      headings().forEach((el) => resize.observe(el));
    };
    place();
    observe();
    const mutations = new MutationObserver(() => {
      observe();
      place();
    });
    mutations.observe(group, { childList: true, subtree: true, characterData: true });
    return () => {
      resize.disconnect();
      mutations.disconnect();
      clearMasks(masked);
    };
  }, [count]);

  const label = `${count} update${count === 1 ? "" : "s"} waiting`;
  return (
    <button
      ref={ref}
      type="button"
      className="outline-updates-pill"
      title={label}
      aria-label={label}
      onMouseDown={(e) => e.preventDefault()}
      onPointerDown={(e) => e.preventDefault()}
      onClick={onApply}
    >
      <span className="outline-updates-full">{label}</span>
      <span className="outline-updates-compact" aria-hidden="true">↻ {count}</span>
    </button>
  );
}

export function OutlineView(p: Props) {
  const collapseKeys = outlineCollapseKeys(p.outlineId, p.vaultId, p.storageVaultId);
  const collapseIdentity = JSON.stringify(collapseKeys);
  const [tree, setTree] = useState<OutlineTree | null>(null);
  // Same tree with deleted items, used only to place dots for deletions by others.
  const [fullTree, setFullTree] = useState<OutlineTree | null>(null);
  const [loading, setLoading] = useState(true);
  const [err, setErr] = useState<string | null>(null);
  const [pendingSecretsCount, setPendingSecretsCount] = useState(0);

  const [collapseData, setCollapseData] = useState(() => ({
    identity: collapseIdentity,
    value: readOutlineCollapse(collapseKeys),
  }));
  let shownCollapseData = collapseData;
  if (collapseData.identity !== collapseIdentity) {
    shownCollapseData = { identity: collapseIdentity, value: readOutlineCollapse(collapseKeys) };
    setCollapseData(shownCollapseData);
  }
  const collapsed = shownCollapseData.value;
  // Actions that wait for a save must update the latest state, not the copy
  // from the render in which they started.
  const latestCollapse = useRef(shownCollapseData);
  if (latestCollapse.current.identity !== collapseIdentity) {
    latestCollapse.current = shownCollapseData;
  }
  const currentCollapsed = (): CollapseState =>
    latestCollapse.current.identity === collapseIdentity
      ? latestCollapse.current.value
      : readOutlineCollapse(collapseKeys);
  const [zoomNodeId, setZoomNodeId] = useState<string | null>(null);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editText, setEditText] = useState("");
  const [itemMenu, setItemMenu] = useState<{ id: string; x: number; y: number } | null>(null);
  const [toolbarMenu, setToolbarMenu] = useState<{ x: number; y: number } | null>(null);
  const [statusPopup, setStatusPopup] = useState<
    | { kind: "menu"; node: OutlineNode; anchor: HTMLElement }
    | { kind: "key"; anchor: HTMLElement }
    | null
  >(null);
  const [detailsId, setDetailsId] = useState<string | null>(null);
  const [filterText, setFilterText] = useState("");
  const [hideDone, setHideDone] = useState(false);
  const [findOpen, setFindOpen] = useState(false);
  const findInputRef = useRef<HTMLInputElement | null>(null);
  const [keyboardInset, setKeyboardInset] = useState(0);
  const longPressRef = useRef<{
    timer: number;
    x: number;
    y: number;
    fired: boolean;
  } | null>(null);
  const suppressClickRef = useRef(false);
  const [newItemText, setNewItemText] = useState("");

  // Synced "editing" marker: set while an item is in edit mode or the quick-add
  // box has unadded text, refreshed while that lasts, cleared when editing
  // stops or the outline closes. Agents hold outline notices while it is active.
  const editingFlagRef = useRef<OutlineEditingFlag | null>(null);
  const outlineIdForFlag = p.outlineId;
  const vaultIdForFlag = p.vaultId;
  useEffect(() => {
    const flag = new OutlineEditingFlag({
      set: () => backend.setOutlineEditing(outlineIdForFlag, vaultIdForFlag),
      clear: () => backend.clearOutlineEditing(outlineIdForFlag, vaultIdForFlag),
      sync: () => backend.syncNow(vaultIdForFlag),
    });
    editingFlagRef.current = flag;
    return () => {
      editingFlagRef.current = null;
      flag.dispose();
    };
  }, [outlineIdForFlag, vaultIdForFlag]);
  useEffect(() => {
    editingFlagRef.current?.update(
      outlineIsBeingEdited({ itemEditing: editingId !== null, quickAddText: newItemText }),
    );
  }, [editingId, newItemText, outlineIdForFlag, vaultIdForFlag]);

  // Drawers / modals
  const [drawer, setDrawer] = useState<
    | null
    | { kind: "timeline"; nodeId?: string | null }
    | { kind: "secrets"; nodeId?: string | null; secretId?: string | null }
  >(null);
  const [pruneModal, setPruneModal] = useState<{
    keepPerNode: number;
    beforeDays: number;
    preview: OutlinePruneReport | null;
    busy: boolean;
  } | null>(null);

  const editInputRef = useRef<HTMLTextAreaElement | null>(null);
  // @ tag completion while editing an item.
  const [tagAc, setTagAc] = useState<{ start: number; end: number; query: string; idx: number } | null>(null);
  const [tagTargets, setTagTargets] = useState<TagTarget[] | null>(null);
  const tagLoad = useRef<Promise<TagTarget[]> | null>(null);
  /** A suggestion is being tapped; the editor's blur must not save and close. */
  const tagPicking = useRef(false);
  /** Targets picked from the @ list while editing, by item and tag, saved as links with the text. */
  const pickedTags = useRef(new Map<string, Map<string, TagTarget>>());
  const tagMatches = useMemo(
    () => (tagAc && tagTargets ? filterTagTargets(tagTargets, tagAc.query) : []),
    [tagAc, tagTargets],
  );
  useEffect(() => {
    setTagAc(null);
    tagPicking.current = false;
  }, [editingId]);
  const mainRef = useRef<HTMLDivElement | null>(null);
  /** Scroll anchor: rows visible before a reload, top-most first. */
  const anchorRef = useRef<{ id: string; offset: number }[] | null>(null);
  /** Caret and selection in the row being edited, saved across reloads. */
  const caretRef = useRef<{ start: number; end: number; focused: boolean } | null>(null);
  /** Newly added items that still hold the placeholder text and are being edited. */
  const draftNewIds = useRef<Set<string>>(new Set());
  /** head_rev of the row when editing began, so a remote change during the edit is detected. */
  const editBaseRev = useRef<string | null>(null);
  const pendingOutlineEdits = useRef(new Set<Promise<boolean>>());
  /** Live contents of the open editor, including changes made while a move is saving. */
  const editSession = useRef<EditSession | null>(null);
  /** Saves started by finishing an edit, which a following move must wait for. */
  const finishingEdits = useRef(new Set<Promise<boolean>>());
  const structuralMoves = useRef<Promise<void> | null>(null);
  /** Revisions produced by this view's own edits and moves, keyed by item and previous revision. */
  const localChanges = useRef(new Map<string, OutlineNode>());
  const attachmentWrites = useRef(new Set<Promise<unknown>>());
  const attachmentRevisions = useRef(new Map<string, string>());
  const [attachmentPreview, setAttachmentPreview] = useState<{ id: string; label: string } | null>(null);
  const attachmentHandler = useRef<((id: string, write: () => Promise<OutlineMutationOutcome>) => Promise<OutlineMutationOutcome>) | null>(null);
  const [highlightId, setHighlightId] = useState<string | null>(null);
  /** A successful local addition to reveal after React has rendered the new row. */
  const [addedItem, setAddedItem] = useState<{
    id: string;
    focus: boolean;
    outlineId: string;
    vaultId?: string;
  } | null>(null);
  const revealedAddedItem = useRef<typeof addedItem>(null);
  const [dragId, setDragId] = useState<string | null>(null);
  const [dropHint, setDropHint] = useState<DropHint | null>(null);
  /** Recent saved moves, newest last, so an accidental move can be put back. */
  const moveUndoRef = useRef<OutlineMoveRecord[]>([]);
  /** Undo a move (the newest when none is given); replaced every render so it sees the current tree. */
  const undoMoveRef = useRef<(rec?: OutlineMoveRecord) => Promise<void>>(async () => {});

  // Cmd+Z (Mac) / Ctrl+Z undoes the last outline move, but only outside text
  // fields: while typing, the keys stay the normal text undo.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.repeat || !isUndoShortcut(e, IS_MAC_LIKE)) return;
      if (isPromptDialogOpen() || isTypingTarget(e.target) || isTypingTarget(document.activeElement)) return;
      if (moveUndoRef.current.length === 0) return;
      e.preventDefault();
      void undoMoveRef.current();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
  const dragRef = useRef<{
    id: string;
    pointerId: number;
    startX: number;
    startY: number;
    active: boolean;
    armed: boolean;
    touch: boolean;
    hint: DropHint | null;
  } | null>(null);

  const captureAnchor = () => {
    const sc = mainRef.current;
    if (!sc) {
      anchorRef.current = null;
      return;
    }
    const top = sc.getBoundingClientRect().top;
    const rows = Array.from(sc.querySelectorAll<HTMLElement>("[data-node-id]"));
    const visible: { id: string; offset: number }[] = [];
    for (const row of rows) {
      const r = row.getBoundingClientRect();
      if (r.bottom > top + 1) visible.push({ id: row.dataset.nodeId!, offset: r.top - top });
      if (visible.length >= 12) break;
    }
    anchorRef.current = visible;
    const editGeometryNow = editGeometry();
    editedRowWasVisible.current = !!editGeometryNow && Math.abs(outlineEditScrollDelta(editGeometryNow)) <= 0.5;
    const ta = editInputRef.current;
    caretRef.current = ta
      ? {
          start: ta.selectionStart ?? 0,
          end: ta.selectionEnd ?? 0,
          focused: document.activeElement === ta,
        }
      : null;
  };

  const editGeometry = (): OutlineEditGeometry | null => {
    const sc = mainRef.current;
    const ta = editInputRef.current;
    if (!p.phone || !sc || !ta || document.activeElement !== ta) return null;
    const row = ta.closest<HTMLElement>("[data-node-id]") ?? ta;
    const r = row.getBoundingClientRect();
    const c = sc.getBoundingClientRect();
    const vv = window.visualViewport;
    const bar = sc.parentElement?.querySelector<HTMLElement>(".outline-edit-bar");
    const containerTop = c.top + sc.clientTop;
    return {
      rowTop: r.top,
      rowBottom: r.bottom,
      containerTop,
      containerBottom: containerTop + sc.clientHeight,
      viewportTop: vv?.offsetTop ?? 0,
      viewportHeight: vv?.height ?? window.innerHeight,
      toolbarTop: bar ? bar.getBoundingClientRect().top : null,
    };
  };

  const updateEditPadding = () => {
    const sc = mainRef.current;
    if (!sc) return;
    if (!p.phone || editingIdRef.current === null) {
      sc.style.removeProperty("--outline-edit-padding");
      return;
    }
    const vv = window.visualViewport;
    const bar = sc.parentElement?.querySelector<HTMLElement>(".outline-edit-bar");
    const br = bar?.getBoundingClientRect();
    const padding = outlineEditBottomPadding({
      viewportTop: vv?.offsetTop ?? 0,
      viewportHeight: vv?.height ?? window.innerHeight,
      toolbarHeight: br?.height ?? 60,
      containerBottom: sc.getBoundingClientRect().bottom,
      toolbarTop: br ? br.top : null,
    });
    sc.style.setProperty("--outline-edit-padding", padding + "px");
  };

  const revealEditedRow = () => {
    if (!p.phone || dragRef.current?.active) return;
    updateEditPadding();
    const g = editGeometry();
    const sc = mainRef.current;
    if (!g || !sc) return;
    const delta = outlineEditScrollDelta(g);
    if (Math.abs(delta) > 0.5) sc.scrollTop = Math.max(0, sc.scrollTop + delta);
  };

  const scheduleEditReveal = useRef<() => void>(() => {});
  const restoringEditFocus = useRef(false);
  const pendingEditReveal = useRef(false);
  const editedRowWasVisible = useRef(false);

  const restoreAnchor = () => {
    const sc = mainRef.current;
    const anchors = anchorRef.current;
    anchorRef.current = null;
    if (sc && anchors) {
      for (const a of anchors) {
        const row = sc.querySelector<HTMLElement>(`[data-node-id="${CSS.escape(a.id)}"]`);
        if (!row) continue;
        const top = sc.getBoundingClientRect().top;
        const delta = row.getBoundingClientRect().top - top - a.offset;
        if (Math.abs(delta) > 0.5) sc.scrollTop += delta;
        break;
      }
    }
    const caret = caretRef.current;
    caretRef.current = null;
    const ta = editInputRef.current;
    if (caret && ta && caret.focused) {
      if (document.activeElement !== ta) {
        restoringEditFocus.current = true;
        try {
          ta.focus({ preventScroll: true });
        } finally {
          restoringEditFocus.current = false;
        }
      }
      try {
        ta.setSelectionRange(caret.start, caret.end);
      } catch {
        // ignore
      }
    }
    // Keep the edited row visible if a sync pushed it behind the keyboard.
    // If the person had scrolled away from it, leave their position alone.
    if (anchors && (editedRowWasVisible.current || pendingEditReveal.current) && ta && document.activeElement === ta) {
      revealEditedRow();
    }
    editedRowWasVisible.current = false;
  };

  /** Reload after a local change, keeping the scroll anchored to a visible row. */
  const reloadKeepingPlace = async () => {
    captureAnchor();
    await load();
  };

  const refreshInPlace = async () => {
    captureAnchor();
    await load();
  };

  const latestLoad = useRef<{ done: Promise<void> } | null>(null);
  const load = useCallback(async () => {
    let finish!: () => void;
    const request = { done: new Promise<void>((resolve) => { finish = resolve; }) };
    latestLoad.current = request;
    setErr(null);
    try {
      const [t, secrets, withDeleted] = await Promise.all([
        backend.getOutlineTree(p.outlineId, p.vaultId, false),
        backend.listSealedSecrets(p.vaultId),
        backend.getOutlineTree(p.outlineId, p.vaultId, true).catch(() => null),
      ]);
      // An older response must not replace a newer outline, for example by
      // removing an item that was just added and taking focus from its editor.
      if (latestLoad.current === request) {
        setTree(t);
        setFullTree(withDeleted);
        setPendingSecretsCount(secrets.filter((s) => s.outline_id === p.outlineId).length);
      }
    } catch (e) {
      if (latestLoad.current === request) setErr(errorText(e));
    } finally {
      if (latestLoad.current === request) setLoading(false);
      finish();
    }
    while (latestLoad.current && latestLoad.current !== request) {
      const newer: { done: Promise<void> } = latestLoad.current;
      await newer.done;
      if (latestLoad.current === newer) break;
    }
  }, [p.outlineId, p.vaultId]);

  useEffect(() => {
    setLoading(true);
    setZoomNodeId(null);
    editSession.current = null;
    setEditingId(null);
    setItemMenu(null);
    setToolbarMenu(null);
    setStatusPopup(null);
    setDetailsId(null);
    load();
  }, [load]);

  // A sync or another device's edit asks for a refresh. Reload the data only:
  // keep the zoom, the row being edited (with its draft, caret and selection),
  // open menus, and the scroll position anchored to a visible row.
  const refreshTickSeen = useRef(p.refreshTick);
  const [heldUpdates, setHeldUpdates] = useState(0);
  const heldUpdatesRef = useRef(0);
  const editingIdRef = useRef<string | null>(null);
  editingIdRef.current = editingId;
  const lastTypedAt = useRef(0);
  const holdTimer = useRef<number | null>(null);

  const applyHeldUpdates = () => {
    if (holdTimer.current !== null) {
      window.clearTimeout(holdTimer.current);
      holdTimer.current = null;
    }
    if (heldUpdatesRef.current === 0) return;
    heldUpdatesRef.current = 0;
    setHeldUpdates(0);
    void refreshInPlace();
  };

  /** Apply held refreshes once typing has been idle for about 5 seconds. */
  const scheduleHeldApply = () => {
    if (holdTimer.current !== null) window.clearTimeout(holdTimer.current);
    const wait = Math.max(50, HOLD_REFRESH_IDLE_MS - (Date.now() - lastTypedAt.current));
    holdTimer.current = window.setTimeout(() => {
      holdTimer.current = null;
      if (heldUpdatesRef.current === 0) return;
      if (Date.now() - lastTypedAt.current < HOLD_REFRESH_IDLE_MS) {
        scheduleHeldApply();
        return;
      }
      applyHeldUpdates();
    }, wait);
  };

  const noteTyping = () => {
    lastTypedAt.current = Date.now();
    if (heldUpdatesRef.current > 0) scheduleHeldApply();
  };

  useEffect(() => {
    if (refreshTickSeen.current === p.refreshTick) return;
    refreshTickSeen.current = p.refreshTick;
    const busy =
      editingIdRef.current !== null || Date.now() - lastTypedAt.current < HOLD_REFRESH_IDLE_MS;
    if (busy) {
      heldUpdatesRef.current += 1;
      setHeldUpdates(heldUpdatesRef.current);
      scheduleHeldApply();
      return;
    }
    void refreshInPlace();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [p.refreshTick]);

  useEffect(() => {
      // Editing ended: apply anything that was waiting, unless typing stopped only a moment ago.
    if (!editingId && heldUpdatesRef.current > 0) {
      if (Date.now() - lastTypedAt.current >= HOLD_REFRESH_IDLE_MS) applyHeldUpdates();
      else scheduleHeldApply();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [editingId]);

  // Keep the phone editing bar just above the on-screen keyboard.
  useEffect(() => {
    const vv = window.visualViewport;
    if (!p.phone || !vv) return;
    const update = () => {
      const inset = Math.max(0, window.innerHeight - vv.height - vv.offsetTop);
      setKeyboardInset(inset > 40 ? Math.round(inset) : 0);
    };
    update();
    vv.addEventListener("resize", update);
    vv.addEventListener("scroll", update);
    return () => {
      vv.removeEventListener("resize", update);
      vv.removeEventListener("scroll", update);
    };
  }, [p.phone]);

  // Reveal the edited row whenever it gains focus or the on-screen keyboard moves.
  const revealEditedRowRef = useRef(revealEditedRow);
  revealEditedRowRef.current = revealEditedRow;
  const updateEditPaddingRef = useRef(updateEditPadding);
  updateEditPaddingRef.current = updateEditPadding;

  useEffect(() => {
    if (!p.phone) return;
    const vv = window.visualViewport;
    let frame = 0;
    let timers: number[] = [];
    const cancel = () => {
      pendingEditReveal.current = false;
      window.cancelAnimationFrame(frame);
      frame = 0;
      for (const t of timers) window.clearTimeout(t);
      timers = [];
    };
    const schedule = () => {
      cancel();
      pendingEditReveal.current = true;
      revealEditedRowRef.current();
      frame = window.requestAnimationFrame(() => {
        frame = 0;
        revealEditedRowRef.current();
      });
      // iOS animates the keyboard and may report its final size late.
      timers = [150, 400].map((ms) =>
        window.setTimeout(() => {
          revealEditedRowRef.current();
          if (ms === 400) pendingEditReveal.current = false;
        }, ms)
      );
    };
    scheduleEditReveal.current = schedule;
    const onFocusIn = (e: FocusEvent) => {
      if (e.target === editInputRef.current && !restoringEditFocus.current) schedule();
    };
    const onFocusOut = () => {
      window.setTimeout(() => updateEditPaddingRef.current(), 0);
    };
    const onViewport = () => {
      if (document.activeElement === editInputRef.current) schedule();
      else updateEditPaddingRef.current();
    };
    document.addEventListener("focusin", onFocusIn);
    document.addEventListener("focusout", onFocusOut);
    vv?.addEventListener("resize", onViewport);
    vv?.addEventListener("scroll", onViewport);
    window.addEventListener("resize", onViewport);
    window.addEventListener("orientationchange", onViewport);
    window.addEventListener("rvw-keyboard", onViewport);
    // Let the person scroll the outline themselves once they start a touch gesture.
    const scroller = () => mainRef.current;
    const onTouchMove = (e: TouchEvent) => {
      if (e.target instanceof Node && scroller()?.contains(e.target)) cancel();
    };
    document.addEventListener("touchmove", onTouchMove, { passive: true });
    return () => {
      cancel();
      scheduleEditReveal.current = () => {};
      document.removeEventListener("focusin", onFocusIn);
      document.removeEventListener("focusout", onFocusOut);
      vv?.removeEventListener("resize", onViewport);
      vv?.removeEventListener("scroll", onViewport);
      window.removeEventListener("resize", onViewport);
      window.removeEventListener("orientationchange", onViewport);
      window.removeEventListener("rvw-keyboard", onViewport);
      document.removeEventListener("touchmove", onTouchMove);
    };
  }, [p.phone]);

  useLayoutEffect(() => {
    updateEditPaddingRef.current();
  }, [editingId, keyboardInset, p.phone]);

  useEffect(() => {
    if (p.phone && editingId && editInputRef.current && document.activeElement === editInputRef.current) {
      scheduleEditReveal.current();
    }
  }, [editingId, p.phone]);

  // Keep the field visible as typed text wraps onto more lines.
  const changeEditText = (el: HTMLTextAreaElement, value: string) => {
    const before = editGeometry();
    if (editSession.current) editSession.current.text = value;
    setEditText(value);
    autosizeEdit(el);
    if (before && Math.abs(outlineEditScrollDelta(before)) <= 0.5) revealEditedRow();
  };

  const persistCollapsed = (next: Record<string, boolean>) => {
    if (latestCollapse.current.identity === collapseIdentity) {
      const data = { identity: collapseIdentity, value: next };
      latestCollapse.current = data;
      setCollapseData(data);
    }
    writeOutlineCollapse(collapseKeys, next);
  };

  const expandParent = (parentId: string | null | undefined) => {
    if (!parentId) return;
    const current = currentCollapsed();
    if (current[parentId]) persistCollapsed({ ...current, [parentId]: false });
  };

  const rootTreeNode = useMemo(() => {
    if (!tree) return null;
    return tree.roots.find((r) => r.node.id === p.outlineId) ?? tree.roots[0] ?? null;
  }, [tree, p.outlineId]);

  const rootTitleRef = useRef(p.onRootTitleChange);
  rootTitleRef.current = p.onRootTitleChange;
  useEffect(() => {
    const current = tree?.roots.find((r) => r.node.id === p.outlineId)?.node;
    if (current) rootTitleRef.current?.(current.text);
  }, [tree, p.outlineId, p.vaultId]);

  const flat = useMemo(() => indexTree(rootTreeNode ? [rootTreeNode] : []), [rootTreeNode]);

  const breadcrumbs = useMemo(() => {
    if (!zoomNodeId || !rootTreeNode) return [];
    const chain: OutlineNode[] = [];
    let cur: string | null | undefined = zoomNodeId;
    while (cur) {
      const tn = flat.byId.get(cur);
      if (!tn) break;
      chain.unshift(tn.node);
      cur = flat.parentOf.get(cur);
    }
    return chain;
  }, [zoomNodeId, rootTreeNode, flat]);

  const activeRoot = useMemo(() => {
    if (zoomNodeId && flat.byId.has(zoomNodeId)) return flat.byId.get(zoomNodeId)!;
    return rootTreeNode;
  }, [zoomNodeId, flat, rootTreeNode]);

  const toggleCollapse = (id: string) => {
    const current = currentCollapsed();
    persistCollapsed({ ...current, [id]: !current[id] });
  };

  const expandAll = () => persistCollapsed({});
  const collapseAll = () => {
    const next: Record<string, boolean> = {};
    for (const id of flat.allIds) {
      if (id !== activeRoot?.node.id && (flat.byId.get(id)?.children.length ?? 0) > 0) {
        next[id] = true;
      }
    }
    persistCollapsed(next);
  };

  const autosizeEdit = (el: HTMLTextAreaElement | null) => {
    if (!el) return;
    el.style.height = "auto";
    el.style.height = el.scrollHeight + "px";
  };

  useLayoutEffect(() => {
    if (editingId) autosizeEdit(editInputRef.current);
  }, [editingId, editText]);

  useLayoutEffect(() => {
    restoreAnchor();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tree]);

  const rememberLocalChange = (id: string, from: string | null | undefined, out: OutlineMutationOutcome) => {
    if (from && out.outcome === "saved") localChanges.current.set(id + ":" + from, out.node);
  };

  const latestLocal = (id: string, rev: string | null | undefined): OutlineNode | null => {
    if (!rev) return null;
    let next = localChanges.current.get(id + ":" + rev) ?? null;
    const seen = new Set<string>([rev]);
    while (next && !seen.has(next.head_rev)) {
      seen.add(next.head_rev);
      const following = localChanges.current.get(id + ":" + next.head_rev);
      if (!following) break;
      next = following;
    }
    return next;
  };

  const waitForAttachmentWrites = async () => {
    while (attachmentWrites.current.size > 0) await Promise.all(Array.from(attachmentWrites.current));
  };

  const afterAttachmentChanges = (id: string, rev: string): string => {
    let current = rev;
    const seen = new Set<string>();
    while (!seen.has(current)) {
      seen.add(current);
      const next = attachmentRevisions.current.get(id + ":" + current);
      if (!next) break;
      current = next;
    }
    return current;
  };

  attachmentHandler.current = (id, write) => {
    const earlierMoves = structuralMoves.current;
    const earlierEdits = Array.from(pendingOutlineEdits.current);
    const job = (async () => {
      if (earlierMoves) await earlierMoves.catch(() => undefined);
      await Promise.all(earlierEdits);
      const out = await write();
      if (out.outcome === "saved") {
        rememberLocalChange(id, out.rev.base_rev, out);
        if (out.rev.base_rev) attachmentRevisions.current.set(id + ":" + out.rev.base_rev, out.node.head_rev);
        if (editSession.current?.id === id && editBaseRev.current) {
          editBaseRev.current = afterAttachmentChanges(id, editBaseRev.current);
        }
      }
      return out;
    })();
    const settled = job.then(() => undefined, () => undefined);
    attachmentWrites.current.add(settled);
    void settled.then(() => attachmentWrites.current.delete(settled));
    return (async () => {
      const out = await job;
      // Show a local drop straight away, including while the item is being edited.
      await reloadKeepingPlace();
      p.onOutlineChanged?.();
      return out;
    })();
  };

  const startEdit = (node: OutlineNode) => {
    lastTypedAt.current = Date.now();
    setItemMenu(null);
    setEditingId(node.id);
    const latest = latestLocal(node.id, node.head_rev) ?? node;
    editBaseRev.current = latest.head_rev;
    const text = draftNewIds.current.has(node.id) ? "" : latest.text;
    editSession.current = { id: node.id, text, savedText: latest.text };
    pickedTags.current.delete(node.id);
    setEditText(text);
    setTimeout(() => editInputRef.current?.focus(), 0);
  };

  useEffect(
    () => registerOutlineAttachmentView(p.outlineId, p.vaultId, attachmentHandler),
    [p.outlineId, p.vaultId],
  );

  /** The item's links after this save, with @ tag links updated, or undefined if they do not change. */
  const tagLinksForSave = (id: string, text: string, base: string): OutlineLink[] | undefined => {
    const node = latestLocal(id, base) ?? flat.byId.get(id)?.node;
    if (!node) return undefined;
    const next = withTagLinks(node.links ?? [], text, pickedTags.current.get(id)) as OutlineLink[];
    return sameLinks(next, node.links ?? []) ? undefined : next;
  };

  /** Save text, allowing it through when the intervening changes were only moves or added attachments. */
  const saveEditedText = async (id: string, text: string, base: string, fromMove = false): Promise<OutlineMutationOutcome> => {
    // A move has waited for earlier attachment writes; later ones wait for this move.
    if (!fromMove && attachmentWrites.current.size > 0) await waitForAttachmentWrites();
    const originalBase = base;
    base = afterAttachmentChanges(id, base);
    // Read the links after attachment writes, so a file dropped while editing is kept.
    const links = tagLinksForSave(id, text, base);
    let out = await backend.editOutlineNode({ vaultId: p.vaultId, id, text, expectRev: base, links });
    if (originalBase !== base) rememberLocalChange(id, originalBase, out);
    if (out.outcome === "saved") {
      rememberLocalChange(id, base, out);
      return out;
    }
    if (out.outcome !== "conflict" || out.current.deleted) return out;
    const current = out.current;
    if (current.text === text) return { outcome: "no_op", node: current };
    try {
      const page = await backend.getOutlineTimeline({ vaultId: p.vaultId, nodeId: id, limit: 200 });
      const revisions = page.entries.map((entry) => entry.rev);
      if (onlyMovesSince(revisions, base, current.head_rev) ||
          onlyMovesOrAttachmentsSince(revisions, originalBase, current.head_rev)) {
        out = await backend.editOutlineNode({
          vaultId: p.vaultId,
          id,
          text,
          expectRev: current.head_rev,
          links,
        });
        rememberLocalChange(id, current.head_rev, out);
        rememberLocalChange(id, base, out);
      }
    } catch {
      // If history cannot be read, keep the conflict and leave the typed text in the editor.
    }
    return out;
  };

  const discardDraft = async (id: string, waited = false): Promise<void> => {
    draftNewIds.current.delete(id);
    const address = { outlineId: p.outlineId, vaultId: p.vaultId, nodeId: id };
    const pending = pendingOutlineItemDrops(address);
    if (pending.length > 0) {
      // Don't hold up the editor: the drop itself may be waiting for this edit to finish.
      void Promise.all(pending).then(() => discardDraft(id, true));
      return;
    }
    if (outlineItemReceivedAttachment(address) || (flat.byId.get(id)?.node.links.length ?? 0) > 0) {
      if (waited) await reloadKeepingPlace();
      return;
    }
    try {
      await backend.deleteOutlineNode(id, p.vaultId);
    } catch {
      // The placeholder item may already be gone.
    }
    await reloadKeepingPlace();
    p.onOutlineChanged?.();
  };

  const conflictMessage = (current: OutlineNode | null, text: string, restored: boolean, error?: string) => {
    const reason = error ? "Could not save your text (" + error + ")." : "This item changed elsewhere.";
    if (restored) {
      return current
        ? reason + " Your text is still in the editor. Saved text: “" + current.text +
          "”. Escape keeps the saved text; saving again replaces it with yours."
        : reason + " Your text is still in the editor.";
    }
    return reason + " Your unsaved text was: “" + text + "”." + (current ? " It is also recorded in Timeline." : "");
  };

  const commitEdit = (node: OutlineNode, addSiblingAfter = false): Promise<boolean> => {
    const session = editSession.current;
    // A blur can arrive after the edit already finished.
    if (!session || session.id !== node.id) return Promise.resolve(false);
    const deferred = structuralMoves.current !== null;
    let job: Promise<boolean>;
    if (deferred) {
      job = (async () => {
        while (structuralMoves.current) await structuralMoves.current;
        if (editSession.current !== session) return false;
        // The move could not save the draft. Leave it open for the person to review.
        if (session.needsReview) return false;
        const finishing = commitEditNow(node, addSiblingAfter);
        finishingEdits.current.add(finishing);
        try {
          return await finishing;
        } finally {
          finishingEdits.current.delete(finishing);
        }
      })();
    } else {
      job = commitEditNow(node, addSiblingAfter);
      finishingEdits.current.add(job);
    }
    pendingOutlineEdits.current.add(job);
    const cleanup = () => {
      pendingOutlineEdits.current.delete(job);
      finishingEdits.current.delete(job);
    };
    void job.then(cleanup, cleanup);
    return job;
  };

  const restoreUnsaved = (
    session: EditSession,
    current: OutlineNode | null,
    base: string | null,
    error?: string,
  ) => {
    const canRestore = editSession.current === null && !current?.deleted;
    if (canRestore) {
      editSession.current = {
        id: session.id,
        text: session.text,
        savedText: current?.text ?? session.savedText,
        needsReview: true,
      };
      editBaseRev.current = base;
      setEditingId(session.id);
      setEditText(session.text);
    }
    setErr(conflictMessage(current, session.text, canRestore, error));
    p.onToast?.(error ? "Could not save — your text was kept" : "Edit conflicted — your text was kept");
  };

  const commitEditNow = async (node: OutlineNode, addSiblingAfter = false): Promise<boolean> => {
    const session = editSession.current!;
    const trimmed = session.text.trim();
    const base = editBaseRev.current ?? node.head_rev;
    const isDraft = draftNewIds.current.has(node.id);
    editSession.current = null;
    setEditingId(null);
    if (isDraft && !trimmed) {
      // A new item left empty is discarded instead of keeping placeholder text.
      await discardDraft(node.id);
      return false;
    }
    if (isDraft) draftNewIds.current.delete(node.id);
    const linksOnly = !!trimmed && trimmed === session.savedText && tagLinksForSave(node.id, trimmed, base) !== undefined;
    if ((!trimmed || trimmed === session.savedText) && !linksOnly) {
      pickedTags.current.delete(node.id);
      if (addSiblingAfter) {
        await handleAddSibling(node);
      }
      return true;
    }
    try {
      const out = await saveEditedText(node.id, trimmed, base);
      if (out.outcome === "conflict") {
        await reloadKeepingPlace();
        p.onOutlineChanged?.();
        restoreUnsaved(session, out.current, out.current.deleted ? null : out.current.head_rev);
        return false;
      }
      if (out.outcome === "saved" && out.warnings.length > 0) {
        p.onToast?.(out.warnings[0]);
      }
      pickedTags.current.delete(node.id);
      await reloadKeepingPlace();
      p.onOutlineChanged?.();
      if (addSiblingAfter) {
        await handleAddSibling(node);
      }
    } catch (e) {
      restoreUnsaved(session, null, base, errorText(e));
      return false;
    }
    return true;
  };

  /** Save any open draft before changing the outline's structure. */
  const moveKeepingDraft = (
    params: {
      vaultId?: string;
      id: string;
      newParentId: string;
      beforeId?: string | null;
      afterId?: string | null;
      expectRev?: string | null;
    },
    notifyConflict = true,
  ): Promise<OutlineMutationOutcome> => {
    const previous = structuralMoves.current;
    const earlierSaves = Array.from(finishingEdits.current);
    const earlierAttachments = Array.from(attachmentWrites.current);
    let finish!: () => void;
    const done = new Promise<void>((resolve) => {
      finish = resolve;
    });
    structuralMoves.current = done;

    const run = async (): Promise<OutlineMutationOutcome> => {
      try {
        if (previous) await previous;
        if (earlierSaves.length) await Promise.all(earlierSaves);
      if (earlierAttachments.length) await Promise.all(earlierAttachments);

        const session = editSession.current;
        if (session) {
          if (session.needsReview) {
            // The previous save failed. Stop this move and let the person review the text.
            session.needsReview = false;
            throw new MoveStopped();
          }
          const text = session.text.trim();
          const base = editBaseRev.current;
          if (text && base && (text !== session.savedText || tagLinksForSave(session.id, text, base) !== undefined)) {
            let saved: OutlineMutationOutcome;
            try {
              saved = await saveEditedText(session.id, text, base, true);
            } catch (e) {
              session.needsReview = true;
              setErr(conflictMessage(null, session.text, editSession.current === session, errorText(e)));
              throw new MoveStopped();
            }
            if (saved.outcome === "conflict") {
              await reloadKeepingPlace();
              p.onOutlineChanged?.();
              const same = editSession.current === session;
              if (same) {
                session.needsReview = true;
                if (!saved.current.deleted) {
                  editBaseRev.current = saved.current.head_rev;
                  session.savedText = saved.current.text;
                }
              }
              setErr(conflictMessage(saved.current, session.text, same));
              p.onToast?.("Edit conflicted — your text was kept");
              throw new MoveStopped();
            }
            draftNewIds.current.delete(session.id);
            session.savedText = saved.node.text;
            if (editSession.current === session) editBaseRev.current = saved.node.head_rev;
            if (saved.outcome === "saved" && saved.warnings.length > 0) p.onToast?.(saved.warnings[0]);
            p.onOutlineChanged?.();
          } else if (text) {
            draftNewIds.current.delete(session.id);
          }
        }

        const editingTarget = editSession.current?.id === params.id;
        const initialRev = editingTarget ? (editBaseRev.current ?? params.expectRev) : params.expectRev;
        const before = latestLocal(params.id, initialRev);
        const expectRev = before?.head_rev ?? initialRev;
        const out = await backend.moveOutlineNode({ ...params, expectRev });
        rememberLocalChange(params.id, expectRev, out);
        if (out.outcome === "saved" && editSession.current?.id === params.id) {
          const editorRev = editBaseRev.current;
          const editorLatest = latestLocal(params.id, editorRev);
          if (editorRev === expectRev || editorLatest?.head_rev === out.node.head_rev) {
            editBaseRev.current = out.node.head_rev;
            editSession.current.savedText = out.node.text;
          }
        }
        if (notifyConflict && out.outcome === "conflict") {
          p.onToast?.("Move conflicted with another change — conflict recorded in Timeline");
        }
        return out;
      } finally {
        if (structuralMoves.current === done) structuralMoves.current = null;
        finish();
      }
    };
    return run();
  };

  const handleAddChild = async (parentId: string, initialText = "New item") => {
    try {
      const out = await backend.addOutlineNode({
        vaultId: p.vaultId,
        parentId,
        text: initialText,
      });
      if (out.outcome === "saved") draftNewIds.current.add(out.node.id);
      expandParent(parentId);
      await reloadKeepingPlace();
      p.onOutlineChanged?.();
      if (out.outcome === "saved") {
        startEdit(out.node);
        setAddedItem({ id: out.node.id, focus: true, outlineId: p.outlineId, vaultId: p.vaultId });
      }
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const handleAddSibling = async (node: OutlineNode) => {
    const parentId = flat.parentOf.get(node.id);
    if (!parentId) {
      // Root node: add child instead
      await handleAddChild(node.id);
      return;
    }
    try {
      const out = await backend.addOutlineNode({
        vaultId: p.vaultId,
        parentId,
        afterId: node.id,
        text: "New item",
      });
      if (out.outcome === "saved") draftNewIds.current.add(out.node.id);
      await reloadKeepingPlace();
      p.onOutlineChanged?.();
      if (out.outcome === "saved") {
        startEdit(out.node);
        setAddedItem({ id: out.node.id, focus: true, outlineId: p.outlineId, vaultId: p.vaultId });
      }
    } catch (e) {
      setErr(errorText(e));
    }
  };

  // ---------------------------------------------------------------- move undo

  /** Remember a saved move and offer Undo in a toast (the only way on a phone). */
  const noteMove = (node: OutlineNode, from: OutlineSpot | null, out: OutlineMutationOutcome) => {
    if (!from || out.outcome !== "saved" || !out.node.parent_id) return;
    const rec: OutlineMoveRecord = {
      nodeId: node.id,
      from,
      movedParentId: out.node.parent_id,
      movedOrderKey: out.node.order_key,
    };
    moveUndoRef.current = [...moveUndoRef.current, rec].slice(-MOVE_UNDO_LIMIT);
    const text = out.node.text.trim();
    const label = text.length > 40 ? text.slice(0, 40) + "…" : text || "item";
    p.onToast?.(
      <span>
        Moved “{label}”.{" "}
        <button
          className="toast-undo"
          title={p.phone ? "Put it back" : IS_MAC_LIKE ? "Put it back (⌘Z)" : "Put it back (Ctrl+Z)"}
          onClick={() => void undoMoveRef.current(rec)}
        >
          Undo
        </button>
      </span>
    );
  };

  undoMoveRef.current = async (wanted?: OutlineMoveRecord) => {
    const stack = moveUndoRef.current;
    const rec = wanted ?? stack[stack.length - 1];
    if (!rec || !stack.includes(rec)) {
      if (wanted) p.onToast?.("That move was already undone.");
      return;
    }
    moveUndoRef.current = stack.filter((r) => r !== rec);
    const cur = flat.byId.get(rec.nodeId)?.node;
    const plan = planUndoMove(flat, rec, cur);
    if (!plan.ok) {
      p.onToast?.(plan.reason);
      return;
    }
    try {
      // A new move, checked against the item's current revision: a change made
      // elsewhere in the meantime is kept, not overwritten.
      const out = await moveKeepingDraft({
        vaultId: p.vaultId,
        id: rec.nodeId,
        newParentId: plan.req.newParentId,
        beforeId: plan.req.beforeId,
        afterId: plan.req.afterId,
        expectRev: cur?.head_rev,
      }, false);
      if (out.outcome === "conflict") {
        p.onToast?.("Could not undo the move: the item was changed elsewhere — see Timeline");
      } else {
        p.onToast?.("Move undone");
        expandParent(plan.req.newParentId);
      }
      await reloadKeepingPlace();
      p.onOutlineChanged?.();
      if (out.outcome !== "conflict") flashNode(rec.nodeId);
    } catch (e) {
      if (e instanceof MoveStopped) {
        moveUndoRef.current = [...moveUndoRef.current, rec];
      } else {
        setErr(errorText(e));
      }
    }
  };

  const handleIndent = async (node: OutlineNode) => {
    const sibs = flat.siblingsOf.get(node.id) ?? [];
    // Indent under the sibling shown just above this item. Blocked items are
    // displayed first, so the saved sibling order can differ from the screen.
    const displayed = blockedFirst(sibs.filter((s) => s.node.id === node.id || !isHidden(s)));
    const idx = displayed.findIndex((s) => s.node.id === node.id);
    if (idx <= 0) return;
    const prevSibling = displayed[idx - 1].node;
    const from = spotOf(flat, node.id);
    try {
      const out = await moveKeepingDraft({
        vaultId: p.vaultId,
        id: node.id,
        newParentId: prevSibling.id,
        expectRev: node.head_rev,
      });
      expandParent(prevSibling.id);
      await reloadKeepingPlace();
      p.onOutlineChanged?.();
      noteMove(node, from, out);
    } catch (e) {
      if (!(e instanceof MoveStopped)) setErr(errorText(e));
    }
  };

  const handleOutdent = async (node: OutlineNode) => {
    const idx = dropIndex();
    const req = idx ? outdentMove(idx, node.id) : null;
    if (!req) return;
    const from = spotOf(flat, node.id);
    try {
      const out = await moveKeepingDraft({
        vaultId: p.vaultId,
        id: node.id,
        newParentId: req.newParentId,
        afterId: req.afterId,
        expectRev: node.head_rev,
      });
      await reloadKeepingPlace();
      p.onOutlineChanged?.();
      noteMove(node, from, out);
    } catch (e) {
      if (!(e instanceof MoveStopped)) setErr(errorText(e));
    }
  };

  const handleMoveVertical = async (node: OutlineNode, dir: -1 | 1) => {
    const parentId = flat.parentOf.get(node.id);
    if (!parentId) return;
    const req = displayedVerticalMove(flat.siblingsOf.get(node.id) ?? [], parentId, node.id, dir, isHidden);
    if (!req) return;
    const { beforeId, afterId } = req;
    const from = spotOf(flat, node.id);
    try {
      const out = await moveKeepingDraft({
        vaultId: p.vaultId,
        id: node.id,
        newParentId: parentId,
        beforeId,
        afterId,
        expectRev: node.head_rev,
      });
      await reloadKeepingPlace();
      p.onOutlineChanged?.();
      noteMove(node, from, out);
    } catch (e) {
      if (!(e instanceof MoveStopped)) setErr(errorText(e));
    }
  };

  const handleStatus = async (node: OutlineNode, status: OutlineStatus) => {
    try {
      await backend.setOutlineStatus({
        vaultId: p.vaultId,
        id: node.id,
        status,
        expectRev: node.head_rev,
      });
      await reloadKeepingPlace();
      p.onOutlineChanged?.();
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const handleDelete = async (node: OutlineNode) => {
    setItemMenu(null);
    try {
      await backend.deleteOutlineNode(node.id, p.vaultId);
      if (zoomNodeId === node.id) setZoomNodeId(null);
      p.onToast?.("Deleted item (reversible from Timeline)");
      await reloadKeepingPlace();
      p.onOutlineChanged?.();
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const handleArchive = async (node: OutlineNode) => {
    setItemMenu(null);
    try {
      const res = await backend.archiveOutlineBranch({
        nodeId: node.id,
        vaultId: p.vaultId,
      });
      const warn = res.warnings.length > 0 ? ` (${res.warnings[0]})` : "";
      p.onToast?.(`Archived branch to page "${res.page.display_name}"${warn}`);
      if (zoomNodeId === node.id) setZoomNodeId(null);
      await reloadKeepingPlace();
      p.onOutlineChanged?.();
      p.onOpenArchivedPage?.(res.page.id, p.vaultId);
    } catch (e) {
      setErr(errorText(e));
    }
  };

  // Soft-delete the outline root (same as the CLI's delete), so it can be restored.
  const handleDeleteOutline = async () => {
    const root = rootTreeNode?.node;
    if (!root) return;
    setToolbarMenu(null);
    const ok = await confirmDialog({
      title: "Delete outline",
      message:
        "Delete the outline “" + root.text + "” and everything in it? It is removed from the sidebar and can be restored from the command line.",
      okLabel: "Delete",
      destructive: true,
    });
    if (!ok) return;
    try {
      await backend.deleteOutlineNode(root.id, p.vaultId);
      p.onOutlineChanged?.();
      p.onToast?.("Deleted outline (can be restored)");
      p.onOutlineDeleted?.();
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const handleQuickAddRootChild = async (e: React.FormEvent) => {
    e.preventDefault();
    const text = newItemText.trim();
    if (!text || !activeRoot) return;
    setNewItemText("");
    try {
      const out = await backend.addOutlineNode({
        vaultId: p.vaultId,
        parentId: activeRoot.node.id,
        text,
      });
      await reloadKeepingPlace();
      p.onOutlineChanged?.();
      if (out.outcome === "saved") {
        setAddedItem({ id: out.node.id, focus: false, outlineId: p.outlineId, vaultId: p.vaultId });
      }
    } catch (err2) {
      setErr(errorText(err2));
    }
  };

  const runPrune = async (apply: boolean) => {
    if (!pruneModal) return;
    setPruneModal({ ...pruneModal, busy: true });
    try {
      const beforeMs =
        pruneModal.beforeDays > 0
          ? Date.now() - pruneModal.beforeDays * 86_400_000
          : null;
      const report = await backend.pruneOutlineRevisions({
        vaultId: p.vaultId,
        beforeMs,
        keepPerNode: pruneModal.keepPerNode > 0 ? pruneModal.keepPerNode : null,
        apply,
      });
      if (apply) {
        p.onToast?.(`Pruned ${report.candidate_count} revision(s)`);
        setPruneModal(null);
      } else {
        setPruneModal({ ...pruneModal, preview: report, busy: false });
      }
    } catch (e) {
      setErr(errorText(e));
      setPruneModal({ ...pruneModal, busy: false });
    }
  };

  const query = filterText.trim().toLowerCase();
  const outlineRootId = rootTreeNode?.node.id ?? null;

  const isHidden = (tn: OutlineTreeNode): boolean => {
    if (hideDone && tn.node.status === "done" && !hasUnfinishedDescendant(tn)) return true;
    if (query && !subtreeMatches(tn, query)) return true;
    return false;
  };

  const fullRootTreeNode = useMemo(() => {
    if (!fullTree) return null;
    return fullTree.roots.find((r) => r.node.id === p.outlineId) ?? fullTree.roots[0] ?? null;
  }, [fullTree, p.outlineId]);

  const dotRows = useMemo(() => {
    if (!rootTreeNode || !activeRoot || p.seenBeforeOpen === undefined) return new Set<string>();
    return changedDotRows({
      displayRoots: [rootTreeNode],
      fullRoots: fullRootTreeNode ? [fullRootTreeNode] : null,
      activeRootId: activeRoot.node.id,
      collapsed,
      searching: query !== "",
      isHidden,
      localAuthor: p.localAuthor ?? "Owner",
      seenBefore: p.seenBeforeOpen,
    });
    // isHidden only depends on hideDone and the search text.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [rootTreeNode, fullRootTreeNode, activeRoot, collapsed, query, hideDone, p.seenBeforeOpen, p.localAuthor]);

  const changedDot = (
    <span
      className="outline-changed-dot outline-item-changed-dot"
      title="Changed since you last looked"
      aria-label="Changed since you last looked"
    />
  );

  const isSectionHeading = (tn: OutlineTreeNode): boolean =>
    flat.parentOf.get(tn.node.id) === outlineRootId &&
    tn.children.length > 0 &&
    tn.node.status === "info";

  const showLoading = loading && !tree;
  const itemMenuOpenRef = useRef(false);
  itemMenuOpenRef.current = itemMenu !== null;
  const touchSelectionGuard = useRef<ReturnType<typeof guardOutlineTouchSelection> | null>(null);
  useLayoutEffect(() => {
    const root = mainRef.current;
    if (!root) return;
    const guard = guardOutlineTouchSelection(document, root, () => itemMenuOpenRef.current);
    touchSelectionGuard.current = guard;
    return () => {
      guard.dispose();
      touchSelectionGuard.current = null;
    };
  }, [showLoading]);

  useEffect(() => {
    if (itemMenu) touchSelectionGuard.current?.clearForMenu();
  }, [itemMenu]);

  const cancelLongPress = () => {
    const lp = longPressRef.current;
    if (lp) window.clearTimeout(lp.timer);
    longPressRef.current = null;
  };

  const openItemMenu = (id: string, x: number, y: number) => {
    touchSelectionGuard.current?.clearForMenu();
    setStatusPopup(null);
    setToolbarMenu(null);
    setItemMenu({ id, x, y });
  };

  const dropIndex = (): DropTreeIndex | null => {
    if (!rootTreeNode) return null;
    return {
      parentOf: flat.parentOf,
      childrenOf: flat.childrenOf,
      rootId: rootTreeNode.node.id,
    };
  };

  /** Children drawn under a row right now (none while it is collapsed or filtered out). */
  const visibleDropChildren = (id: string): string[] => {
    const tn = flat.byId.get(id);
    if (!tn) return [];
    if (collapsed[id] && query === "") return [];
    return blockedFirst(tn.children.filter((c) => !isHidden(c))).map((c) => c.node.id);
  };

  const flashNode = (id: string) => {
    setHighlightId(id);
    window.setTimeout(() => setHighlightId((cur) => (cur === id ? null : cur)), 2200);
  };

  const revealNode = (id: string) => {
    // Expand every ancestor and clear filters so the target row is visible.
    const next = { ...currentCollapsed() };
    let cur = flat.parentOf.get(id);
    while (cur) {
      next[cur] = false;
      cur = flat.parentOf.get(cur);
    }
    persistCollapsed(next);
    if (zoomNodeId && !isInZoom(id)) setZoomNodeId(null);
    setFilterText("");
    window.setTimeout(() => {
      const row = mainRef.current?.querySelector<HTMLElement>(`[data-node-id="${CSS.escape(id)}"]`);
      row?.scrollIntoView({ block: "center", behavior: "smooth" });
      flashNode(id);
    }, 30);
  };

  const isInZoom = (id: string) => {
    if (!zoomNodeId) return true;
    let cur: string | null | undefined = id;
    while (cur) {
      if (cur === zoomNodeId) return true;
      cur = flat.parentOf.get(cur);
    }
    return false;
  };

  // Reveal only items the person added here. Synced updates keep their scroll
  // position so that reading and typing are not interrupted.
  useLayoutEffect(() => {
    if (!addedItem || !tree || revealedAddedItem.current === addedItem) return;
    const finish = () => {
      revealedAddedItem.current = addedItem;
      setAddedItem((cur) => (cur === addedItem ? null : cur));
    };
    if (addedItem.outlineId !== p.outlineId || addedItem.vaultId !== p.vaultId) {
      finish();
      return;
    }
    const id = addedItem.id;
    if (addedItem.focus && editingId !== id) {
      finish();
      return;
    }
    if (!flat.byId.has(id)) return;

    let needRender = false;
    const outsideZoom = !!zoomNodeId && !isInZoom(id);
    if (outsideZoom) {
      setZoomNodeId(null);
      needRender = true;
    }
    const stopAt = outsideZoom ? rootTreeNode?.node.id : activeRoot?.node.id;
    const next = { ...currentCollapsed() };
    let expand = false;
    let cur: string | null | undefined = id;
    const visited = new Set<string>();
    while (cur && cur !== stopAt && !visited.has(cur)) {
      visited.add(cur);
      const tn = flat.byId.get(cur);
      if (!tn) break;
      if (cur !== id && next[cur]) {
        next[cur] = false;
        expand = true;
      }
      if (query && !subtreeMatches(tn, query)) {
        setFilterText("");
        needRender = true;
      }
      if (hideDone && tn.node.status === "done" && !hasUnfinishedDescendant(tn)) {
        setHideDone(false);
        needRender = true;
      }
      cur = flat.parentOf.get(cur);
    }
    if (expand) {
      persistCollapsed(next);
      needRender = true;
    }
    if (needRender) return;

    const row = mainRef.current?.querySelector<HTMLElement>(`.outline-row[data-node-id="${CSS.escape(id)}"]`);
    finish();
    if (!row) return;
    if (addedItem.focus) {
      const input = row.querySelector<HTMLTextAreaElement>("textarea.outline-edit-input");
      if (input && document.activeElement !== input) input.focus({ preventScroll: true });
    }
    row.scrollIntoView({ block: "center", inline: "nearest", behavior: "auto" });
    if (addedItem.focus && p.phone) revealEditedRow();
    flashNode(id);
    // Each local addition is consumed once, after the row and its ancestors are rendered.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [addedItem, tree, flat, collapsed, zoomNodeId, filterText, hideDone, editingId, p.outlineId, p.vaultId]);

  const revealNodeLive = useRef(revealNode);
  revealNodeLive.current = revealNode;
  useEffect(() => {
    const show = () => {
      if (!tree || !pendingNodeHighlight) return;
      const id = pendingNodeHighlight;
      if (flat.byId.has(id)) {
        pendingNodeHighlight = null;
        revealNodeLive.current(id);
      }
    };
    show();
    window.addEventListener("rvw-show-outline-item", show);
    return () => window.removeEventListener("rvw-show-outline-item", show);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tree]);

  const findLive = useRef({ flat, collapsed, zoomNodeId, isInZoom, tree, editingId, persistCollapsed, load, hideDone, filterText, p });
  findLive.current = { flat, collapsed, zoomNodeId, isInZoom, tree, editingId, persistCollapsed, load, hideDone, filterText, p };
  useLayoutEffect(() => {
    if (!tree || !rootTreeNode) return;
    const docs = flat.allIds
      .filter((id) => id !== rootTreeNode.node.id)
      .map((id) => flat.byId.get(id)!.node)
      .filter((n) => !n.deleted)
      .map((n) => ({ id: n.id, text: n.text }));
    const adapter = {
      key: "outline:" + (p.vaultId ?? "primary") + ":" + p.outlineId,
      docs,
      reveal: (id: string) => {
        const s = findLive.current;
        const next = { ...s.collapsed };
        let changed = false;
        let cur = s.flat.parentOf.get(id);
        while (cur) {
          if (next[cur]) {
            next[cur] = false;
            changed = true;
          }
          cur = s.flat.parentOf.get(cur);
        }
        if (changed) s.persistCollapsed(next);
        if (s.zoomNodeId && !s.isInZoom(id)) setZoomNodeId(null);
        const target = s.flat.byId.get(id);
        if (target) {
          let nodeId: string | null | undefined = id;
          while (nodeId) {
            const tn = s.flat.byId.get(nodeId);
            if (!tn) break;
            if (s.filterText.trim() && !subtreeMatches(tn, s.filterText.trim().toLowerCase())) setFilterText("");
            if (s.hideDone && tn.node.status === "done" && !hasUnfinishedDescendant(tn)) setHideDone(false);
            nodeId = s.flat.parentOf.get(nodeId);
          }
        }
      },
      replace: async (changes: { id: string; expected: string; text: string }[]) => {
        if (pendingOutlineEdits.current.size) {
          await Promise.all(Array.from(pendingOutlineEdits.current));
          throw new Error("The outline item you were editing has been saved. Check the matches and try replacing again.");
        }
        const s = findLive.current;
        if (s.editingId) throw new Error("Finish editing the outline item before replacing text.");
        let failed = 0;
        let failure = "";
        try {
          for (const c of changes) {
            const node = s.flat.byId.get(c.id)?.node;
            if (!node || node.text !== c.expected) {
              failed++;
              continue;
            }
            const out = await backend.editOutlineNode({
              vaultId: s.p.vaultId,
              id: c.id,
              text: c.text,
              expectRev: node.head_rev,
            });
            if (out.outcome === "conflict") failed++;
            else if (out.outcome === "saved" && out.warnings.length) s.p.onToast?.(out.warnings[0]);
          }
        } catch (e) {
          failure = errorText(e);
        } finally {
          await findLive.current.load();
          findLive.current.p.onOutlineChanged?.();
        }
        if (failure) throw new Error(failure);
        if (failed) throw new Error(failed === 1 ? "One item changed elsewhere and was not replaced." : failed + " items changed elsewhere and were not replaced.");
      },
    };
    setOutlineFindAdapter(adapter);
    return () => setOutlineFindAdapter(null, adapter);
  }, [tree, rootTreeNode, flat, p.outlineId, p.vaultId]);

  const loadTagTargets = (fresh = false): Promise<TagTarget[]> => {
    if (!tagLoad.current || fresh) {
      const load: Promise<TagTarget[]> = Promise.all([backend.listPages(p.vaultId), backend.listOutlines(p.vaultId)])
        .then(([pages, outlines]) => {
          const targets = buildTagTargets(pages, outlines);
          if (tagLoad.current === load) setTagTargets(targets);
          return targets;
        })
        .catch((e) => {
          if (tagLoad.current === load) tagLoad.current = null;
          p.onToast?.(errorText(e));
          return [] as TagTarget[];
        });
      tagLoad.current = load;
    }
    return tagLoad.current;
  };

  useEffect(() => {
    if (!tree) return;
    const hasTags = (nodes: OutlineTreeNode[]): boolean =>
      nodes.some((tn) => /@[A-Za-z0-9]/.test(tn.node.text) || (tn.node.links ?? []).some((l) => parseTagLink(l)) || hasTags(tn.children));
    if (hasTags(tree.roots) || hasTags(tree.orphans ?? [])) void loadTagTargets(true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tree, p.outlineId, p.vaultId]);

  const updateTagAc = (value: string, caret: number) => {
    const q = tagQueryAt(value, caret);
    if (!q) {
      if (tagAc) setTagAc(null);
      return;
    }
    if (!tagAc) void loadTagTargets(true);
    setTagAc({ ...q, idx: tagAc && tagAc.start === q.start && tagAc.query === q.query ? tagAc.idx : 0 });
  };

  const applyTag = (target: TagTarget) => {
    const ac = tagAc;
    tagPicking.current = false;
    setTagAc(null);
    if (!ac) return;
    const current = editSession.current?.text ?? editText;
    const next = insertTag(current, ac.start, ac.end, target.tag);
    const sessionId = editSession.current?.id;
    if (sessionId) {
      const picks = pickedTags.current.get(sessionId) ?? new Map<string, TagTarget>();
      picks.set(tagSlug(target.tag), target);
      pickedTags.current.set(sessionId, picks);
    }
    const ta = editInputRef.current;
    noteTyping();
    if (ta) changeEditText(ta, next.text);
    else {
      if (editSession.current) editSession.current.text = next.text;
      setEditText(next.text);
    }
    window.setTimeout(() => {
      const el = editInputRef.current;
      if (!el) return;
      el.focus({ preventScroll: true });
      try {
        el.setSelectionRange(next.caret, next.caret);
      } catch {
        // ignore
      }
    }, 0);
  };

  const openTag = async (tag: string, nodeId?: string) => {
    const links = (nodeId && flat.byId.get(nodeId)?.node.links) || [];
    const hit = resolveTagInItem(tag, links, await loadTagTargets(true)).target;
    if (!hit) {
      p.onToast?.(`No page or agent matches @${tag}.`);
      return;
    }
    if (hit.kind === "outline") p.onOpenLinked?.({ kind: "outline", id: hit.id, vaultId: p.vaultId, title: hit.title });
    else p.onOpenLinked?.({ kind: "page", id: hit.id, vaultId: p.vaultId });
  };

  const jumpToNode = async (nodeId: string) => {
    if (flat.byId.has(nodeId)) {
      revealNode(nodeId);
      return;
    }
    try {
      const all = await backend.getOutlineTree(undefined, p.vaultId, false);
      const find = (nodes: OutlineTreeNode[]): OutlineNode | null => {
        for (const tn of nodes) {
          if (tn.node.id === nodeId) return tn.node;
          const hit = find(tn.children);
          if (hit) return hit;
        }
        return null;
      };
      const hit = find(all.roots);
      if (!hit) {
        p.onToast?.("That item is not in this vault, or it was deleted.");
        return;
      }
      if (hit.outline_id === hit.id) {
        p.onOpenLinked?.({ kind: "outline", id: hit.id, vaultId: p.vaultId, title: hit.text });
        return;
      }
      pendingNodeHighlight = hit.id;
      p.onOpenLinked?.({ kind: "outline", id: hit.outline_id, vaultId: p.vaultId });
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const openWikiTarget = async (name: string) => {
    try {
      const [outlines, mounts] = await Promise.all([
        p.vaultId ? Promise.resolve([] as { id: string; title: string; node_count: number; modified_at: number; pending_sealed_secrets: number }[]) : backend.listOutlines(),
        backend.listMountedVaults(),
      ]);
      const shared = resolveSharedLink(name, p.vaultId, outlines, mounts);
      if (shared?.kind === "outline") {
        p.onOpenLinked?.({ kind: "outline", id: shared.id, vaultId: shared.vaultId, title: shared.title });
        return;
      }
      if (shared?.kind === "page") {
        p.onOpenLinked?.({ kind: "page", id: shared.id, vaultId: shared.vaultId });
        return;
      }
      // Inside a mounted vault, look up the page in that vault only.
      if (p.vaultId) {
        const id = await backend.openPageByName(name, true, p.vaultId);
        if (id) p.onOpenLinked?.({ kind: "page", id, vaultId: p.vaultId });
        return;
      }
      const id = await backend.openPageByName(name, true);
      if (id) p.onOpenLinked?.({ kind: "page", id });
    } catch (e) {
      p.onToast?.(errorText(e));
    }
  };

  const openStoredLink = (raw: string, label?: string) => {
    const attachment = attachmentLinkId(raw);
    if (attachment) {
      setAttachmentPreview({ id: attachment, label: label || "Attachment" });
      return;
    }
    const c = classifyLinkTarget(raw);
    if (c.kind === "url") void backend.openUrl(c.target).catch((e) => p.onToast?.(errorText(e)));
    else if (c.kind === "node") void jumpToNode(c.target);
    else void openWikiTarget(c.target);
  };

  const applyMove = async (id: string, req: { newParentId: string; beforeId: string | null; afterId: string | null }) => {
    const node = flat.byId.get(id)?.node;
    if (!node) return;
    const from = spotOf(flat, id);
    try {
      const out = await moveKeepingDraft({
        vaultId: p.vaultId,
        id,
        newParentId: req.newParentId,
        beforeId: req.beforeId,
        afterId: req.afterId,
        expectRev: node.head_rev,
      });
      expandParent(req.newParentId);
      await reloadKeepingPlace();
      p.onOutlineChanged?.();
      noteMove(node, from, out);
    } catch (e) {
      if (!(e instanceof MoveStopped)) setErr(errorText(e));
    }
  };

  const hintAt = (x: number, y: number, sourceId: string): DropHint | null => {
    const el = document.elementFromPoint(x, y) as HTMLElement | null;
    const row = el?.closest<HTMLElement>(".outline-row[data-node-id]");
    const idx = dropIndex();
    if (!idx) return null;
    let hint: DropHint | null = null;
    if (row) {
      const r = row.getBoundingClientRect();
      const targetId = row.dataset.nodeId!;
      hint = { targetId, zone: zoneForPointer(r.top, r.height, y) };
    } else if (el?.closest(".outline-tree") && activeRoot) {
      // Empty space in the tree: place as the last child of the visible root.
      hint = { targetId: activeRoot.node.id, zone: "child" };
    }
    if (!hint) return null;
    return displayedDropToMove({ ...idx, byId: flat.byId }, sourceId, hint, visibleDropChildren, isHidden) ? hint : null;
  };

  const autoScroll = (y: number) => {
    const sc = mainRef.current;
    if (!sc) return;
    const r = sc.getBoundingClientRect();
    if (y < r.top + 36) sc.scrollTop -= 12;
    else if (y > r.bottom - 36) sc.scrollTop += 12;
  };

  const endDrag = (commit: boolean) => {
    const d = dragRef.current;
    dragRef.current = null;
    setDragId(null);
    setDropHint(null);
    document.body.classList.remove("outline-dragging");
    if (!d || !d.active || !commit || !d.hint) return;
    const idx = dropIndex();
    if (!idx) return;
    const req = displayedDropToMove({ ...idx, byId: flat.byId }, d.id, d.hint, visibleDropChildren, isHidden);
    if (req) void applyMove(d.id, req);
  };

  useEffect(() => {
    const move = (e: PointerEvent) => {
      const d = dragRef.current;
      if (!d || e.pointerId !== d.pointerId) return;
      const dist = Math.hypot(e.clientX - d.startX, e.clientY - d.startY);
      if (!d.active) {
        if (d.touch) {
          if (!d.armed) return;
          if (dist < 6) return;
        } else if (dist < 5) {
          return;
        }
        d.active = true;
        suppressClickRef.current = true;
        setDragId(d.id);
        setItemMenu(null);
        document.body.classList.add("outline-dragging");
      }
      if (e.cancelable) e.preventDefault();
      autoScroll(e.clientY);
      const hint = hintAt(e.clientX, e.clientY, d.id);
      d.hint = hint;
      setDropHint(hint);
    };
    const up = (e: PointerEvent) => {
      const d = dragRef.current;
      if (!d || e.pointerId !== d.pointerId) return;
      const wasActive = d.active;
      const armedTouch = d.touch && d.armed && !d.active;
      const id = d.id;
      endDrag(true);
      if (armedTouch) {
        suppressClickRef.current = true;
        openItemMenu(id, d.startX, d.startY);
      }
      if (wasActive) {
        window.setTimeout(() => {
          suppressClickRef.current = false;
        }, 0);
      }
    };
    const cancel = (e: PointerEvent) => {
      const d = dragRef.current;
      if (!d || e.pointerId !== d.pointerId) return;
      endDrag(false);
    };
    window.addEventListener("pointermove", move, { passive: false });
    window.addEventListener("pointerup", up);
    window.addEventListener("pointercancel", cancel);
    return () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      window.removeEventListener("pointercancel", cancel);
    };
  });

  // If a redraw leaves the open editor without focus, Enter and Escape should
  // still finish that edit. Keys aimed at another control keep their own meaning.
  const unfocusedEditKey = useRef<(e: KeyboardEvent) => void>(() => {});
  unfocusedEditKey.current = (e: KeyboardEvent) => {
    if (e.defaultPrevented || e.repeat || e.isComposing) return;
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    if (e.key !== "Enter" && e.key !== "Escape") return;
    const session = editSession.current;
    if (!session) return;
    const t = e.target;
    const unfocused = !t || t === document.body || t === document.documentElement;
    if (!unfocused) return;
    if (itemMenu || toolbarMenu || statusPopup || drawer || pruneModal || isPromptDialogOpen()) return;
    if (document.querySelector?.('[aria-modal="true"]')) return;
    const node = flat.byId.get(session.id)?.node;
    if (!node) return;
    e.preventDefault();
    if (e.key === "Enter") {
      void commitEdit(node, !e.shiftKey);
    } else {
      editSession.current = null;
      setEditingId(null);
      if (draftNewIds.current.has(node.id) && !session.text.trim()) {
        void discardDraft(node.id);
      }
    }
  };
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => unfocusedEditKey.current(e);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const beginPointer = (e: React.PointerEvent, id: string) => {
    // The item being edited can be dragged straight away; its text is saved before the move.
    if (editingId && editingId !== id) return;
    if (e.pointerType === "mouse" && e.button !== 0) return;
    const target = e.target as HTMLElement;
    if (target.closest("input, textarea, .sealed-chip, .outline-inline-link, .outline-link-chip, .outline-caret, .status-mark, .outline-section-phone-add, .outline-row-actions")) return;
    const touch = e.pointerType === "touch" || e.pointerType === "pen";
    dragRef.current = {
      id,
      pointerId: e.pointerId,
      startX: e.clientX,
      startY: e.clientY,
      active: false,
      armed: !touch,
      touch,
      hint: null,
    };
  };

  const renderBranch = (tn: OutlineTreeNode, depth: number) => {
    const { node, children } = tn;
    if (isHidden(tn)) return null;
    const section = isSectionHeading(tn);
    // While searching, open every branch so matches inside folded branches show.
    const isCollapsed = !!collapsed[node.id] && query === "";
    const isEditing = editingId === node.id;
    const indentPx = Math.min(depth, p.phone ? 5 : 8) * (p.phone ? 12 : 20);
    const words = isEditing ? wordCount(editText) : 0;
    const concisionWarn = isEditing && (words > 25 || hasMultiSentence(editText));
    const menuOpen = itemMenu?.id === node.id;
    const metaTitle = `${node.modified_by} · ${formatRelative(node.modified_at)} (${formatExactLocal(node.modified_at)})`;
    const visibleChildren = blockedFirst(children.filter((c) => !isHidden(c)));

    let sectionCount = "";
    if (section) {
      const blocked = countStatus(tn, "blocked");
      sectionCount =
        blocked > 0
          ? `${countStatus(tn, "open")} open · ${blocked} blocked`
          : String(countDescendants(tn));
    }

    const rowClasses = [
      "outline-row",
      isEditing ? "editing" : "",
      section ? "outline-section" : "",
      menuOpen ? "menu-open" : "",
      !section && node.status === "done" ? "is-done" : "",
    ];

    if (dragId === node.id) rowClasses.push("is-dragging");
    if (highlightId === node.id) rowClasses.push("is-jump-target");
    if (dropHint && dropHint.targetId === node.id) rowClasses.push(`drop-${dropHint.zone}`);
    const rowClassName = rowClasses.filter(Boolean).join(" ");

    return (
      <div key={node.id} className="outline-branch">
        <div
          className={rowClassName}
          data-node-id={node.id}
          style={{ paddingLeft: `${indentPx}px` }}
          title={section ? undefined : metaTitle}
          onContextMenu={(e) => {
            e.preventDefault();
            openItemMenu(node.id, e.clientX, e.clientY);
          }}
          onPointerDown={(e) => {
            beginPointer(e, node.id);
            if (e.pointerType !== "touch" && e.pointerType !== "pen") return;
            if ((e.target as HTMLElement).closest("input, .sealed-chip")) return;
            cancelLongPress();
            const x = e.clientX;
            const y = e.clientY;
            const timer = window.setTimeout(() => {
              if (longPressRef.current) longPressRef.current.fired = true;
              touchSelectionGuard.current?.clearForMenu();
              suppressClickRef.current = true;
              // Arm dragging: moving now drags the item, lifting without moving opens the menu.
              const d = dragRef.current;
              if (d && d.id === node.id) d.armed = true;
            }, LONG_PRESS_MS);
            longPressRef.current = { timer, x, y, fired: false };
          }}
          onPointerMove={(e) => {
            const lp = longPressRef.current;
            if (!lp || lp.fired) return;
            if (Math.abs(e.clientX - lp.x) > LONG_PRESS_MOVE_PX || Math.abs(e.clientY - lp.y) > LONG_PRESS_MOVE_PX) {
              cancelLongPress();
            }
          }}
          onPointerUp={() => {
            const lp = longPressRef.current;
            const d = dragRef.current;
            if (lp?.fired && d && d.touch && !d.active) {
              // Lifted after a long press without dragging: show the item menu.
              suppressClickRef.current = true;
              openItemMenu(node.id, lp.x, lp.y);
              dragRef.current = null;
            }
            cancelLongPress();
          }}
          onPointerCancel={cancelLongPress}
          onClickCapture={(e) => {
            if (suppressClickRef.current) {
              suppressClickRef.current = false;
              e.preventDefault();
              e.stopPropagation();
            }
          }}
        >
          <button
            type="button"
            className="outline-drag-handle"
            title="Drag to move"
            aria-label="Drag to move"
            tabIndex={-1}
            onMouseDown={(e) => {
              if (editingId === node.id) e.preventDefault();
            }}
            onPointerDown={(e) => {
              e.stopPropagation();
              if (editingId === node.id && e.pointerType === "mouse") e.preventDefault();
              beginPointer(e, node.id);
              const d = dragRef.current;
              if (d && d.id === node.id) d.armed = true;
            }}
            onClick={(e) => e.stopPropagation()}
          >
            <span aria-hidden="true">⠿</span>
          </button>

          <button
            type="button"
            className={`outline-caret ${children.length === 0 ? "leaf" : ""}`}
            onClick={() => children.length > 0 && toggleCollapse(node.id)}
            aria-label={isCollapsed ? "Expand" : "Collapse"}
            aria-expanded={children.length > 0 ? !isCollapsed : undefined}
            tabIndex={children.length === 0 ? -1 : 0}
          >
            {children.length > 0 ? (isCollapsed ? "▸" : "▾") : ""}
          </button>

          {!section && (
            <button
              type="button"
              className={`status-mark status-${node.status}`}
              onClick={(e) => {
                const anchor = e.currentTarget;
                setItemMenu(null);
                setToolbarMenu(null);
                setStatusPopup(statusPopup?.kind === "menu" && statusPopup.anchor === anchor
                  ? null
                  : { kind: "menu", node, anchor });
              }}
              onPointerDown={(e) => {
                if (e.pointerType === "touch" || e.pointerType === "pen") {
                  e.stopPropagation();
                  cancelLongPress();
                }
              }}
              title={`Status: ${node.status}. Choose to change.`}
              aria-label={`Status: ${node.status}`}
              aria-haspopup="menu"
              aria-expanded={statusPopup?.kind === "menu" && statusPopup.node.id === node.id}
            >
              <span aria-hidden="true">{STATUS_MARKS[node.status]}</span>
            </button>
          )}

          <div className="outline-row-main">
            {isEditing ? (
              <div className="outline-edit-wrap">
                <textarea
                  ref={editInputRef}
                  rows={1}
                  className="outline-edit-input"
                  value={editText}
                  placeholder={draftNewIds.current.has(node.id) ? "New item" : undefined}
                  onChange={(e) => {
                    noteTyping();
                    changeEditText(e.currentTarget, e.target.value);
                    updateTagAc(e.target.value, e.currentTarget.selectionStart ?? e.target.value.length);
                  }}
                  onFocus={() => {
                    lastTypedAt.current = Date.now();
                  }}
                  onBlur={() => {
                    if (tagPicking.current) return;
                    setTagAc(null);
                    void commitEdit(node, false);
                  }}
                  onKeyDown={(e) => {
                    if (tagAc && !e.nativeEvent?.isComposing) {
                      const n = tagMatches.length;
                      if (n > 0 && (e.key === "ArrowDown" || e.key === "ArrowUp") && !e.altKey && !e.metaKey && !e.ctrlKey) {
                        e.preventDefault();
                        e.stopPropagation();
                        const step = e.key === "ArrowDown" ? 1 : -1;
                        setTagAc({ ...tagAc, idx: (tagAc.idx + step + n) % n });
                        return;
                      }
                      if (n > 0 && (e.key === "Enter" || e.key === "Tab")) {
                        e.preventDefault();
                        e.stopPropagation();
                        applyTag(tagMatches[tagAc.idx] ?? tagMatches[0]);
                        return;
                      }
                      if (e.key === "Escape") {
                        e.preventDefault();
                        e.stopPropagation();
                        setTagAc(null);
                        return;
                      }
                    }
                    if (e.key === "Enter") {
                      // Items are single bullets, so Enter saves. Shift+Enter does the same.
                      e.preventDefault();
                      commitEdit(node, !e.shiftKey);
                    } else if (e.key === "Escape") {
                      e.preventDefault();
                      editSession.current = null;
                      setEditingId(null);
                      if (draftNewIds.current.has(node.id) && !editText.trim()) {
                        void discardDraft(node.id);
                      }
                    } else if (isMoveShortcut(e)) {
                      e.preventDefault();
                      e.stopPropagation();
                      const ta = e.currentTarget;
                      const session = editSession.current;
                      const start = ta.selectionStart;
                      const end = ta.selectionEnd;
                      void handleMoveVertical(node, e.key === "ArrowUp" ? -1 : 1).then(() => {
                        window.setTimeout(() => {
                          const current = editInputRef.current;
                          if (!current || !session || editSession.current !== session) return;
                          if (document.activeElement === current || document.activeElement === document.body || !document.activeElement) {
                            current.focus({ preventScroll: true });
                            if (current.value === ta.value) {
                              try {
                                current.setSelectionRange(start, end);
                              } catch {
                                // ignore
                              }
                            }
                          }
                        }, 0);
                      });
                    } else if (e.key === "Tab") {
                      e.preventDefault();
                      e.stopPropagation();
                      const outdent = e.shiftKey;
                      const caret = e.currentTarget.selectionStart ?? editText.length;
                      if (draftNewIds.current.has(node.id) && !editText.trim()) {
                        void commitEdit(node, false);
                        return;
                      }
                      const session = editSession.current;
                      void (outdent ? handleOutdent(node) : handleIndent(node)).then(() => {
                        if (!session || editSession.current !== session) return;
                        // Stay in the same field so repeated Tab / Shift+Tab keeps working.
                        window.setTimeout(() => {
                          const ta = editInputRef.current;
                          if (!ta || editSession.current !== session) return;
                          ta.focus({ preventScroll: true });
                          try {
                            ta.setSelectionRange(caret, caret);
                          } catch {
                            // ignore
                          }
                        }, 0);
                      });
                    }
                  }}
                />
                {tagAc && tagMatches.length > 0 && (
                  <div
                    className="wiki-autocomplete outline-tag-autocomplete"
                    role="listbox"
                    aria-label="Page and agent suggestions"
                    onPointerDown={(e) => {
                      // Keep the editor open while a suggestion is tapped or clicked.
                      e.stopPropagation();
                      tagPicking.current = true;
                      window.setTimeout(() => {
                        tagPicking.current = false;
                      }, 800);
                    }}
                    onMouseDown={(e) => e.preventDefault()}
                  >
                    {tagMatches.map((t, i) => (
                      <button
                        key={`${t.kind}:${t.id}`}
                        type="button"
                        role="option"
                        aria-selected={i === tagAc.idx}
                        className={`wiki-ac-item ${i === tagAc.idx ? "active" : ""}`}
                        onMouseDown={(e) => e.preventDefault()}
                        onClick={(e) => {
                          e.preventDefault();
                          e.stopPropagation();
                          applyTag(t);
                        }}
                      >
                        <span className="wiki-ac-label">
                          {t.kind === "outline" ? "≡ " : ""}
                          {t.label}
                        </span>
                        <span className="wiki-ac-group tiny muted">
                          @{t.tag} · {t.agent ? "Agent" : t.kind === "outline" ? "Outline" : "Page"}
                        </span>
                      </button>
                    ))}
                  </div>
                )}
                {concisionWarn && (
                  <div className="outline-concision-hint">
                    {words}w · keep bullets concise (≤25w, 1 sentence)
                  </div>
                )}
              </div>
            ) : section ? (
              <button
                type="button"
                className="outline-section-title"
                onClick={() => toggleCollapse(node.id)}
                aria-expanded={!isCollapsed}
              >
                <span className="outline-node-text">{node.text}</span>
              </button>
            ) : (
              <NodeTextDisplay
                text={node.text}
                onClickText={() => startEdit(node)}
                onClickSecret={(secretId) =>
                  setDrawer({ kind: "secrets", nodeId: node.id, secretId })
                }
                onOpenUrl={(url) => void backend.openUrl(url).catch((e) => p.onToast?.(errorText(e)))}
                onOpenWiki={(target) => void openWikiTarget(target)}
                onOpenNode={(id) => void jumpToNode(id)}
                onOpenTag={(tag) => void openTag(tag, node.id)}
                tagLinks={node.links}
                tagTargets={tagTargets}
              />
            )}
            {!section && !isEditing && node.status === "blocked" && (
              <span className="status-word status-word-blocked">Blocked</span>
            )}
            {node.links.map((lnk, i) => {
                if (parseTagLink(lnk)) return null;
                const target = storedLinkTarget(lnk);
                const attachment = attachmentLinkId(target);
                if (isEditing && !attachment) return null;
                const kind = classifyLinkTarget(target).kind;
                return (
                  <button
                    key={i}
                    type="button"
                    className={`outline-link-chip outline-link-chip-${attachment ? "attachment" : kind}`}
                    onPointerDown={(e) => e.stopPropagation()}
                    onMouseDown={(e) => { if (attachment && isEditing) e.preventDefault(); }}
                    onClick={(e) => {
                      e.stopPropagation();
                      openStoredLink(target, lnk.label);
                    }}
                    title={target}
                    aria-label={`Open link ${lnk.label || target}`}
                  >
                    {attachment ? <OutlineAttachmentThumbnail id={attachment} label={lnk.label} /> :
                      kind === "url" ? "↗" : kind === "node" ? "↳" : "▤"} {lnk.label || target}
                  </button>
                );
              })}
          </div>

          {section && (
            <span className={`outline-section-count ${countStatus(tn, "blocked") > 0 ? "has-blocked" : ""}`}>
              {sectionCount}
            </span>
          )}

          <span className="outline-row-changed-slot">
            {(section || !isEditing) && dotRows.has(node.id) && changedDot}
          </span>

          {p.phone && section && (
            <button
              type="button"
              className="icon-btn tiny outline-section-phone-add"
              onPointerDown={(e) => {
                e.stopPropagation();
                cancelLongPress();
              }}
              onClick={(e) => {
                e.stopPropagation();
                void handleAddChild(node.id);
              }}
              title="Add child"
              aria-label="Add child"
            >
              ＋
            </button>
          )}

          <div className="outline-row-actions">
            {!p.phone && !section && (
              <>
                <button
                  type="button"
                  className="icon-btn tiny"
                  onClick={() => handleOutdent(node)}
                  title="Outdent (Shift+Tab)"
                  aria-label="Outdent"
                  tabIndex={-1}
                >
                  ⇤
                </button>
                <button
                  type="button"
                  className="icon-btn tiny"
                  onClick={() => handleIndent(node)}
                  title="Indent (Tab)"
                  aria-label="Indent"
                  tabIndex={-1}
                >
                  ⇥
                </button>
              </>
            )}
            {!p.phone && (
              <button
                type="button"
                className="icon-btn tiny"
                onClick={() => handleAddChild(node.id)}
                title="Add child"
                tabIndex={-1}
              >
                ＋
              </button>
            )}
            <button
              type="button"
              className="icon-btn tiny outline-more-btn"
              onClick={(e) => {
                if (menuOpen) {
                  setItemMenu(null);
                  return;
                }
                const r = e.currentTarget.getBoundingClientRect();
                openItemMenu(node.id, r.right, r.bottom);
              }}
              title="Item actions"
              aria-label="Item actions"
              aria-haspopup="menu"
            >
              ⋯
            </button>
          </div>
        </div>

        {!isCollapsed && visibleChildren.map((child) => renderBranch(child, depth + 1))}
      </div>
    );
  };

  const menuNode = itemMenu ? flat.byId.get(itemMenu.id) ?? null : null;
  const itemMenuItems: MenuItem[] = menuNode
    ? [
        { label: "Edit", onClick: () => startEdit(menuNode.node) },
        { label: "Details", onClick: () => setDetailsId(menuNode.node.id) },
        { label: "Add child", onClick: () => handleAddChild(menuNode.node.id), separator: true },
        { label: "Add sibling", onClick: () => handleAddSibling(menuNode.node) },
        { label: "Indent", onClick: () => handleIndent(menuNode.node), separator: true },
        { label: "Outdent", onClick: () => handleOutdent(menuNode.node) },
        { label: "Move up", hint: IS_MAC_LIKE ? "⌥⇧↑" : "Alt+Shift+↑", onClick: () => handleMoveVertical(menuNode.node, -1) },
        { label: "Move down", hint: IS_MAC_LIKE ? "⌥⇧↓" : "Alt+Shift+↓", onClick: () => handleMoveVertical(menuNode.node, 1) },
        {
          label: "Zoom in",
          separator: true,
          onClick: () => setZoomNodeId(menuNode.node.id),
        },
        { label: "History", onClick: () => setDrawer({ kind: "timeline", nodeId: menuNode.node.id }) },
        ...STATUSES.filter((s) => s !== menuNode.node.status).map((s, i) => ({
          label: `Mark ${s}`,
          separator: i === 0,
          onClick: () => handleStatus(menuNode.node, s),
        })),
        { label: "Archive branch", separator: true, onClick: () => handleArchive(menuNode.node) },
        { label: "Delete", onClick: () => handleDelete(menuNode.node) },
      ]
    : [];

  const toolbarMenuItems: MenuItem[] = [
    {
      label: findOpen ? "Close filter" : "Filter items…",
      onClick: () => {
        if (findOpen) {
          setFilterText("");
          setFindOpen(false);
        } else {
          setFindOpen(true);
          setTimeout(() => findInputRef.current?.focus(), 0);
        }
      },
    },
    { label: hideDone ? "Show done items" : "Hide done items", onClick: () => setHideDone(!hideDone) },
    { label: "Expand all", separator: true, onClick: expandAll },
    { label: "Collapse all", onClick: collapseAll },
    {
      label: "Timeline",
      onClick: () => setDrawer(drawer?.kind === "timeline" ? null : { kind: "timeline" }),
    },
    ...(activeRoot
      ? [{ label: "Archive outline", separator: true, onClick: () => handleArchive(activeRoot.node) }]
      : []),
    ...(p.isOwner
      ? [
          {
            label: "Prune history…",
            onClick: () =>
              setPruneModal({ keepPerNode: 20, beforeDays: 90, preview: null, busy: false }),
          },
        ]
      : []),
    ...(rootTreeNode
      ? [
          {
            label: "Delete outline…",
            separator: true,
            danger: true,
            onClick: () => void handleDeleteOutline(),
          },
        ]
      : []),
  ];

  const detailsNode = detailsId ? flat.byId.get(detailsId)?.node ?? null : null;
  const editingNode = editingId ? flat.byId.get(editingId)?.node ?? null : null;
  const keepFocus = (e: React.SyntheticEvent) => e.preventDefault();

  if (loading && !tree) {
    return <div className="outline-view muted" data-outline-file-drop={`outline:${p.vaultId ?? "primary"}:${p.outlineId}`}>Loading outline…</div>;
  }

  return (
    <div className="outline-shell" data-outline-file-drop={`outline:${p.vaultId ?? "primary"}:${p.outlineId}`}>
      <div
        ref={mainRef}
        className={`outline-main safe-area safe-area-content${p.phone && editingNode ? " editing-active" : ""}`}>
        <div className="outline-toolbar">
          <div className="outline-title-group">
            {p.mountName && <span className="shared-badge">Shared · {p.mountName}</span>}
            {activeRoot && (
              <h2
                className="outline-title"
                onClick={() => startEdit(activeRoot.node)}
                title="Click to rename outline"
              >
                {activeRoot.node.text}
                {dotRows.has(TITLE_DOT) && changedDot}
              </h2>
            )}
            {heldUpdates > 0 && <OutlineUpdatesPill count={heldUpdates} onApply={applyHeldUpdates} />}
          </div>
          <div className="outline-toolbar-actions">
            {p.phone && p.onFind && <FindButton outline onClick={p.onFind} />}
            {findOpen && (
              <input
                ref={findInputRef}
                type="search"
                className="outline-filter"
                value={filterText}
                onChange={(e) => setFilterText(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Escape") {
                    setFilterText("");
                    setFindOpen(false);
                  }
                }}
                placeholder="Filter"
                aria-label="Filter this outline"
              />
            )}
            <button
              type="button"
              className={`outline-icon-btn outline-secrets-btn ${drawer?.kind === "secrets" ? "active" : ""}`}
              onClick={() =>
                setDrawer(drawer?.kind === "secrets" ? null : { kind: "secrets" })
              }
              aria-label={pendingSecretsCount > 0 ? `Secrets (${pendingSecretsCount} waiting)` : "Secrets"}
              title="Secrets"
            >
              <span aria-hidden="true">🔒</span>
              {pendingSecretsCount > 0 && <span className="outline-secrets-count">{pendingSecretsCount}</span>}
            </button>
            <button
              type="button"
              className={`outline-icon-btn outline-status-key-btn ${statusPopup?.kind === "key" ? "active" : ""}`}
              aria-label="Status key"
              aria-haspopup="dialog"
              aria-expanded={statusPopup?.kind === "key"}
              title="What the status icons mean"
              onClick={(e) => {
                const anchor = e.currentTarget;
                setItemMenu(null);
                setToolbarMenu(null);
                setStatusPopup(statusPopup?.kind === "key" ? null : { kind: "key", anchor });
              }}
            >
              <span aria-hidden="true">{p.phone ? "?" : "Key"}</span>
            </button>
            <button
              type="button"
              className={`outline-icon-btn outline-overflow-btn ${toolbarMenu || drawer?.kind === "timeline" || hideDone || filterText ? "active" : ""}`}
              aria-label="More outline actions"
              aria-haspopup="menu"
              title="Find, hide done, expand, collapse, timeline, archive and prune history"
              onClick={(e) => {
                if (toolbarMenu) {
                  setToolbarMenu(null);
                  return;
                }
                setItemMenu(null);
                setStatusPopup(null);
                const r = e.currentTarget.getBoundingClientRect();
                setToolbarMenu({ x: r.right, y: r.bottom });
              }}
            >
              ⋯
            </button>
          </div>
        </div>

        {breadcrumbs.length > 1 && (
          <nav className="outline-breadcrumbs" aria-label="Zoom breadcrumbs">
            {breadcrumbs.map((b, i) => (
              <span key={b.id}>
                {i > 0 && " / "}
                <button
                  type="button"
                  className="link-btn small"
                  onClick={() => setZoomNodeId(i === 0 ? null : b.id)}
                >
                  {b.text}
                </button>
              </span>
            ))}
          </nav>
        )}

        {err && <div className="error small">{err}</div>}

        <div className="outline-tree">
          {activeRoot ? (
            <>
              {activeRoot.children.length === 0 && (
                <div className="muted small outline-empty">
                  No items yet. Add one below — press Enter to add siblings, Tab / Shift+Tab to indent or outdent.
                </div>
              )}
              {blockedFirst(activeRoot.children).map((child) => renderBranch(child, 0))}
              {activeRoot.children.length > 0 &&
                activeRoot.children.every((child) => isHidden(child)) && (
                  <div className="muted small outline-empty">
                    {filterText.trim() ? "No items match this search." : "All items are done and hidden."}
                  </div>
                )}
            </>
          ) : (
            <div className="muted small">Outline not found.</div>
          )}
        </div>

        {activeRoot && (
          <form className="outline-quick-add" onSubmit={handleQuickAddRootChild}>
            <input
              type="text"
              value={newItemText}
              onChange={(e) => setNewItemText(e.target.value)}
              placeholder="Add an item to this outline…"
            />
            <button type="submit" className="primary small" disabled={!newItemText.trim()}>
              Add
            </button>
          </form>
        )}
      </div>

      {statusPopup && statusPopup.anchor.isConnected &&
        (statusPopup.kind === "key" || flat.byId.has(statusPopup.node.id)) && (
        <OutlineStatusPopup
          key={statusPopup.kind === "menu" ? statusPopup.node.id : "key"}
          anchor={statusPopup.anchor}
          phone={p.phone}
          kind={statusPopup.kind}
          current={statusPopup.kind === "menu" ? statusPopup.node.status : undefined}
          onSelect={statusPopup.kind === "menu" ? (status) => void handleStatus(statusPopup.node, status) : undefined}
          onClose={() => setStatusPopup(null)}
        />
      )}

      {itemMenu && menuNode && (
        <ContextMenu
          x={itemMenu.x}
          y={itemMenu.y}
          items={itemMenuItems}
          onClose={() => setItemMenu(null)}
        />
      )}

      {toolbarMenu && (
        <ContextMenu
          x={toolbarMenu.x}
          y={toolbarMenu.y}
          items={toolbarMenuItems}
          onClose={() => setToolbarMenu(null)}
        />
      )}

      {detailsNode && (
        <aside
          className={`outline-drawer outline-details ${p.phone ? "outline-sheet safe-area" : ""}`}
          aria-label="Item details"
        >
          <div className="drawer-head">
            <h3>Details</h3>
            <button type="button" className="icon-btn" onClick={() => setDetailsId(null)} aria-label="Close details">
              ✕
            </button>
          </div>
          <div className="outline-details-text">{detailsNode.text}</div>
          <dl className="outline-details-list">
            <dt>Status</dt>
            <dd>
              <span className={`status-mark status-${detailsNode.status}`} aria-hidden="true">
                {STATUS_MARKS[detailsNode.status]}
              </span>{" "}
              {detailsNode.status}
            </dd>
            <dt>Last changed by</dt>
            <dd>{detailsNode.modified_by}</dd>
            <dt>Last changed</dt>
            <dd>
              {formatExactLocal(detailsNode.modified_at)}
              <span className="muted"> · {formatRelative(detailsNode.modified_at)}</span>
            </dd>
            <dt>Created</dt>
            <dd>{formatExactLocal(detailsNode.created_at)}</dd>
            {detailsNode.links.some((lnk) => !parseTagLink(lnk)) && (
              <>
                <dt>Links</dt>
                <dd className="outline-details-links">
                  {detailsNode.links.filter((lnk) => !parseTagLink(lnk)).map((lnk, i) => {
                    const target = storedLinkTarget(lnk);
                    return (
                      <button
                        key={i}
                        type="button"
                        className="link-btn small"
                        onClick={() => openStoredLink(target, lnk.label)}
                        title={target}
                      >
                        ↗ {lnk.label || target}
                      </button>
                    );
                  })}
                </dd>
              </>
            )}
          </dl>
          <div className="row gap-sm">
            <button
              type="button"
              className="small"
              onClick={() => {
                startEdit(detailsNode);
                setDetailsId(null);
              }}
            >
              Edit
            </button>
            <button
              type="button"
              className="small"
              onClick={() => {
                setDrawer({ kind: "timeline", nodeId: detailsNode.id });
                setDetailsId(null);
              }}
            >
              History
            </button>
          </div>
        </aside>
      )}

      {p.phone && editingNode && (
        <div
          className="outline-edit-bar safe-area"
          role="toolbar"
          aria-label="Editing tools"
          style={{ bottom: `${keyboardInset}px` }}
        >
          <button type="button" onPointerDown={keepFocus} onMouseDown={keepFocus} onClick={() => handleOutdent(editingNode)} aria-label="Outdent">⇤</button>
          <button type="button" onPointerDown={keepFocus} onMouseDown={keepFocus} onClick={() => handleIndent(editingNode)} aria-label="Indent">⇥</button>
          {p.onAddImage && (
            <button
              type="button"
              className="outline-add-image"
              onPointerDown={keepFocus}
              onMouseDown={keepFocus}
              onClick={() => void p.onAddImage?.(editingNode.id)}
              aria-label="Add image"
              title="Add image"
            >
              +
            </button>
          )}
          <button
            type="button"
            onPointerDown={keepFocus}
            onMouseDown={keepFocus}
            onClick={() => {
              const n = editingNode;
              commitEdit(n, false).then(() => setDetailsId(n.id));
            }}
          >
            Details
          </button>
          <button
            type="button"
            className="primary"
            onPointerDown={keepFocus}
            onMouseDown={keepFocus}
            onClick={() => commitEdit(editingNode, false)}
          >
            Done
          </button>
        </div>
      )}

      {drawer?.kind === "timeline" && (
        <OutlineTimeline
          vaultId={p.vaultId}
          outlineId={p.outlineId}
          nodeId={drawer.nodeId}
          phone={p.phone}
          onClearNodeScope={() => setDrawer({ kind: "timeline", nodeId: null })}
          onRestored={() => {
            load();
            p.onOutlineChanged?.();
          }}
          onOpenSecret={(nodeId, secretId) =>
            setDrawer({ kind: "secrets", nodeId, secretId })
          }
          onClose={() => setDrawer(null)}
          onToast={p.onToast}
        />
      )}

      {drawer?.kind === "secrets" && (
        <SealedSecretsPanel
          vaultId={p.vaultId}
          nodeId={drawer.nodeId}
          highlightSecretId={drawer.secretId}
          phone={p.phone}
          isOwner={p.isOwner}
          onClose={() => setDrawer(null)}
          onChanged={() => {
            load();
            p.onOutlineChanged?.();
          }}
          onToast={p.onToast}
        />
      )}

      {pruneModal && (
        <Modal title="Prune Outline Revision History" onClose={() => setPruneModal(null)}>
          <p className="muted small">
            Revisions are kept forever until you prune manually. Unsynced revisions,
            unresolved conflicts, and each node&apos;s current head revision are always protected.
          </p>
          <div className="stack gap-sm">
            <label className="small">
              Keep at least N revisions per node:
              <input
                type="number"
                min={1}
                value={pruneModal.keepPerNode}
                onChange={(e) =>
                  setPruneModal({
                    ...pruneModal,
                    keepPerNode: Number(e.target.value) || 1,
                    preview: null,
                  })
                }
              />
            </label>
            <label className="small">
              Prune revisions older than (days):
              <input
                type="number"
                min={0}
                value={pruneModal.beforeDays}
                onChange={(e) =>
                  setPruneModal({
                    ...pruneModal,
                    beforeDays: Number(e.target.value) || 0,
                    preview: null,
                  })
                }
              />
            </label>
            {pruneModal.preview && (
              <div className="prune-preview small">
                <strong>Dry-run preview:</strong> {pruneModal.preview.candidate_count} revision(s)
                would be pruned; {pruneModal.preview.protected_count} protected revision(s) kept.
              </div>
            )}
            <div className="row gap-sm">
              <button
                type="button"
                className="small"
                disabled={pruneModal.busy}
                onClick={() => runPrune(false)}
              >
                Preview Dry-Run
              </button>
              <button
                type="button"
                className="small danger"
                disabled={pruneModal.busy || !pruneModal.preview || pruneModal.preview.candidate_count === 0}
                onClick={() => runPrune(true)}
              >
                Apply Prune
              </button>
            </div>
          </div>
        </Modal>
      )}
      {attachmentPreview && (
        <OutlineAttachmentPreview
          key={attachmentPreview.id}
          id={attachmentPreview.id}
          label={attachmentPreview.label}
          onClose={() => setAttachmentPreview(null)}
          onSave={p.onSaveAttachment}
        />
      )}
    </div>
  );
}
