import { useEffect, useMemo, useState } from "react";
import { backend } from "../api";
import type { PageRef, SearchHit } from "../types";
import { useDebounced } from "../hooks";

interface Item {
  id: string | null;
  title: string;
  hint?: string;
}

/** Cmd/Ctrl+K: jump to a page by name (or full text), or create it. */
export function QuickSwitcher(p: { pages: PageRef[]; recent: PageRef[]; onOpen: (id: string) => void; onCreate: (name: string) => void; onClose: () => void }) {
  const [q, setQ] = useState("");
  const dq = useDebounced(q, 120);
  const [hits, setHits] = useState<SearchHit[]>([]);
  const [sel, setSel] = useState(0);

  useEffect(() => {
    if (!dq.trim()) return setHits([]);
    let alive = true;
    backend
      .search(dq, 20)
      .then((h) => alive && setHits(h))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [dq]);

  const items: Item[] = useMemo(() => {
    const needle = q.trim().toLowerCase();
    if (!needle) return p.recent.slice(0, 15).map((r) => ({ id: r.id, title: r.display_name, hint: "recent" }));
    const byName = p.pages
      .filter((x) => x.display_name.toLowerCase().includes(needle))
      .sort((a, b) => Number(!a.display_name.toLowerCase().startsWith(needle)) - Number(!b.display_name.toLowerCase().startsWith(needle)))
      .slice(0, 15)
      .map((x) => ({ id: x.id, title: x.display_name }));
    const seen = new Set(byName.map((x) => x.id));
    const text = hits.filter((h) => !seen.has(h.id)).map((h) => ({ id: h.id, title: h.display_name, hint: h.snippet || h.field }));
    const exact = p.pages.some((x) => x.display_name.toLowerCase() === needle);
    return [...byName, ...text, ...(exact ? [] : [{ id: null, title: q.trim(), hint: "create new page" }])];
  }, [q, hits, p.pages, p.recent]);

  useEffect(() => setSel(0), [q]);

  const choose = (it: Item | undefined) => {
    if (!it) return;
    if (it.id) p.onOpen(it.id);
    else p.onCreate(it.title);
    p.onClose();
  };

  return (
    <div className="modal-backdrop safe-area safe-area-dialog safe-area-switcher" onMouseDown={(e) => e.target === e.currentTarget && p.onClose()}>
      <div className="switcher" role="dialog" aria-label="Quick switcher">
        <input
          autoFocus
          placeholder="Go to page…"
          value={q}
          onChange={(e) => setQ(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "ArrowDown") {
              e.preventDefault();
              setSel((s) => Math.min(s + 1, items.length - 1));
            } else if (e.key === "ArrowUp") {
              e.preventDefault();
              setSel((s) => Math.max(s - 1, 0));
            } else if (e.key === "Enter") {
              e.preventDefault();
              choose(items[sel]);
            } else if (e.key === "Escape") {
              p.onClose();
            }
          }}
        />
        <ul>
          {items.map((it, i) => (
            <li key={`${it.id ?? "new"}-${i}`} className={i === sel ? "sel" : ""} onMouseEnter={() => setSel(i)} onMouseDown={() => choose(it)}>
              {it.id ? "" : "＋ "}
              <b>{it.title}</b>
              {it.hint && <span className="muted small"> — {it.hint}</span>}
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}
