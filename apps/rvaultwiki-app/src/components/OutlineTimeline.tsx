import { useCallback, useEffect, useState } from "react";
import { backend, errorText } from "../api";
import type { TimelineEntryView } from "../types";

interface Props {
  vaultId?: string;
  outlineId: string;
  nodeId?: string | null;
  phone?: boolean;
  onClearNodeScope?: () => void;
  onRestored?: () => void;
  onOpenSecret?: (nodeId: string, secretId?: string | null) => void;
  onClose: () => void;
  onToast?: (msg: string) => void;
}

const LAST_CHECK_PREFIX = "rvw.outline.lastcheck.";

function formatRelative(ms: number): string {
  const diff = Math.max(0, Date.now() - ms);
  const s = Math.floor(diff / 1000);
  if (s < 60) return "just now";
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ago`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h ago`;
  const d = Math.floor(h / 24);
  return `${d}d ago`;
}

function formatExactLocal(ms: number): string {
  try {
    return new Intl.DateTimeFormat(undefined, {
      year: "numeric",
      month: "short",
      day: "numeric",
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
      timeZoneName: "short",
    }).format(new Date(ms));
  } catch {
    return new Date(ms).toLocaleString();
  }
}

/** Render `word_diff` output (`[-removed-]` and `{+added+}` tokens) cleanly. */
function WordDiffView({ diff }: { diff: string }) {
  const parts: { kind: "eq" | "del" | "ins"; text: string }[] = [];
  const re = /\[-([\s\S]*?)-\]|\{\+([\s\S]*?)\+\}/g;
  let last = 0;
  let m: RegExpExecArray | null;
  while ((m = re.exec(diff)) !== null) {
    if (m.index > last) {
      parts.push({ kind: "eq", text: diff.slice(last, m.index) });
    }
    if (m[1] !== undefined) {
      parts.push({ kind: "del", text: m[1] });
    } else if (m[2] !== undefined) {
      parts.push({ kind: "ins", text: m[2] });
    }
    last = m.index + m[0].length;
  }
  if (last < diff.length) {
    parts.push({ kind: "eq", text: diff.slice(last) });
  }
  return (
    <div className="outline-diff">
      {parts.map((part, i) =>
        part.kind === "del" ? (
          <del key={i} className="diff-del">
            {part.text}
          </del>
        ) : part.kind === "ins" ? (
          <ins key={i} className="diff-ins">
            {part.text}
          </ins>
        ) : (
          <span key={i}>{part.text}</span>
        )
      )}
    </div>
  );
}

