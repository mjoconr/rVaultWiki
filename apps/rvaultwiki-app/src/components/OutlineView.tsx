import { useCallback, useEffect, useMemo, useRef, useState } from "react";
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
}

const STATUSES: OutlineStatus[] = ["open", "decided", "done", "blocked", "info"];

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
  const [menuNodeId, setMenuNodeId] = useState<string | null>(null);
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

  const editInputRef = useRef<HTMLInputElement | null>(null);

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
    setMenuNodeId(null);
    load();
  }, [load, p.refreshTick]);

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

  const startEdit = (node: OutlineNode) => {
    setMenuNodeId(null);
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
    setMenuNodeId(null);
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
    setMenuNodeId(null);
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

  const renderBranch = (tn: OutlineTreeNode, depth: number) => {
    const { node, children } = tn;
    const isCollapsed = !!collapsed[node.id];
    const isEditing = editingId === node.id;
    const indentPx = Math.min(depth, p.phone ? 5 : 8) * (p.phone ? 12 : 20);
    const words = isEditing ? wordCount(editText) : 0;
    const concisionWarn = isEditing && (words > 25 || hasMultiSentence(editText));
    const menuOpen = menuNodeId === node.id;

    return (
      <div key={node.id} className="outline-branch">
        <div
          className={`outline-row ${isEditing ? "editing" : ""}`}
          style={{ paddingLeft: `${indentPx}px` }}
        >
          <button
            type="button"
            className={`outline-caret ${children.length === 0 ? "leaf" : ""}`}
            onClick={() => children.length > 0 && toggleCollapse(node.id)}
            aria-label={isCollapsed ? "Expand" : "Collapse"}
          >
            {children.length > 0 ? (isCollapsed ? "▸" : "▾") : "•"}
          </button>

          <button
            type="button"
            className={`status-pill status-${node.status}`}
            onClick={() => cycleStatus(node)}
            title="Click to cycle status"
          >
            {node.status}
          </button>

          <div className="outline-row-main">
            {isEditing ? (
              <div className="outline-edit-wrap">
                <input
                  ref={editInputRef}
                  type="text"
                  className="outline-edit-input"
                  value={editText}
                  onChange={(e) => setEditText(e.target.value)}
                  onBlur={() => commitEdit(node, false)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      e.preventDefault();
                      commitEdit(node, true);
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
                <span className={`tiny ${concisionWarn ? "warn-text" : "muted"}`}>
                  {words}w{concisionWarn ? " · keep bullets concise (≤25w, 1 sentence)" : ""}
                </span>
              </div>
            ) : (
              <NodeTextDisplay
                text={node.text}
                onClickText={() => startEdit(node)}
                onClickSecret={(secretId) =>
                  setDrawer({ kind: "secrets", nodeId: node.id, secretId })
                }
              />
            )}

            <div className="outline-meta tiny muted">
              <span>{node.modified_by}</span>
              <span title={formatExactLocal(node.modified_at)}>
                · {formatRelative(node.modified_at)}
              </span>
              {node.links.map((lnk, i) => (
                <button
                  key={i}
                  type="button"
                  className="link-btn tiny"
                  onClick={() => backend.openUrl(lnk.url)}
                >
                  ↗ {lnk.label || lnk.url}
                </button>
              ))}
            </div>
          </div>

          <div className="outline-row-actions">
            {!p.phone && (
              <>
                <button
                  type="button"
                  className="icon-btn tiny"
                  onClick={() => handleMoveVertical(node, -1)}
                  title="Move up"
                >
                  ↑
                </button>
                <button
                  type="button"
                  className="icon-btn tiny"
                  onClick={() => handleMoveVertical(node, 1)}
                  title="Move down"
                >
                  ↓
                </button>
                <button
                  type="button"
                  className="icon-btn tiny"
                  onClick={() => handleAddChild(node.id)}
                  title="Add child"
                >
                  ＋
                </button>
              </>
            )}
            <button
              type="button"
              className="icon-btn tiny"
              onClick={() => setMenuNodeId(menuOpen ? null : node.id)}
              title="Item actions"
              aria-label="Item actions"
            >
              ⋯
            </button>
          </div>
        </div>

        {menuOpen && (
          <div className="outline-node-menu" style={{ marginLeft: `${indentPx + 24}px` }}>
            <button type="button" className="small" onClick={() => handleAddChild(node.id)}>
              + Child
            </button>
            <button type="button" className="small" onClick={() => handleAddSibling(node)}>
              + Sibling
            </button>
            <button type="button" className="small" onClick={() => handleIndent(node)}>
              Indent →
            </button>
            <button type="button" className="small" onClick={() => handleOutdent(node)}>
              ← Outdent
            </button>
            <button type="button" className="small" onClick={() => handleMoveVertical(node, -1)}>
              Move ↑
            </button>
            <button type="button" className="small" onClick={() => handleMoveVertical(node, 1)}>
              Move ↓
            </button>
            <button
              type="button"
              className="small"
              onClick={() => {
                setZoomNodeId(node.id);
                setMenuNodeId(null);
              }}
            >
              Zoom
            </button>
            <button
              type="button"
              className="small"
              onClick={() => {
                setDrawer({ kind: "timeline", nodeId: node.id });
                setMenuNodeId(null);
              }}
            >
              History
            </button>
            <button type="button" className="small" onClick={() => handleArchive(node)}>
              Archive
            </button>
            <button type="button" className="small danger" onClick={() => handleDelete(node)}>
              Delete
            </button>
            <select
              className="small"
              value={node.status}
              onChange={(e) => {
                handleStatus(node, e.target.value as OutlineStatus);
                setMenuNodeId(null);
              }}
              aria-label="Set status"
            >
              {STATUSES.map((s) => (
                <option key={s} value={s}>
                  Status: {s}
                </option>
              ))}
            </select>
          </div>
        )}

        {!isCollapsed && children.map((child) => renderBranch(child, depth + 1))}
      </div>
    );
  };

  if (loading && !tree) {
    return <div className="outline-view muted">Loading outline…</div>;
  }

  return (
    <div className="outline-shell">
      <div className="outline-main safe-area safe-area-content">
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
            <button type="button" className="small" onClick={expandAll}>
              Expand
            </button>
            <button type="button" className="small" onClick={collapseAll}>
              Collapse
            </button>
            <button
              type="button"
              className={`small ${drawer?.kind === "timeline" ? "primary" : ""}`}
              onClick={() =>
                setDrawer(drawer?.kind === "timeline" ? null : { kind: "timeline" })
              }
            >
              Timeline
            </button>
            <button
              type="button"
              className={`small ${drawer?.kind === "secrets" ? "primary" : ""}`}
              onClick={() =>
                setDrawer(drawer?.kind === "secrets" ? null : { kind: "secrets" })
              }
            >
              🔒 Secrets{pendingSecretsCount > 0 ? ` (${pendingSecretsCount})` : ""}
            </button>
            {activeRoot && (
              <button
                type="button"
                className="small"
                onClick={() => handleArchive(activeRoot.node)}
                title="Archive current branch to a Markdown page"
              >
                Archive
              </button>
            )}
            {p.isOwner && (
              <button
                type="button"
                className="small"
                onClick={() =>
                  setPruneModal({
                    keepPerNode: 20,
                    beforeDays: 90,
                    preview: null,
                    busy: false,
                  })
                }
              >
                Prune History
              </button>
            )}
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
