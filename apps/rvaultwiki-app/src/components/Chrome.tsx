// Toolbar, tab bar and sidebar.
import { useEffect, useRef, useState, type ReactNode } from "react";
import { backend } from "../api";
import type { MountedVaultView, OutlineSummary, PageRef, SearchHit } from "../types";
import { modKey, sidebarShortcut, useDebounced } from "../hooks";

export type SyncState = "off" | "idle" | "syncing" | "error";

interface ToolbarProps {
  /** Phone layout: one compact row (sidebar, search, home, new page, secrets, settings, lock). */
  phone?: boolean;
  canBack: boolean;
  canForward: boolean;
  onBack: () => void;
  onForward: () => void;
  onHome: () => void;
  onNewPage: () => void;
  onOpen: (id: string) => void;
  onSwitcher: () => void;
  sidebar: "pages" | "backlinks" | null;
  onSidebar: (s: "pages" | "backlinks" | null) => void;
  drawerOpen: boolean;
  onDrawer: () => void;
  /** Pointer pressed on the 🔑 button, before focus moves: lets the app capture the editor selection. */
  onDrawerPress?: () => void;
  secretBadge: number;
  warnBadge: boolean;
  sync: SyncState;
  syncTitle: string;
  onSync: () => void;
  onSettings: () => void;
  onLock: () => void;
  /** Desktop: the vault dropdown shown at the left of the toolbar (phones show it in the Pages drawer). */
  vaultSwitcher?: ReactNode;
  /** Desktop: the "+ New Vault" button next to the vault dropdown. */
  onNewVault?: () => void;
}

// Settings gear in the toolbar. Drawn as an inline SVG (same as rContact) because the
// Unicode ⚙ glyph renders tiny on macOS and iOS next to the 🔑 ⇅ 🔒 emoji.
function GearIcon() {
  return (
    <svg
      className="gear-icon"
      width="20"
      height="20"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z" />
      <circle cx="12" cy="12" r="3" />
    </svg>
  );
}

function SidebarIcon() {
  return (
    <svg
      width="18"
      height="18"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <path d="M9 4H5.5C4.12 4 3 5.12 3 6.5v11C3 18.88 4.12 20 5.5 20H9Z" fill="currentColor" fillOpacity="0.2" stroke="none" />
      <rect x="3" y="4" width="18" height="16" rx="2.5" />
      <path d="M9 4v16" />
    </svg>
  );
}

