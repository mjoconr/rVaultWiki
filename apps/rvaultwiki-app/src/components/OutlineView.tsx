import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { backend, errorText } from "../api";
import type {
  OutlineNode,
  OutlinePruneReport,
  OutlineStatus,
  OutlineTree,
  OutlineTreeNode,
} from "../types";
import { OutlineTimeline } from "./OutlineTimeline";
import { SealedSecretsPanel } from "./SealedSecretsPanel";
import { Modal } from "./Modal";
import { ContextMenu, type MenuItem } from "./ContextMenu";
import { confirmDialog } from "./PromptDialog";

interface Props {
  vaultId?: string;
  outlineId: string;
  mountName?: string;
  isOwner: boolean;
  phone?: boolean;
  refreshTick?: number;
  onOutlineChanged?: () => void;
  onRootTitleChange?: (title: string) => void;
  onOpenArchivedPage?: (pageId: string, vaultId?: string) => void;
  onToast?: (msg: string) => void;
  /** Called after this outline was deleted, so the tab can be closed. */
  onOutlineDeleted?: () => void;
}

const STATUSES: OutlineStatus[] = ["open", "decided", "done", "blocked", "info"];

/** Small status symbols. Each status has its own shape, so colour is never the only cue. */
const STATUS_MARKS: Record<OutlineStatus, string> = {
  open: "○",
  done: "✓",
  blocked: "!",
  decided: "◆",
  info: "•",
};

const LONG_PRESS_MS = 500;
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

/** Render node text with `[[secret:ssec_...|Label]]` folded into masked chips. */
function NodeTextDisplay({
  text,
  onClickText,
  onClickSecret,
}: {
  text: string;
  onClickText: () => void;
  onClickSecret: (secretId: string) => void;
}) {
  const parts: ({ kind: "text"; value: string } | { kind: "secret"; id: string; label: string })[] = [];
  const re = /\[\[secret:([^|\]]+)(?:\|([^\]]*))?\]\]/g;
  let last = 0;
  let m: RegExpExecArray | null;
  while ((m = re.exec(text)) !== null) {
    if (m.index > last) {
      parts.push({ kind: "text", value: text.slice(last, m.index) });
    }
    parts.push({
      kind: "secret",
      id: m[1],
      label: (m[2] ?? "Sealed secret").trim() || "Sealed secret",
    });
    last = m.index + m[0].length;
  }
  if (last < text.length) {
    parts.push({ kind: "text", value: text.slice(last) });
  }

  return (
    <span className="outline-node-text" onClick={onClickText}>
      {parts.map((part, idx) =>
        part.kind === "secret" ? (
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
        ) : (
          <span key={idx}>{part.value}</span>
        )
      )}
    </span>
  );
}

interface FlatIndex {
  byId: Map<string, OutlineTreeNode>;
  parentOf: Map<string, string | null>;
  siblingsOf: Map<string, OutlineTreeNode[]>;
  allIds: string[];
}

function indexTree(roots: OutlineTreeNode[]): FlatIndex {
  const byId = new Map<string, OutlineTreeNode>();
  const parentOf = new Map<string, string | null>();
  const siblingsOf = new Map<string, OutlineTreeNode[]>();
  const allIds: string[] = [];

  const walk = (nodes: OutlineTreeNode[], parentId: string | null) => {
    for (const tn of nodes) {
      byId.set(tn.node.id, tn);
      parentOf.set(tn.node.id, parentId);
      siblingsOf.set(tn.node.id, nodes);
      allIds.push(tn.node.id);
      walk(tn.children, tn.node.id);
    }
  };
  walk(roots, null);
  return { byId, parentOf, siblingsOf, allIds };
}

