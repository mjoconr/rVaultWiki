import type React from "react";
// Toolbar, tab bar and sidebar.
import { useCallback, useEffect, useRef, useState, type KeyboardEvent, type MouseEvent as ReactMouseEvent, type PointerEvent as ReactPointerEvent, type ReactNode, type TouchEvent as ReactTouchEvent } from "react";
import { backend } from "../api";
import type { MountedVaultView, OutlineSearchHit, OutlineSummary, PageRef, SearchHit } from "../types";
import { MagnifierIcon } from "./FindButton";
import { modKey, sidebarShortcut, useDebounced } from "../hooks";
import { ContextMenu, type MenuItem } from "./ContextMenu";
import { moveInOrder, orderIds, outlineOrderKey, readOrder, rememberOrder, tabOrderKey, writeOrder } from "../lib/navOrder";
import { useNavReorder, useOrderVersion } from "../lib/useNavReorder";
import { SIDEBAR_KEY_STEP, SIDEBAR_MAX_WIDTH, SIDEBAR_MIN_WIDTH, clampSidebarWidth, dragSidebarWidth, readSidebarWidth, writeSidebarWidth } from "../lib/sidebarWidth";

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
  outlines?: OutlineSummary[];
  onOpenOutline?: (id: string, nodeId?: string) => void;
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

export interface GlobalResult {
  kind: "page" | "outline";
  id: string;
  nodeId?: string;
  title: string;
  tag?: string;
  snippet: string;
}