export function Toolbar(p: ToolbarProps) {
  const [q, setQ] = useState("");
  const dq = useDebounced(q, 200);
  const [hits, setHits] = useState<SearchHit[]>([]);
  const [openResults, setOpenResults] = useState(false);
  const box = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!dq.trim()) return setHits([]);
    let alive = true;
    backend
      .search(dq, 30)
      .then((h) => alive && setHits(h))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [dq]);

  useEffect(() => {
    const close = (e: MouseEvent) => {
      if (box.current && !box.current.contains(e.target as Node)) setOpenResults(false);
    };
    window.addEventListener("mousedown", close);
    return () => window.removeEventListener("mousedown", close);
  }, []);

  // Opens / closes the sidebar; on phones it is a full-screen Pages drawer (Backlinks is a tab inside it).
  const toggleSidebar = () => p.onSidebar(p.sidebar ? null : "pages");
  const sidebarAction = p.sidebar ? "Hide Sidebar" : "Show Sidebar";
  const sidebarLabel = p.phone ? sidebarAction : `${sidebarAction} (${sidebarShortcut})`;

  return (
    <header className={`toolbar${p.phone ? " toolbar-phone" : ""}`}>
      {p.phone ? (
        <button className={`icon-btn sidebar-toggle ${p.sidebar ? "active" : ""}`} onClick={toggleSidebar} aria-label={sidebarLabel} title="Pages & backlinks">
          <SidebarIcon />
        </button>
      ) : (
        <button
          className={`icon-btn sidebar-toggle ${p.sidebar ? "active" : ""}`}
          onClick={toggleSidebar}
          aria-label={sidebarLabel}
          aria-expanded={!!p.sidebar}
          title={sidebarLabel}
        >
          <SidebarIcon />
        </button>
      )}
      {!p.phone && p.vaultSwitcher && (
        <div className="vault-group">
          {p.vaultSwitcher}
          {p.onNewVault && (
            <button className="new-vault-btn" onClick={p.onNewVault} title="Create another vault">
              ＋ New Vault
            </button>
          )}
        </div>
      )}
      {!p.phone && (
        <>
          <button className="icon-btn" onClick={p.onBack} disabled={!p.canBack} title={`Back (${modKey}[)`}>
            ◀
          </button>
          <button className="icon-btn" onClick={p.onForward} disabled={!p.canForward} title={`Forward (${modKey}])`}>
            ▶
          </button>
          <button className="icon-btn" onClick={p.onHome} title="Home (default page)">
            ⌂
          </button>
          <button className="icon-btn" onClick={p.onNewPage} title={`New page (${modKey}N)`}>
            ＋
          </button>
        </>
      )}
      <div className="search" ref={box}>
        <input
          type="search"
          enterKeyHint="search"
          autoCapitalize="off"
          autoCorrect="off"
          placeholder={p.phone ? "Search…" : "Search pages…"}
          value={q}
          onChange={(e) => {
            setQ(e.target.value);
            setOpenResults(true);
          }}
          onFocus={() => setOpenResults(true)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && hits[0]) {
              p.onOpen(hits[0].id);
              setOpenResults(false);
            }
            if (e.key === "Escape") setOpenResults(false);
          }}
        />
        {openResults && q.trim() && (
          <ul className="results">
            {hits.length === 0 && <li className="muted">No matches</li>}
            {hits.map((h) => (
              <li
                key={h.id}
                onMouseDown={(e) => {
                  e.preventDefault();
                  p.onOpen(h.id);
                  setOpenResults(false);
                }}
              >
                <b>{h.display_name}</b>
                {h.field !== "Name" && <span className="tag">{h.field}</span>}
                {h.snippet && <div className="muted small">{h.snippet}</div>}
              </li>
            ))}
          </ul>
        )}
      </div>
      {p.phone ? (
        <>
          <button className="icon-btn" onClick={p.onHome} aria-label="Home" title="Home (default page)">
            ⌂
          </button>
          <button className="icon-btn" onClick={p.onNewPage} aria-label="New page" title="New page">
            ＋
          </button>
        </>
      ) : (
        <>
          <button className="icon-btn" onClick={p.onSwitcher} title={`Quick switcher (${modKey}K)`}>
            ⌘K
          </button>
          <span className="spacer" />
        </>
      )}
      <button
        className={`icon-btn badge-host ${p.drawerOpen ? "active" : ""}`}
        onMouseDown={(e) => {
          // Keep focus (and the highlighted text) in the editor; capture it first.
          p.onDrawerPress?.();
          e.preventDefault();
        }}
        onClick={p.onDrawer}
        aria-label="Secrets & attachments"
        title="Secrets & attachments"
      >
        🔑
        {p.secretBadge > 0 && <span className={`badge ${p.warnBadge ? "warn" : ""}`}>{p.secretBadge}</span>}
      </button>
      {!p.phone && (
        <button className={`icon-btn sync-${p.sync}`} onClick={p.onSync} title={p.syncTitle}>
          {p.sync === "syncing" ? "⟳" : p.sync === "error" ? "⚠" : "⇅"}
        </button>
      )}
      <button className="icon-btn settings-btn" onClick={p.onSettings} aria-label="Settings & Sync" title="Settings & Sync">
        <GearIcon />
      </button>
      <button className="icon-btn" onClick={p.onLock} aria-label="Lock" title={`Lock (${modKey}⇧L)`}>
        🔒
      </button>
    </header>
  );
}