export function OutlineView(p: Props) {
  const collapseKey = `rvw.outline.collapsed.${p.vaultId ?? "primary"}.${p.outlineId}`;
  const [tree, setTree] = useState<OutlineTree | null>(null);
  const [loading, setLoading] = useState(true);
  const [err, setErr] = useState<string | null>(null);
  const [pendingSecretsCount, setPendingSecretsCount] = useState(0);

  const [collapsed, setCollapsed] = useState<Record<string, boolean>>(() => {
    try {
      const raw = localStorage.getItem(collapseKey);
      return raw ? JSON.parse(raw) : {};
    } catch {
      return {};
    }
  });
  const [zoomNodeId, setZoomNodeId] = useState<string | null>(null);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editText, setEditText] = useState("");
  const [itemMenu, setItemMenu] = useState<{ id: string; x: number; y: number } | null>(null);
  const [toolbarMenu, setToolbarMenu] = useState<{ x: number; y: number } | null>(null);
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

  const load = useCallback(async () => {
    setErr(null);
    try {
      const [t, secrets] = await Promise.all([
        backend.getOutlineTree(p.outlineId, p.vaultId, false),
        backend.listSealedSecrets(p.vaultId),
      ]);
      setTree(t);
      setPendingSecretsCount(secrets.filter((s) => s.outline_id === p.outlineId).length);
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setLoading(false);
    }
  }, [p.outlineId, p.vaultId]);

  useEffect(() => {
    setLoading(true);
    setZoomNodeId(null);
    setEditingId(null);
    setItemMenu(null);
    setToolbarMenu(null);
    setDetailsId(null);
    load();
  }, [load, p.refreshTick]);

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

  const persistCollapsed = (next: Record<string, boolean>) => {
    setCollapsed(next);
    try {
      localStorage.setItem(collapseKey, JSON.stringify(next));
    } catch {
      // ignore storage quota errors
    }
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
    persistCollapsed({ ...collapsed, [id]: !collapsed[id] });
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

  const startEdit = (node: OutlineNode) => {
    setItemMenu(null);
    setEditingId(node.id);
    setEditText(node.text);
    setTimeout(() => editInputRef.current?.focus(), 0);
  };

  const commitEdit = async (node: OutlineNode, addSiblingAfter = false) => {
    const trimmed = editText.trim();
    setEditingId(null);
    if (!trimmed || trimmed === node.text) {
      if (addSiblingAfter) {
        await handleAddSibling(node);
      }
      return;
    }
    try {
      const out = await backend.editOutlineNode({
        vaultId: p.vaultId,
        id: node.id,
        text: trimmed,
        expectRev: node.head_rev,
      });
      if (out.outcome === "conflict") {
        p.onToast?.("Edit conflicted with a remote change — conflict recorded in Timeline");
      } else if (out.outcome === "saved" && out.warnings.length > 0) {
        p.onToast?.(out.warnings[0]);
      }
      await load();
      p.onOutlineChanged?.();
      if (addSiblingAfter) {
        await handleAddSibling(node);
      }
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const handleAddChild = async (parentId: string, initialText = "New item") => {
    try {
      const out = await backend.addOutlineNode({
        vaultId: p.vaultId,
        parentId,
        text: initialText,
      });
      if (collapsed[parentId]) {
        persistCollapsed({ ...collapsed, [parentId]: false });
      }
      await load();
      p.onOutlineChanged?.();
      if (out.outcome === "saved") {
        startEdit(out.node);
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
      await load();
      p.onOutlineChanged?.();
      if (out.outcome === "saved") {
        startEdit(out.node);
      }
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const handleIndent = async (node: OutlineNode) => {
    const sibs = flat.siblingsOf.get(node.id) ?? [];
    const idx = sibs.findIndex((s) => s.node.id === node.id);
    if (idx <= 0) return;
    const prevSibling = sibs[idx - 1].node;
    try {
      await backend.moveOutlineNode({
        vaultId: p.vaultId,
        id: node.id,
        newParentId: prevSibling.id,
        expectRev: node.head_rev,
      });
      if (collapsed[prevSibling.id]) {
        persistCollapsed({ ...collapsed, [prevSibling.id]: false });
      }
      await load();
      p.onOutlineChanged?.();
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const handleOutdent = async (node: OutlineNode) => {
    const parentId = flat.parentOf.get(node.id);
    if (!parentId) return;
    const grandParentId = flat.parentOf.get(parentId);
    if (!grandParentId) return;
    try {
      await backend.moveOutlineNode({
        vaultId: p.vaultId,
        id: node.id,
        newParentId: grandParentId,
        afterId: parentId,
        expectRev: node.head_rev,
      });
      await load();
      p.onOutlineChanged?.();
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const handleMoveVertical = async (node: OutlineNode, dir: -1 | 1) => {
    const parentId = flat.parentOf.get(node.id);
    if (!parentId) return;
    const sibs = flat.siblingsOf.get(node.id) ?? [];
    const idx = sibs.findIndex((s) => s.node.id === node.id);
    const targetIdx = idx + dir;
    if (targetIdx < 0 || targetIdx >= sibs.length) return;
    const beforeId = dir === -1 ? sibs[targetIdx].node.id : null;
    const afterId = dir === 1 ? sibs[targetIdx].node.id : null;
    try {
      await backend.moveOutlineNode({
        vaultId: p.vaultId,
        id: node.id,
        newParentId: parentId,
        beforeId,
        afterId,
        expectRev: node.head_rev,
      });
      await load();
      p.onOutlineChanged?.();
    } catch (e) {
      setErr(errorText(e));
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
      await load();
      p.onOutlineChanged?.();
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const cycleStatus = (node: OutlineNode) => {
    const idx = STATUSES.indexOf(node.status);
    const next = STATUSES[(idx + 1) % STATUSES.length];
    handleStatus(node, next);
  };

  const handleDelete = async (node: OutlineNode) => {
    setItemMenu(null);
    try {
      await backend.deleteOutlineNode(node.id, p.vaultId);
      if (zoomNodeId === node.id) setZoomNodeId(null);
      p.onToast?.("Deleted item (reversible from Timeline)");
      await load();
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
      await load();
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
      await backend.addOutlineNode({
        vaultId: p.vaultId,
        parentId: activeRoot.node.id,
        text,
      });
      await load();
      p.onOutlineChanged?.();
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

  const isSectionHeading = (tn: OutlineTreeNode): boolean =>
    flat.parentOf.get(tn.node.id) === outlineRootId &&
    tn.children.length > 0 &&
    tn.node.status === "info";

  const cancelLongPress = () => {
    const lp = longPressRef.current;
    if (lp) window.clearTimeout(lp.timer);
    longPressRef.current = null;
  };

  const openItemMenu = (id: string, x: number, y: number) => {
    setToolbarMenu(null);
    setItemMenu({ id, x, y });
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
    const visibleChildren = children.filter((c) => !isHidden(c));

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
    ]
      .filter(Boolean)
      .join(" ");

    return (
      <div key={node.id} className="outline-branch">
        <div
          className={rowClasses}
          style={{ paddingLeft: `${indentPx}px` }}
          title={section ? undefined : metaTitle}
          onContextMenu={(e) => {
            e.preventDefault();
            openItemMenu(node.id, e.clientX, e.clientY);
          }}
          onPointerDown={(e) => {
            if (e.pointerType !== "touch" && e.pointerType !== "pen") return;
            if ((e.target as HTMLElement).closest("input, .sealed-chip")) return;
            cancelLongPress();
            const x = e.clientX;
            const y = e.clientY;
            const timer = window.setTimeout(() => {
              if (longPressRef.current) longPressRef.current.fired = true;
              suppressClickRef.current = true;
              openItemMenu(node.id, x, y);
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
          onPointerUp={cancelLongPress}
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
              onClick={() => cycleStatus(node)}
              title={`Status: ${node.status}. Click to change.`}
              aria-label={`Status: ${node.status}`}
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
                  onChange={(e) => {
                    setEditText(e.target.value);
                    autosizeEdit(e.currentTarget);
                  }}
                  onBlur={() => commitEdit(node, false)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      // Items are single bullets, so Enter saves. Shift+Enter does the same.
                      e.preventDefault();
                      commitEdit(node, !e.shiftKey);
                    } else if (e.key === "Escape") {
                      e.preventDefault();
                      setEditingId(null);
                    } else if (e.key === "Tab") {
                      e.preventDefault();
                      commitEdit(node, false).then(() =>
                        e.shiftKey ? handleOutdent(node) : handleIndent(node)
                      );
                    }
                  }}
                />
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
              />
            )}
            {!section && !isEditing && node.status === "blocked" && (
              <span className="status-word status-word-blocked">Blocked</span>
            )}
            {!section && !isEditing &&
              node.links.map((lnk, i) => (
                <button
                  key={i}
                  type="button"
                  className="outline-link-mark"
                  onClick={() => backend.openUrl(lnk.url)}
                  title={lnk.label || lnk.url}
                  aria-label={`Open link ${lnk.label || lnk.url}`}
                >
                  ↗
                </button>
              ))}
          </div>

          {section && (
            <span className={`outline-section-count ${countStatus(tn, "blocked") > 0 ? "has-blocked" : ""}`}>
              {sectionCount}
            </span>
          )}

          <div className="outline-row-actions">
            {!p.phone && !section && (
              <>
                <button
                  type="button"
                  className="icon-btn tiny"
                  onClick={() => handleMoveVertical(node, -1)}
                  title="Move up"
                  tabIndex={-1}
                >
                  ↑
                </button>
                <button
                  type="button"
                  className="icon-btn tiny"
                  onClick={() => handleMoveVertical(node, 1)}
                  title="Move down"
                  tabIndex={-1}
                >
                  ↓
                </button>
                <button
                  type="button"
                  className="icon-btn tiny"
                  onClick={() => handleAddChild(node.id)}
                  title="Add child"
                  tabIndex={-1}
                >
                  ＋
                </button>
              </>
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
        { label: "Move up", onClick: () => handleMoveVertical(menuNode.node, -1) },
        { label: "Move down", onClick: () => handleMoveVertical(menuNode.node, 1) },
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
      label: findOpen ? "Close find" : "Find…",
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
    return <div className="outline-view muted">Loading outline…</div>;
  }

  return (
    <div className="outline-shell">
      <div className={`outline-main safe-area safe-area-content${p.phone && editingNode ? " editing-active" : ""}`}>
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
              </h2>
            )}
          </div>
          <div className="outline-toolbar-actions">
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
                placeholder="Find"
                aria-label="Find in this outline"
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
              {activeRoot.children.map((child) => renderBranch(child, 0))}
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
            {detailsNode.links.length > 0 && (
              <>
                <dt>Links</dt>
                <dd className="outline-details-links">
                  {detailsNode.links.map((lnk, i) => (
                    <button
                      key={i}
                      type="button"
                      className="link-btn small"
                      onClick={() => backend.openUrl(lnk.url)}
                    >
                      ↗ {lnk.label || lnk.url}
                    </button>
                  ))}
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
          <button type="button" onPointerDown={keepFocus} onMouseDown={keepFocus} onClick={() => handleMoveVertical(editingNode, -1)} aria-label="Move up">↑</button>
          <button type="button" onPointerDown={keepFocus} onMouseDown={keepFocus} onClick={() => handleMoveVertical(editingNode, 1)} aria-label="Move down">↓</button>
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
    </div>
  );
}