export function OutlineTimeline(p: Props) {
  const checkKey = `${LAST_CHECK_PREFIX}${p.vaultId ?? "primary"}.${p.outlineId}`;
  const [lastCheckMs, setLastCheckMs] = useState<number | null>(() => {
    const raw = localStorage.getItem(checkKey);
    const n = raw ? Number(raw) : NaN;
    return Number.isFinite(n) ? n : null;
  });

  const [sinceLastCheck, setSinceLastCheck] = useState(false);
  const [author, setAuthor] = useState<string>("");
  const [conflictsOnly, setConflictsOnly] = useState(false);
  const [authors, setAuthors] = useState<string[]>([]);
  const [entries, setEntries] = useState<TimelineEntryView[]>([]);
  const [hasMore, setHasMore] = useState(false);
  const [loading, setLoading] = useState(true);
  const [err, setErr] = useState<string | null>(null);
  const [restoringId, setRestoringId] = useState<string | null>(null);

  const loadPage = useCallback(
    async (offset: number, append: boolean) => {
      setLoading(true);
      setErr(null);
      try {
        const res = await backend.getOutlineTimeline({
          vaultId: p.vaultId,
          outlineId: p.outlineId,
          nodeId: p.nodeId ?? null,
          author: author || null,
          sinceMs: sinceLastCheck && lastCheckMs ? lastCheckMs : null,
          conflictsOnly,
          limit: 50,
          offset,
        });
        setEntries((prev) => (append ? [...prev, ...res.entries] : res.entries));
        setHasMore(res.has_more);
        if (res.authors.length > 0) setAuthors(res.authors);
      } catch (e) {
        setErr(errorText(e));
      } finally {
        setLoading(false);
      }
    },
    [p.vaultId, p.outlineId, p.nodeId, author, sinceLastCheck, lastCheckMs, conflictsOnly]
  );

  useEffect(() => {
    loadPage(0, false);
  }, [loadPage]);

  const markCheckedNow = () => {
    const now = Date.now();
    localStorage.setItem(checkKey, String(now));
    setLastCheckMs(now);
    p.onToast?.("Marked timeline as checked");
  };

  const handleRestore = async (entry: TimelineEntryView) => {
    setRestoringId(entry.rev.id);
    setErr(null);
    try {
      const restoreText =
        entry.rev.op === "delete"
          ? null
          : entry.rev.prev_text ?? entry.rev.new_text ?? null;
      await backend.restoreOutlineNode({
        id: entry.rev.node_id,
        vaultId: p.vaultId,
        restoreText,
      });
      p.onToast?.("Restored node as a new revision");
      p.onRestored?.();
      await loadPage(0, false);
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setRestoringId(null);
    }
  };

  return (
    <aside className={`outline-drawer ${p.phone ? "outline-sheet safe-area" : ""}`} aria-label="Outline timeline">
      <div className="drawer-head">
        <h3>Timeline &amp; Diffs</h3>
        <button className="icon-btn" onClick={p.onClose} aria-label="Close timeline">
          {p.phone ? "Done" : "×"}
        </button>
      </div>

      <div className="timeline-filters">
        {p.nodeId && (
          <div className="timeline-scope-chip">
            <span>Scoped to node</span>
            {p.onClearNodeScope && (
              <button className="link-btn small" onClick={p.onClearNodeScope}>
                Show all
              </button>
            )}
          </div>
        )}
        <div className="row gap-sm wrap">
          <select
            value={author}
            onChange={(e) => setAuthor(e.target.value)}
            aria-label="Filter by author"
          >
            <option value="">All authors</option>
            {authors.map((a) => (
              <option key={a} value={a}>
                {a}
              </option>
            ))}
          </select>
          <label className="small check-inline">
            <input
              type="checkbox"
              checked={conflictsOnly}
              onChange={(e) => setConflictsOnly(e.target.checked)}
            />
            Conflicts only
          </label>
          <label className="small check-inline">
            <input
              type="checkbox"
              checked={sinceLastCheck}
              disabled={!lastCheckMs}
              onChange={(e) => setSinceLastCheck(e.target.checked)}
            />
            Since last check
          </label>
          <button className="small" onClick={markCheckedNow}>
            Mark checked
          </button>
        </div>
      </div>

      {err && <div className="error small">{err}</div>}
      {loading && entries.length === 0 && <div className="muted small">Loading history…</div>}
      {!loading && entries.length === 0 && (
        <div className="muted small">No revisions match these filters.</div>
      )}

      <div className="timeline-list">
        {entries.map((entry) => {
          const r = entry.rev;
          const isSecret = r.op === "secret_add" || r.op === "secret_remove";
          const canRestore =
            r.op === "edit" || r.op === "conflict" || r.op === "delete";
          return (
            <div
              key={r.id}
              className={`timeline-item ${r.op === "conflict" ? "is-conflict" : ""}`}
            >
              <div className="timeline-item-head">
                <span className={`op-badge op-${r.op}`}>{r.op.replace("_", " ")}</span>
                <strong className="small">{r.author}</strong>
                <span className="muted tiny" title={formatExactLocal(r.timestamp)}>
                  {formatRelative(r.timestamp)}
                </span>
              </div>

              {isSecret ? (
                <div className="timeline-secret-row">
                  <span className="small">
                    {r.op === "secret_add"
                      ? `Deposited sealed secret "${r.secret_label ?? "Secret"}"`
                      : `Collected/removed sealed secret "${r.secret_label ?? "Secret"}"`}
                  </span>
                  {r.op === "secret_add" && p.onOpenSecret && (
                    <button
                      className="small primary"
                      onClick={() => p.onOpenSecret?.(r.node_id, r.secret_id)}
                    >
                      Open Secret
                    </button>
                  )}
                </div>
              ) : entry.diff ? (
                <WordDiffView diff={entry.diff} />
              ) : r.op === "status" ? (
                <div className="small">
                  Status: <span className="status-pill">{r.prev_status ?? "?"}</span> →{" "}
                  <span className="status-pill">{r.new_status ?? "?"}</span>
                </div>
              ) : r.op === "move" ? (
                <div className="small muted">Moved / reordered node</div>
              ) : r.new_links ? (
                <div className="small">
                  {entry.diff && r.prev_text !== r.new_text ? <WordDiffView diff={entry.diff} /> : null}
                  <div className="timeline-links-change">
                    Links:{" "}
                    {(r.prev_links ?? []).length === 0
                      ? "none"
                      : (r.prev_links ?? []).map((l) => `${l.label}=${l.target}`).join(", ")}
                    {" → "}
                    {(r.new_links ?? []).length === 0
                      ? "none"
                      : (r.new_links ?? []).map((l) => `${l.label}=${l.target}`).join(", ")}
                  </div>
                </div>
              ) : r.new_text ? (
                <div className="small">{r.new_text}</div>
              ) : r.prev_text ? (
                <div className="small muted">
                  <del>{r.prev_text}</del>
                </div>
              ) : null}

              {canRestore && (
                <div className="timeline-item-actions">
                  <button
                    className="small"
                    disabled={restoringId === r.id}
                    onClick={() => handleRestore(entry)}
                  >
                    {restoringId === r.id ? "Restoring…" : "Restore"}
                  </button>
                </div>
              )}
            </div>
          );
        })}
      </div>

      {hasMore && (
        <button
          className="small timeline-more"
          disabled={loading}
          onClick={() => loadPage(entries.length, true)}
        >
          {loading ? "Loading…" : "Load more (50)"}
        </button>
      )}
    </aside>
  );
}