export function TabBar(p: {
  tabs: { id: string; title: string; dirty: boolean; shared?: boolean; mountName?: string; kind?: "page" | "outline" }[];
  active: string | null;
  onSelect: (id: string) => void;
  onClose: (id: string) => void;
  onNew: () => void;
}) {
  // The strip background is painted by .tabbar-bg, which never scrolls. In macOS
  // WKWebView the scrollable .tabbar can leave its own background unpainted (black)
  // until a click repaints it, so that layer stays transparent.
  return (
    <div className="tabbar-bg">
      <nav className="tabbar" role="tablist">
      {p.tabs.map((t) => (
        <div
          key={t.id}
          role="tab"
          aria-selected={t.id === p.active}
          className={`tab ${t.id === p.active ? "active" : ""} ${t.shared ? "tab-shared" : ""}`}
          onClick={() => p.onSelect(t.id)}
          onAuxClick={(e) => e.button === 1 && p.onClose(t.id)}
          title={t.mountName ? `${t.title} (Shared · ${t.mountName})` : t.title}
        >
          <span className="ellipsis">
            {t.dirty ? "• " : ""}
            {t.kind === "outline" ? "≡ " : ""}
            {t.title}
          </span>
          {t.shared && <span className="tab-shared-pill">Shared</span>}
          <button
            className="tab-close"
            aria-label={`Close ${t.title}`}
            onClick={(e) => {
              e.stopPropagation();
              p.onClose(t.id);
            }}
          >
            ×
          </button>
        </div>
      ))}
      <button className="tab-new" onClick={p.onNew} title="New page">
        ＋
      </button>
      <span className="tabbar-fill" aria-hidden="true" />
      </nav>
    </div>
  );
}