export function Toolbar(p: ToolbarProps) {
  const [q, setQ] = useState("");
  const dq = useDebounced(q, 200);
  const [found, setFound] = useState<{ query: string; pages: SearchHit[]; outlines: OutlineSearchHit[]; error?: boolean }>({
    query: "",
    pages: [],
    outlines: [],
  });
  const [openResults, setOpenResults] = useState(false);
  const [selected, setSelected] = useState(0);
  const box = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!dq.trim()) {
      setFound({ query: "", pages: [], outlines: [] });
      return;
    }
    let alive = true;
    Promise.all([backend.search(dq, 30), backend.searchOutline(dq, undefined, 200)])
      .then(([pages, outlines]) => alive && setFound({ query: dq, pages, outlines }))
      .catch(() => alive && setFound({ query: dq, pages: [], outlines: [], error: true }));
    return () => {
      alive = false;
    };
  }, [dq]);

  const terms = q.trim().toLowerCase().split(/\s+/).filter(Boolean);
  const matchesAll = (text: string) => terms.length > 0 && terms.every((t) => text.toLowerCase().includes(t));
  const ready = !!q.trim() && found.query === q;
  const hits: GlobalResult[] = [];
  if (q.trim()) {
    const outlines = p.outlines ?? [];
    const titleOutlines = outlines.filter((o) => matchesAll(o.title));
    const pages = ready ? found.pages : [];
    const pageResult = (h: SearchHit): GlobalResult => ({
      kind: "page",
      id: h.id,
      title: h.display_name,
      tag: h.field === "Name" ? "Page" : "Page · " + h.field,
      snippet: h.snippet,
    });
    for (const h of pages) if (h.field === "Name") hits.push(pageResult(h));
    for (const o of titleOutlines) hits.push({ kind: "outline", id: o.id, title: o.title, tag: "Outline", snippet: "" });
    for (const h of pages) if (h.field !== "Name") hits.push(pageResult(h));
    if (ready) {
      let count = 0;
      for (const h of found.outlines) {
        if (h.node_id === h.outline_id) continue;
        const o = outlines.find((x) => x.id === h.outline_id);
        if (!o) continue;
        hits.push({ kind: "outline", id: o.id, nodeId: h.node_id, title: o.title, tag: "Outline", snippet: h.snippet });
        if (++count >= 30) break;
      }
    }
  }
  const activeHit = Math.min(selected, Math.max(0, hits.length - 1));
  const openHit = (h: GlobalResult) => {
    if (h.kind === "page") p.onOpen(h.id);
    else p.onOpenOutline?.(h.id, h.nodeId);
    setOpenResults(false);
    if (p.phone) box.current?.querySelector("input")?.blur();
  };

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
      <div className="search" ref={box} role="search" aria-label="Search all pages and outlines">
        <span className="global-search-icon"><MagnifierIcon size={16} /></span>
        <input
          type="search"
          enterKeyHint="search"
          autoCapitalize="off"
          autoCorrect="off"
          placeholder={p.phone ? "Search…" : "Search all pages and outlines"}
          aria-label="Search all pages and outlines"
          value={q}
          onChange={(e) => {
            setQ(e.target.value);
            setSelected(0);
            setOpenResults(true);
          }}
          onFocus={() => setOpenResults(true)}
          onKeyDown={(e) => {
            if (e.key === "ArrowDown" || e.key === "ArrowUp") {
              e.preventDefault();
              setOpenResults(true);
              if (hits.length) {
                const next = (activeHit + (e.key === "ArrowDown" ? 1 : -1) + hits.length) % hits.length;
                setSelected(next);
                box.current?.querySelectorAll<HTMLElement>(".results li")[next]?.scrollIntoView({ block: "nearest" });
              }
            }
            if (e.key === "Enter" && hits[activeHit]) {
              e.preventDefault();
              openHit(hits[activeHit]);
            }
            if (e.key === "Escape") {
              setOpenResults(false);
              e.currentTarget.blur();
            }
          }}
        />
        {openResults && q.trim() && (
          <ul className="results" aria-label="Search results">
            {hits.map((h, i) => (
              <li
                key={h.kind + ":" + h.id + ":" + (h.nodeId ?? "")}
                className={i === activeHit ? "selected" : undefined}
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => openHit(h)}
              >
                <b>{h.title}</b>
                <span className="tag">{h.tag}</span>
                {h.snippet && <div className="muted small">{h.snippet}</div>}
              </li>
            ))}
            {!ready && <li className="muted">Searching…</li>}
            {ready && found.error && <li className="muted">Search failed. Try again.</li>}
            {ready && !found.error && hits.length === 0 && <li className="muted">No matches</li>}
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
  tabs: { id: string; title: string; dirty: boolean; shared?: boolean; mountName?: string; kind?: "page" | "outline"; changed?: boolean }[];
  active: string | null;
  onSelect: (id: string) => void;
  onClose: (id: string) => void;
  onNew: () => void;
  /** The open vault: tab order is saved on this device for this vault. */
  vaultId?: string;
  /** Separate control for switching to the outline or back to the wiki. */
  outlineSwitch?: { label: string; title: string; active: boolean; onClick: () => void };
}) {
  useOrderVersion();
  const reorder = useNavReorder("x");
  const tabKey = tabOrderKey(p.vaultId);
  const tabById = new Map(p.tabs.map((t) => [t.id, t]));
  const orderedIds = orderIds(p.tabs.map((t) => t.id), readOrder(tabKey));
  const orderedTabs = orderedIds.map((id) => tabById.get(id)!);
  const orderedSignature = JSON.stringify(orderedIds);
  const previousTabs = useRef<{ key: string; ids: string[] } | null>(null);

  useEffect(() => {
    const ids: string[] = JSON.parse(orderedSignature);
    const prev = previousTabs.current;
    previousTabs.current = { key: tabKey, ids };
    // Closed tabs are forgotten, so opening one again puts it at the end.
    const removed = new Set(
      prev && prev.key === tabKey ? prev.ids.filter((id) => !ids.includes(id)) : [],
    );
    const stored = readOrder(tabKey);
    const saved = stored?.filter((id) => !id.startsWith("outline:")) ?? null;
    if (stored && saved && stored.length !== saved.length) writeOrder(tabKey, saved);
    if (!ids.length && !removed.size) return;
    if (!saved && !ids.length) return;
    const kept = (saved ?? []).filter((id) => !removed.has(id));
    const next = saved ? orderIds(ids, kept) : ids;
    // Preserve saved tabs that have not been restored yet during startup.
    writeOrder(tabKey, kept);
    rememberOrder(tabKey, next, true);
  }, [tabKey, orderedSignature]);

  const tabGroup = "tabs:" + tabKey;
  const moveTab = (id: string, target: string, after: boolean) => {
    rememberOrder(tabKey, moveInOrder(orderedIds, id, target, after), true);
  };

  // The strip background is painted by .tabbar-bg, which never scrolls. In macOS
  // WKWebView the scrollable .tabbar can leave its own background unpainted (black)
  // until a click repaints it, so that layer stays transparent.
  return (
    <div className={p.outlineSwitch ? "tabbar-bg with-outline-switch" : "tabbar-bg"}>
      <nav className="tabbar" role="tablist" aria-label="Wiki pages" data-reorder-container={tabGroup}>
      {orderedTabs.map((t) => (
        <div
          key={t.id}
          role="tab"
          aria-selected={t.id === p.active}
          data-reorder-group={tabGroup}
          data-reorder-id={t.id}
          onPointerDown={(e) => reorder.start(e, tabGroup, t.id, moveTab)}
          className={`tab ${t.id === p.active ? "active" : ""} ${t.shared ? "tab-shared" : ""} ${reorder.classes(tabGroup, t.id)}`}
          onClick={() => p.onSelect(t.id)}
          onAuxClick={(e) => e.button === 1 && p.onClose(t.id)}
          title={t.mountName ? `${t.title} (Shared · ${t.mountName})` : t.title}
        >
          <span className="ellipsis">
            {t.dirty ? "• " : ""}
            {t.kind === "outline" ? "≡ " : ""}
            {t.title}
            {t.changed && <span className="outline-changed-dot" title="Changed since you last looked" aria-label="Changed since you last looked" />}
          </span>
          {t.shared && <span className="tab-shared-pill">Shared</span>}
          <button
            className="tab-close"
            data-reorder-ignore="true"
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
      {p.outlineSwitch && (
        <button
          type="button"
          className={p.outlineSwitch.active ? "outline-switch active" : "outline-switch"}
          onClick={p.outlineSwitch.onClick}
          title={p.outlineSwitch.title}
        >
          <span className="ellipsis">{p.outlineSwitch.label}</span>
        </button>
      )}
    </div>
  );
}

function readCollapsedSections(vaultId: string | undefined): Record<string, boolean> {
  if (!vaultId) return {};
  try {
    const raw = localStorage.getItem(`rvw.sidebar.collapsed.${vaultId}`);
    if (!raw) return {};
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === "object" ? (parsed as Record<string, boolean>) : {};
  } catch {
    return {};
  }
}

async function copyTextToClipboard(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard && navigator.clipboard.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // Fall back to execCommand for WKWebView / non-secure contexts.
  }
  try {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.setAttribute("readonly", "");
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand("copy");
    document.body.removeChild(ta);
    return ok;
  } catch {
    return false;
  }
}

interface SidebarContextTarget {
  x: number;
  y: number;
  wikiLink: string;
  onOpenNewTab: () => void;
}

export function Sidebar(p: {
  mode: "pages" | "backlinks";
  vaultId?: string;
  pages: PageRef[];
  /** Outline keys (`outline:<vault|primary>:<id>`) changed by someone else since last opened. */
  changedOutlines?: Set<string>;
  outlines?: OutlineSummary[];
  mountedVaults?: MountedVaultView[];
  backlinks: PageRef[];
  active: string | null;
  activeOutlineKey?: string | null;
  defaultId: string | null;
  onOpen: (id: string, vaultId?: string, opts?: { newTab?: boolean }) => void;
  onOpenOutline?: (outlineId: string, vaultId?: string) => void;
  onNewOutline?: (vaultId?: string) => void;
  onNewMountedPage?: (vaultId: string) => void;
  onMode: (m: "pages" | "backlinks") => void;
  onToast?: (msg: string) => void;
  /** Phones: the sidebar is a full-screen drawer with its own Done button. */
  onClose?: () => void;
  /** Phones: the vault dropdown at the top of the Pages drawer. */
  vaultSwitcher?: ReactNode;
  /** Desktop: the right edge can be dragged to change the width. */
  resizable?: boolean;
}) {
  const [filter, setFilter] = useState("");
  const asideRef = useRef<HTMLElement | null>(null);
  const [width, setWidth] = useState<number | null>(() => (p.resizable ? readSidebarWidth() : null));
  const resizeDrag = useRef<{ pointerId: number; startX: number; startWidth: number; width: number; moved: boolean } | null>(null);

  useEffect(() => {
    setWidth(p.resizable ? readSidebarWidth() : null);
  }, [p.resizable]);
  useEffect(() => () => document.body.classList.remove("sidebar-resizing"), []);

  const shownWidth = () => asideRef.current?.getBoundingClientRect().width || width || 230;
  const onResizePointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    const startWidth = shownWidth();
    resizeDrag.current = { pointerId: e.pointerId, startX: e.clientX, startWidth, width: startWidth, moved: false };
    try {
      e.currentTarget.setPointerCapture(e.pointerId);
    } catch {
      // capture is best effort
    }
    document.body.classList.add("sidebar-resizing");
  };
  const onResizePointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = resizeDrag.current;
    if (!d || d.pointerId !== e.pointerId) return;
    d.width = dragSidebarWidth(d.startWidth, d.startX, e.clientX, window.innerWidth);
    d.moved = true;
    setWidth(d.width);
  };
  const endResize = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = resizeDrag.current;
    if (!d || d.pointerId !== e.pointerId) return;
    resizeDrag.current = null;
    document.body.classList.remove("sidebar-resizing");
    if (d.moved) writeSidebarWidth(d.width);
  };
  const onResizeKey = (e: KeyboardEvent<HTMLDivElement>) => {
    const step = e.key === "ArrowLeft" ? -SIDEBAR_KEY_STEP : e.key === "ArrowRight" ? SIDEBAR_KEY_STEP : 0;
    if (!step) return;
    e.preventDefault();
    const next = clampSidebarWidth(shownWidth() + step, window.innerWidth);
    setWidth(next);
    writeSidebarWidth(next);
  };
  const resetWidth = () => {
    setWidth(null);
    writeSidebarWidth(null);
  };
  const [collapsed, setCollapsed] = useState<Record<string, boolean>>(() =>
    readCollapsedSections(p.vaultId),
  );
  const [menu, setMenu] = useState<SidebarContextTarget | null>(null);
  useOrderVersion();
  const reorder = useNavReorder("y");

  // Long-press state for iPhone/touch context menus.
  const longPressTimer = useRef<number | null>(null);
  const longPressOrigin = useRef<{ x: number; y: number } | null>(null);
  const longPressFired = useRef(false);

  useEffect(() => {
    setCollapsed(readCollapsedSections(p.vaultId));
  }, [p.vaultId]);

  const toggleSection = useCallback(
    (key: string) => {
      setCollapsed((prev) => {
        const next = { ...prev, [key]: !prev[key] };
        if (p.vaultId) {
          try {
            localStorage.setItem(`rvw.sidebar.collapsed.${p.vaultId}`, JSON.stringify(next));
          } catch {
            // ignore quota/private-mode storage errors
          }
        }
        return next;
      });
    },
    [p.vaultId],
  );

  const clearLongPress = useCallback(() => {
    if (longPressTimer.current !== null) {
      window.clearTimeout(longPressTimer.current);
      longPressTimer.current = null;
    }
    longPressOrigin.current = null;
  }, []);

  useEffect(() => clearLongPress, [clearLongPress]);

  const sortedOutlines = (vaultId: string | undefined, outlines: OutlineSummary[]): OutlineSummary[] => {
    const byId = new Map(outlines.map((o) => [o.id, o]));
    const saved = readOrder(outlineOrderKey(vaultId));
    return orderIds(outlines.map((o) => o.id), saved, (id) => byId.get(id)?.created_at)
      .map((id) => byId.get(id)!);
  };

  const outlineReorderHandlers = (
    vaultId: string | undefined,
    outlines: OutlineSummary[],
    o: OutlineSummary,
    link: string,
    open: () => void,
  ) => {
    const key = outlineOrderKey(vaultId);
    const group = "sidebar:" + key;
    const base = itemHandlers(link, open, open);
    return {
      ...base,
      "data-reorder-group": group,
      "data-reorder-id": o.id,
      onPointerDown: (e: React.PointerEvent<HTMLLIElement>) =>
        reorder.start(
          e,
          group,
          o.id,
          (id, target, after) => {
            const ids = sortedOutlines(vaultId, outlines).map((x) => x.id);
            rememberOrder(key, moveInOrder(ids, id, target, after));
          },
          (x, y) => openMenuAt(x, y, link, open),
        ),
      onContextMenu: (e: ReactMouseEvent) => {
        e.preventDefault();
        if (reorder.isTouchContextMenu(e)) return;
        base.onContextMenu(e);
      },
      onTouchStart: undefined,
      onTouchMove: undefined,
      onTouchEnd: undefined,
      onTouchCancel: undefined,
    };
  };

  const openMenuAt = useCallback(
    (x: number, y: number, wikiLink: string, onOpenNewTab: () => void) => {
      setMenu({ x, y, wikiLink, onOpenNewTab });
    },
    [],
  );

  const itemHandlers = useCallback(
    (wikiLink: string, onOpenDefault: () => void, onOpenNewTab: () => void) => ({
      tabIndex: 0,
      onClick: () => {
        if (longPressFired.current) {
          longPressFired.current = false;
          return;
        }
        onOpenDefault();
      },
      onContextMenu: (e: ReactMouseEvent) => {
        e.preventDefault();
        openMenuAt(e.clientX, e.clientY, wikiLink, onOpenNewTab);
      },
      onTouchStart: (e: ReactTouchEvent) => {
        if (e.touches.length !== 1) return;
        const t = e.touches[0];
        longPressFired.current = false;
        longPressOrigin.current = { x: t.clientX, y: t.clientY };
        clearLongPress();
        longPressTimer.current = window.setTimeout(() => {
          longPressFired.current = true;
          openMenuAt(t.clientX, t.clientY, wikiLink, onOpenNewTab);
        }, 500);
      },
      onTouchMove: (e: ReactTouchEvent) => {
        const origin = longPressOrigin.current;
        if (!origin || e.touches.length !== 1) return;
        const t = e.touches[0];
        if (Math.hypot(t.clientX - origin.x, t.clientY - origin.y) > 10) {
          clearLongPress();
        }
      },
      onTouchEnd: () => clearLongPress(),
      onTouchCancel: () => clearLongPress(),
      onKeyDown: (e: KeyboardEvent<HTMLLIElement>) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          onOpenDefault();
        } else if (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10")) {
          e.preventDefault();
          const rect = e.currentTarget.getBoundingClientRect();
          openMenuAt(rect.left + 16, rect.bottom, wikiLink, onOpenNewTab);
        }
      },
    }),
    [clearLongPress, openMenuAt],
  );

  const q = filter.trim().toLowerCase();
  const filtering = q.length > 0;
  const list =
    p.mode === "pages" ? p.pages.filter((x) => x.display_name.toLowerCase().includes(q)) : p.backlinks;
  const primaryOutlines = sortedOutlines(p.vaultId, (p.outlines ?? [])).filter((o) => o.title.toLowerCase().includes(q));

  const isCollapsed = (key: string, hasFilteredMatches: boolean) =>
    filtering && hasFilteredMatches ? false : Boolean(collapsed[key]);

  const menuItems: MenuItem[] = menu
    ? [
        {
          label: "Copy wiki link",
          hint: menu.wikiLink,
          onClick: () => {
            const link = menu.wikiLink;
            void copyTextToClipboard(link).then((ok) => {
              p.onToast?.(ok ? `Copied ${link}` : `Could not copy ${link}`);
            });
          },
        },
        {
          label: "Open in new tab",
          onClick: () => menu.onOpenNewTab(),
        },
      ]
    : [];

  return (
    <aside
      ref={asideRef}
      className={p.resizable ? "sidebar safe-area resizable" : "sidebar safe-area"}
      style={p.resizable && width !== null ? { width } : undefined}
    >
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
      {p.mode === "pages" && (
        <input type="search" placeholder="Filter…" value={filter} onChange={(e) => setFilter(e.target.value)} />
      )}
      <div className="sidebar-scroll">
        {/* 1. Outlines (primary vault) */}
        {p.mode === "pages" && p.onNewOutline && (
          <div className="sidebar-section">
            <div className="sidebar-section-head">
              <button
                type="button"
                className="sidebar-collapse-btn"
                aria-expanded={!isCollapsed("outlines", primaryOutlines.length > 0)}
                onClick={() => toggleSection("outlines")}
              >
                <span className="sidebar-chevron" aria-hidden="true">
                  {isCollapsed("outlines", primaryOutlines.length > 0) ? "▸" : "▾"}
                </span>
                <span className="tiny muted">
                  Outlines ({filtering ? primaryOutlines.length : (p.outlines ?? []).length})
                </span>
              </button>
              <button
                type="button"
                className="link-btn tiny"
                onClick={() => p.onNewOutline?.(undefined)}
              >
                + Outline
              </button>
            </div>
            {!isCollapsed("outlines", primaryOutlines.length > 0) && (
              <>
                {primaryOutlines.length === 0 && (
                  <div className="sidebar-section-empty tiny muted">
                    {filtering ? "No matching outlines" : "No outlines yet"}
                  </div>
                )}
                {primaryOutlines.length > 0 && (
                  <ul className="page-list" data-reorder-container={"sidebar:" + outlineOrderKey(p.vaultId)}>
                    {primaryOutlines.map((o) => {
                      const key = `outline:primary:${o.id}`;
                      const link = `[[${o.title}]]`;
                      return (
                        <li
                          key={o.id}
                          aria-current={key === p.activeOutlineKey ? "page" : undefined}
                          className={(key === p.activeOutlineKey ? "active active-outline " : "") + reorder.classes("sidebar:" + outlineOrderKey(p.vaultId), o.id)}
                          {...outlineReorderHandlers(
                            p.vaultId,
                            (p.outlines ?? []),
                            o,
                            link,
                            () => p.onOpenOutline?.(o.id, undefined),
                          )}
                        >
                          <span>≡ {o.title}{p.changedOutlines?.has(key) && <span className="outline-changed-dot" title="Changed since you last looked" aria-label="Changed since you last looked" />}</span>
                          {o.pending_sealed_secrets > 0 && (
                            <span className="sidebar-secret-count">🔒 {o.pending_sealed_secrets}</span>
                          )}
                        </li>
                      );
                    })}
                  </ul>
                )}
              </>
            )}
          </div>
        )}

        {/* 2. Shared mounts (above Pages so they aren't buried under hundreds of pages) */}
        {p.mode === "pages" &&
          (p.mountedVaults ?? []).map((mv) => {
            const mvOutlines = sortedOutlines(mv.shared_vault_id, mv.outlines).filter((o) => o.title.toLowerCase().includes(q));
            const mvPages = mv.pages.filter((pg) => pg.display_name.toLowerCase().includes(q));
            const totalCount = mv.outlines.length + mv.pages.length;
            const filteredCount = mvOutlines.length + mvPages.length;
            const secKey = `mount:${mv.shared_vault_id}`;
            const secCollapsed = isCollapsed(secKey, filteredCount > 0);
            return (
              <div key={mv.id} className="sidebar-mount">
                <div className="sidebar-section-head">
                  <button
                    type="button"
                    className="sidebar-collapse-btn sidebar-mount-title"
                    aria-expanded={!secCollapsed}
                    title={mv.error ?? mv.display_name}
                    onClick={() => toggleSection(secKey)}
                  >
                    <span className="sidebar-chevron" aria-hidden="true">
                      {secCollapsed ? "▸" : "▾"}
                    </span>
                    <span className={mv.open ? "ok-dot" : "warn-dot"}>●</span>
                    <span className="ellipsis">
                      Shared · {mv.display_name} ({filtering ? filteredCount : totalCount})
                    </span>
                  </button>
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
                {mv.open && !secCollapsed && (
                  <ul className="page-list" data-reorder-container={"sidebar:" + outlineOrderKey(mv.shared_vault_id)}>
                    {mvOutlines.map((o) => {
                      const key = `outline:${mv.shared_vault_id}:${o.id}`;
                      const link = `[[${mv.link_prefix}:${o.title}]]`;
                      return (
                        <li
                          key={o.id}
                          aria-current={key === p.activeOutlineKey ? "page" : undefined}
                          className={(key === p.activeOutlineKey ? "active active-outline " : "") + reorder.classes("sidebar:" + outlineOrderKey(mv.shared_vault_id), o.id)}
                          {...outlineReorderHandlers(
                            mv.shared_vault_id,
                            mv.outlines,
                            o,
                            link,
                            () => p.onOpenOutline?.(o.id, mv.shared_vault_id),
                          )}
                        >
                          <span>≡ {o.title}{p.changedOutlines?.has(key) && <span className="outline-changed-dot" title="Changed since you last looked" aria-label="Changed since you last looked" />}</span>
                          {o.pending_sealed_secrets > 0 && (
                            <span className="sidebar-secret-count">🔒 {o.pending_sealed_secrets}</span>
                          )}
                        </li>
                      );
                    })}
                    {mvPages.map((pg) => {
                      const link = `[[${mv.link_prefix}:${pg.display_name}]]`;
                      return (
                        <li
                          key={pg.id}
                          className={pg.id === p.active ? "active" : ""}
                          {...itemHandlers(
                            link,
                            () => p.onOpen(pg.id, mv.shared_vault_id),
                            () => p.onOpen(pg.id, mv.shared_vault_id, { newTab: true }),
                          )}
                        >
                          {pg.display_name}
                        </li>
                      );
                    })}
                    {mvOutlines.length === 0 && mvPages.length === 0 && (
                      <li className="muted tiny">
                        {filtering ? "No matching items" : "Empty shared vault"}
                      </li>
                    )}
                  </ul>
                )}
              </div>
            );
          })}

        {/* 3. Pages (or Backlinks) */}
        {p.mode === "pages" ? (
          <div className="sidebar-section">
            <div className="sidebar-section-head sidebar-pages-head">
              <button
                type="button"
                className="sidebar-collapse-btn"
                aria-expanded={!isCollapsed("pages", list.length > 0)}
                onClick={() => toggleSection("pages")}
              >
                <span className="sidebar-chevron" aria-hidden="true">
                  {isCollapsed("pages", list.length > 0) ? "▸" : "▾"}
                </span>
                <span className="tiny muted">
                  Pages ({filtering ? list.length : p.pages.length})
                </span>
              </button>
            </div>
            {!isCollapsed("pages", list.length > 0) && (
              <ul className="page-list">
                {list.length === 0 && <li className="muted">No pages</li>}
                {list.map((x) => {
                  const link = `[[${x.display_name}]]`;
                  return (
                    <li
                      key={x.id}
                      className={x.id === p.active ? "active" : ""}
                      {...itemHandlers(
                        link,
                        () => p.onOpen(x.id),
                        () => p.onOpen(x.id, undefined, { newTab: true }),
                      )}
                    >
                      {x.id === p.defaultId ? "⌂ " : ""}
                      {x.display_name}
                    </li>
                  );
                })}
              </ul>
            )}
          </div>
        ) : (
          <ul className="page-list">
            {list.length === 0 && <li className="muted">No pages link here yet</li>}
            {list.map((x) => {
              const link = `[[${x.display_name}]]`;
              return (
                <li
                  key={x.id}
                  className={x.id === p.active ? "active" : ""}
                  {...itemHandlers(
                    link,
                    () => p.onOpen(x.id),
                    () => p.onOpen(x.id, undefined, { newTab: true }),
                  )}
                >
                  {x.id === p.defaultId ? "⌂ " : ""}
                  {x.display_name}
                </li>
              );
            })}
          </ul>
        )}
      </div>
      {menu && <ContextMenu x={menu.x} y={menu.y} items={menuItems} onClose={() => setMenu(null)} />}
      {p.resizable && (
        <div
          className="sidebar-resize"
          role="separator"
          aria-orientation="vertical"
          aria-label="Resize sidebar"
          aria-valuemin={SIDEBAR_MIN_WIDTH}
          aria-valuemax={SIDEBAR_MAX_WIDTH}
          aria-valuenow={width ?? undefined}
          tabIndex={0}
          title="Drag to change the sidebar width. Double-click for the default width."
          onPointerDown={onResizePointerDown}
          onPointerMove={onResizePointerMove}
          onPointerUp={endResize}
          onPointerCancel={endResize}
          onLostPointerCapture={endResize}
          onDoubleClick={resetWidth}
          onKeyDown={onResizeKey}
        />
      )}
    </aside>
  );
}