export function Sidebar(p: {
  mode: "pages" | "backlinks";
  pages: PageRef[];
  outlines?: OutlineSummary[];
  mountedVaults?: MountedVaultView[];
  backlinks: PageRef[];
  active: string | null;
  activeOutlineKey?: string | null;
  defaultId: string | null;
  onOpen: (id: string, vaultId?: string) => void;
  onOpenOutline?: (outlineId: string, vaultId?: string) => void;
  onNewOutline?: (vaultId?: string) => void;
  onNewMountedPage?: (vaultId: string) => void;
  onMode: (m: "pages" | "backlinks") => void;
  /** Phones: the sidebar is a full-screen drawer with its own Done button. */
  onClose?: () => void;
  /** Phones: the vault dropdown at the top of the Pages drawer. */
  vaultSwitcher?: ReactNode;
}) {
  const [filter, setFilter] = useState("");
  const q = filter.toLowerCase();
  const list =
    p.mode === "pages" ? p.pages.filter((x) => x.display_name.toLowerCase().includes(q)) : p.backlinks;
  const primaryOutlines = (p.outlines ?? []).filter((o) => o.title.toLowerCase().includes(q));
  return (
    <aside className="sidebar safe-area">
      {p.onClose && (
        <div className="drawer-head sidebar-head">
          <h3>Pages</h3>
          <button className="icon-btn" onClick={p.onClose} aria-label="Close pages">
            Done
          </button>
        </div>
      )}
      {p.vaultSwitcher && (
        <label className="sidebar-vault">
          Vault
          {p.vaultSwitcher}
        </label>
      )}
      <div className="seg">
        <button className={p.mode === "pages" ? "active" : ""} onClick={() => p.onMode("pages")}>
          Pages ({p.pages.length})
        </button>
        <button className={p.mode === "backlinks" ? "active" : ""} onClick={() => p.onMode("backlinks")}>
          Backlinks ({p.backlinks.length})
        </button>
      </div>
      {p.mode === "pages" && <input type="search" placeholder="Filter…" value={filter} onChange={(e) => setFilter(e.target.value)} />}
      <div className="sidebar-scroll">
        {p.mode === "pages" && p.onNewOutline && (
          <div className="sidebar-section">
            <div className="sidebar-section-head">
              <span className="tiny muted">Outlines</span>
              <button
                type="button"
                className="link-btn tiny"
                onClick={() => p.onNewOutline?.(undefined)}
              >
                + Outline
              </button>
            </div>
            {primaryOutlines.length === 0 && (
              <div className="sidebar-section-empty tiny muted">No outlines yet</div>
            )}
            {primaryOutlines.length > 0 && (
              <ul className="page-list">
                {primaryOutlines.map((o) => {
                  const key = `outline:primary:${o.id}`;
                  return (
                    <li
                      key={o.id}
                      className={key === p.activeOutlineKey ? "active" : ""}
                      onClick={() => p.onOpenOutline?.(o.id, undefined)}
                    >
                      <span>≡ {o.title}</span>
                      {o.pending_sealed_secrets > 0 && (
                        <span className="sidebar-secret-count">🔒 {o.pending_sealed_secrets}</span>
                      )}
                    </li>
                  );
                })}
              </ul>
            )}
          </div>
        )}

        {p.mode === "pages" && (
          <div className="sidebar-section-head sidebar-pages-head">
            <span className="tiny muted">Pages</span>
          </div>
        )}
        <ul className="page-list">
          {list.length === 0 && <li className="muted">{p.mode === "pages" ? "No pages" : "No pages link here yet"}</li>}
          {list.map((x) => (
            <li key={x.id} className={x.id === p.active ? "active" : ""} onClick={() => p.onOpen(x.id)}>
              {x.id === p.defaultId ? "⌂ " : ""}
              {x.display_name}
            </li>
          ))}
        </ul>

        {p.mode === "pages" &&
          (p.mountedVaults ?? []).map((mv) => {
            const mvOutlines = mv.outlines.filter((o) => o.title.toLowerCase().includes(q));
            const mvPages = mv.pages.filter((pg) => pg.display_name.toLowerCase().includes(q));
            return (
              <div key={mv.id} className="sidebar-mount">
                <div className="sidebar-section-head">
                  <span className="sidebar-mount-title" title={mv.error ?? mv.display_name}>
                    <span className={mv.open ? "ok-dot" : "warn-dot"}>●</span> Shared · {mv.display_name}
                  </span>
                  {mv.open && (
                    <span className="sidebar-mount-actions">
                      <button
                        type="button"
                        className="link-btn tiny"
                        onClick={() => p.onNewOutline?.(mv.shared_vault_id)}
                        title="New outline in this shared vault"
                      >
                        + Outline
                      </button>
                      <button
                        type="button"
                        className="link-btn tiny"
                        onClick={() => p.onNewMountedPage?.(mv.shared_vault_id)}
                        title="New page in this shared vault"
                      >
                        + Page
                      </button>
                    </span>
                  )}
                </div>
                {mv.error && <div className="error tiny">{mv.error}</div>}
                {mv.open && (
                  <ul className="page-list">
                    {mvOutlines.map((o) => {
                      const key = `outline:${mv.shared_vault_id}:${o.id}`;
                      return (
                        <li
                          key={o.id}
                          className={key === p.activeOutlineKey ? "active" : ""}
                          onClick={() => p.onOpenOutline?.(o.id, mv.shared_vault_id)}
                        >
                          <span>≡ {o.title}</span>
                          {o.pending_sealed_secrets > 0 && (
                            <span className="sidebar-secret-count">🔒 {o.pending_sealed_secrets}</span>
                          )}
                        </li>
                      );
                    })}
                    {mvPages.map((pg) => (
                      <li
                        key={pg.id}
                        className={pg.id === p.active ? "active" : ""}
                        onClick={() => p.onOpen(pg.id, mv.shared_vault_id)}
                      >
                        {pg.display_name}
                      </li>
                    ))}
                    {mvOutlines.length === 0 && mvPages.length === 0 && (
                      <li className="muted tiny">Empty shared vault</li>
                    )}
                  </ul>
                )}
              </div>
            );
          })}
      </div>
    </aside>
  );
}
