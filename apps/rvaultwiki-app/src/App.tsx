import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open, save } from "@tauri-apps/plugin-dialog";
import { backend, errorText, onVaultMutated } from "./api";
import { orderIds, outlineOrderKey, readOrder, rememberOrder, tabOrderKey, writeOrder } from "./lib/navOrder";
import { isOutlineTabId, readLastOutline, restoreWikiNavigation, withSingleOutline, writeLastOutline } from "./lib/wikiTabs";
import type {
  ImportSummary,
  LinkSettings,
  LinkSpan,
  MemberVaultWiped,
  MountedVaultUpdateEvent,
  MountedVaultView,
  MountedVaultWipedEvent,
  MountsReconciledEvent,
  OpenTab,
  OutlineSummary,
  Page,
  PageBundle,
  PageRef,
  RemoteUpdate,
  SecretCandidate,
  SecretMeta,
  SecretView,
  SyncReport,
  UiState,
  VaultInfo,
} from "./types";
import { allowAutoPrompt, LockScreen, NewVaultDialog, type LockScreenUpdate } from "./components/LockScreen";
import { openExistingVault, useKnownVaults, VaultManager, VaultSwitcher } from "./components/Vaults";
import { Modal } from "./components/Modal";
import { VideoLinkDialog } from "./components/VideoLinkDialog";
import { fileKind, formatSize, videoLinkMarkdown, videoTooLarge } from "./lib/attachmentLimits";
import { preparePicture } from "./lib/shrinkImage";
import {
  appendAttachmentLink,
  AttachmentKeptElsewhere,
  createDropQueue,
  dropFilesOnOutline,
  fileDropTarget,
  resolveOutlinePage,
  type OutlineDropBackend,
  type OutlineDropPage,
  type OutlineDropTarget,
} from "./lib/outlineFileDrop";
import { beginOutlineItemDrop, linkOutlineItemAttachment } from "./lib/outlineAttachmentLinks";
import { pickImageForOutline } from "./lib/outlineImagePicker";
import { Editor, type EditorHandle, type EditorJump, type EditorSelection, type WikiLinkSuggestion } from "./components/Editor";
import { OutlineView, showOutlineItem } from "./components/OutlineView";
import { FindBar } from "./components/FindBar";
import { FindButton } from "./components/FindButton";
import { PageView } from "./components/PageView";
import { SecretsDrawer, type CandidateReview, type NewSecretDraft } from "./components/SecretsDrawer";
import { QuickSecretDialog, headingAbove, userBefore, type QuickSecretRequest } from "./components/QuickSecret";
import { Sidebar, TabBar, Toolbar, type SyncState } from "./components/Chrome";
import { QuickSwitcher } from "./components/QuickSwitcher";
import { SettingsModal } from "./components/Settings";
import { UpdateDialog, useUpdater } from "./components/UpdateDialog";
import { InsertTableDialog } from "./components/InsertTable";
import { ImportSummaryText } from "./components/InspectTable";
import { altKey, hasMod, isMac, modKey, useDailyLock, useDebounced, useIdleTimer, useIsCompactHead, useIsMobileApp, useIsNarrow, isSidebarShortcut } from "./hooks";
import { SecretAuthPrompt } from "./secretAuth";
import { confirmDialog, isPromptDialogOpen, PromptDialogHost, promptText } from "./components/PromptDialog";
import { logDumpSnippet, relabelSecretRefs, tableSnippet } from "./lib/markdown";
import { resolveOutlineLinks, resolveSharedLink } from "./lib/outlineLinks";
import { markOutlineSeen, outlineChangedSinceSeen, readOutlineSeen, seenPointFor } from "./lib/outlineSeen";
import { syncIncompleteText, unreadableText } from "./lib/syncText";
import { mountsWithoutPage, performDeletePage, withoutDeletedPageTab, type DeleteTarget } from "./lib/deletePage";

interface Draft {
  id: string;
  /** Undefined when the page belongs to the primary vault. */
  vaultId?: string;
  title: string;
  body: string;
  aliases: string;
  categories: string;
  /** Version last written to / read from the vault. */
  saved: { title: string; body: string; aliases: string; categories: string };
  /** Content revision of `saved` in the vault (`PageBundle.rev`): sent as
   *  `expected_rev` so a save never overwrites an edit made elsewhere. */
  rev: string;
}

const DEFAULT_UI: UiState = {
  open_tab_page_ids: [],
  active_tab_page_id: null,
  open_extra_tabs: [],
  active_extra_tab_key: null,
  lock_mode: "daily",
  auto_lock_minutes: 10,
  secret_unlock_minutes: 30,
  auto_sync: true,
};
// Phones keep their original sidebar preference.
const SIDEBAR_KEY = "rvw.sidebar.v2";
// Separate desktop key: the old key was saved on every start, so its hidden
// value cannot distinguish a user's choice from the previous hidden default.
const DESKTOP_SIDEBAR_KEY = "rvw.sidebar.desktop";
type SidebarState = "pages" | "backlinks" | null;

/** The backend reports mobile builds asynchronously; recognise them before the first render. */
const mobileUserAgent =
  typeof navigator !== "undefined" &&
  /iPhone|iPad|iPod|Android/i.test(`${navigator.platform} ${navigator.userAgent}`);

function initialPhoneSidebar(): boolean {
  if (typeof window === "undefined") return false;
  return mobileUserAgent || window.matchMedia("(max-width: 720px)").matches;
}

function readSidebar(phone: boolean): SidebarState {
  const v = localStorage.getItem(phone ? SIDEBAR_KEY : DESKTOP_SIDEBAR_KEY);
  if (v === "pages" || v === "backlinks") return v;
  if (!phone && v !== "") return "pages";
  return null;
}
const AUTOSAVE_MS = 700;
const AUTO_SYNC_MS = 120_000;
const FIRST_SYNC_MS = 1_500;
const EDIT_SYNC_MS = 3_000;
const FOREGROUND_SYNC_MIN_MS = 5_000;

const splitList = (s: string) =>
  s
    .split(",")
    .map((x) => x.trim())
    .filter(Boolean);

function isDirty(d: Draft | null): boolean {
  return !!d && (d.title !== d.saved.title || d.body !== d.saved.body || d.aliases !== d.saved.aliases || d.categories !== d.saved.categories);
}

function draftFrom(b: PageBundle, vaultId?: string): Draft {
  const saved = {
    title: b.page.display_name,
    body: b.page.body_md,
    aliases: b.page.aliases.join(", "),
    categories: b.page.categories.join(", "),
  };
  return { id: b.page.id, vaultId, ...saved, saved, rev: b.rev };
}

/**
 * Carry spans computed on `from` over to the edited text `to` while a fresh
 * scan is pending, so highlights and the "Detected N secrets" banner stay put
 * instead of vanishing on every keystroke. The edit is taken as the single
 * region between the common prefix and the common suffix:
 * - a span wholly before it is unchanged, one wholly after it shifts by the
 *   length difference;
 * - a span the edit touches is re-found by its own text, but only when that
 *   text occurs exactly once in `to` (otherwise the span is dropped until the
 *   fresh scan returns).
 */
function carrySpans<T>(from: string, to: string, items: T[], range: (t: T) => [number, number], move: (t: T, s: number, e: number) => T): T[] {
  if (from === to) return items;
  if (items.length === 0) return items;
  const min = Math.min(from.length, to.length);
  let p = 0;
  while (p < min && from.charCodeAt(p) === to.charCodeAt(p)) p++;
  let q = 0;
  while (q < min - p && from.charCodeAt(from.length - 1 - q) === to.charCodeAt(to.length - 1 - q)) q++;
  const oldEnd = from.length - q; // end of the edited region in `from`
  const delta = to.length - from.length;
  const out: T[] = [];
  for (const it of items) {
    const [s, e] = range(it);
    if (!(e > s) || e > from.length) continue;
    if (e <= p) {
      out.push(it);
    } else if (s >= oldEnd) {
      out.push(move(it, s + delta, e + delta));
    } else {
      const text = from.slice(s, e);
      const at = to.indexOf(text);
      if (at >= 0 && to.indexOf(text, at + 1) < 0) out.push(move(it, at, at + text.length));
    }
  }
  return out;
}

const carryLinks = (from: string, to: string, links: LinkSpan[]) =>
  carrySpans(
    from,
    to,
    links,
    (l) => [l.start_utf16, l.end_utf16],
    (l, s, e) => ({ ...l, start_utf16: s, end_utf16: e }),
  );

const carryCandidates = (from: string, to: string, cands: SecretCandidate[]) =>
  carrySpans(
    from,
    to,
    cands,
    (c) => [c.start_utf16, c.end_utf16],
    (c, s, e) => ({ ...c, start_utf16: s, end_utf16: e }),
  );

/** Links and secret detections computed for one exact (page, text) pair. */
interface Scan {
  id: string;
  body: string;
  links: LinkSpan[];
  candidates: SecretCandidate[];
}

/** Drop detections that touch an already-extracted `[[secret:…]]` chip. */
function withoutChipSpans(body: string, cands: SecretCandidate[]): SecretCandidate[] {
  const chips = Array.from(body.matchAll(/\[\[secret:[^\]\n]*\]\]/g), (m): [number, number] => [m.index ?? 0, (m.index ?? 0) + m[0].length]);
  if (chips.length === 0) return cands;
  return cands.filter((c) => !chips.some(([s, e]) => c.start_utf16 < e && s < c.end_utf16));
}

function scanFrom(b: PageBundle): Scan {
  return { id: b.page.id, body: b.page.body_md, links: b.links, candidates: b.candidates };
}

/** A file to attach: from the web view (paste / drop) or a path (picker / desktop drop). */
interface IncomingFile {
  name: string;
  mime: string;
  size: number;
  blob?: Blob;
  path?: string;
}

function base64ToBlob(b64: string, mime: string): Blob {
  const bin = atob(b64);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return new Blob([bytes], { type: mime });
}

function fileToBase64(f: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const r = new FileReader();
    r.onload = () => resolve(String(r.result).replace(/^data:[^,]*,/, ""));
    r.onerror = () => reject(r.error);
    r.readAsDataURL(f);
  });
}

export default function App() {
  const [vault, setVault] = useState<VaultInfo | null>(null);
  const [lastPath, setLastPath] = useState<string | null>(null);
  // Every vault on this device (toolbar dropdown, Settings → Vaults).
  const { known, reload: reloadVaults } = useKnownVaults();
  const [vaultDialog, setVaultDialog] = useState<"new" | "manage" | null>(null);
  const [ui, setUi] = useState<UiState>(DEFAULT_UI);
  const [pages, setPages] = useState<PageRef[]>([]);
  const [primaryOutlines, setPrimaryOutlines] = useState<OutlineSummary[]>([]);
  /** Bumped when a last-seen point is written, so the changed dots recompute. */
  const [outlineSeenTick, setOutlineSeenTick] = useState(0);
  // Last-looked point from before the open outline's current visit, for item dots.
  // Kept in sessionStorage as well, so a development remount (which resets state
  // after the outline was already marked seen) does not lose it.
  const [outlineVisitBaseline, setOutlineVisitBaseline] = useState<{ key: string; at: number | null } | null>(null);
  const [mountedVaults, setMountedVaults] = useState<MountedVaultView[]>([]);
  const [extraTabs, setExtraTabs] = useState<OpenTab[]>([]);
  // Updated as soon as a refresh returns, before React renders the new state.
  const outlineStateRef = useRef<{ primary: OutlineSummary[]; mounts: MountedVaultView[] }>({ primary: primaryOutlines, mounts: mountedVaults });
  const outlineGeneration = useRef(0);
  const outlineLinkWrites = useRef(0);
  const [activeExtraKey, setActiveExtraKey] = useState<string | null>(null);
  const pendingActiveExtraKeyRef = useRef<string | null>(null);
  const extraTabsHydratedRef = useRef(false);
  const [restoreCheck, setRestoreCheck] = useState(0);
  const restoreReadyRef = useRef(false);
  const loadPageRef = useRef<((id: string, vaultId?: string) => Promise<void>) | null>(null);
  const openMountedPageRef = useRef<((id: string, vaultId: string) => Promise<void>) | null>(null);
  const [outlineRefreshTick, setOutlineRefreshTick] = useState(0);
  const [linkSettings, setLinkSettings] = useState<LinkSettings>({ autolink_camelcase: true, ignored_autolink_words: [] });
  const [recent, setRecent] = useState<PageRef[]>([]);
  const [bundle, setBundle] = useState<PageBundle | null>(null);
  const [draft, setDraft] = useState<Draft | null>(null);
  // Only ever used while it belongs to the open page, so detections from the
  // previous page can never show on a newly opened one. While the text has
  // been edited since the scan, its spans are carried over to the new text
  // (see `carrySpans`) until the debounced rescan replaces them.
  const [scan, setScan] = useState<Scan | null>(null);
  // Monotonic id of the latest scan request: older results that land late are ignored.
  const scanSeq = useRef(0);
  // Bumped to re-run the scan after a link/secret preference changes.
  const [rescan, setRescan] = useState(0);
  const [reviewTick, setReviewTick] = useState(0);
  /** Right-click → "Move to Secrets…" on a detected secret: which one to review. */
  const [reviewCandidate, setReviewCandidate] = useState<CandidateReview | null>(null);
  const reviewCandidateHandled = useCallback(() => setReviewCandidate(null), []);
  const moveCandidate = useCallback((c: SecretCandidate) => {
    setPreview(false);
    setDrawer(true);
    setReviewCandidate((cur) => ({ fingerprint: c.fingerprint, start_utf16: c.start_utf16, nonce: (cur?.nonce ?? 0) + 1 }));
  }, []);
  const [moveSelection, setMoveSelection] = useState<EditorSelection | null>(null);
  const [history, setHistory] = useState<{ back: string[]; fwd: string[] }>({ back: [], fwd: [] });
  // One plain editor by default; Preview is an occasional, per-session peek at rendered Markdown.
  const [preview, setPreview] = useState(false);
  // Desktop: the sidebar starts open and remembers whether it was left open or closed.
  // Phones: keep the existing preference for the full-screen drawer.
  const [sidebar, setSidebar] = useState<SidebarState>(() => readSidebar(initialPhoneSidebar()));
  const [sidebarPhone, setSidebarPhone] = useState<boolean>(initialPhoneSidebar);
  const [drawer, setDrawer] = useState(false);
  // Half-typed "Add Secret" forms, per page id. In memory only (they can hold a password).
  const [secretDrafts, setSecretDrafts] = useState<Record<string, NewSecretDraft>>({});
  const [highlightSecret, setHighlightSecret] = useState<string | null>(null);
  const [quickSecret, setQuickSecret] = useState<QuickSecretRequest | null>(null);
  const [switcher, setSwitcher] = useState(false);
  const [settings, setSettings] = useState(false);
  const [tableDialog, setTableDialog] = useState(false);
  const [showProps, setShowProps] = useState(false);
  const [toastMsg, setToastMsg] = useState<React.ReactNode>(null);
  const [busy, setBusy] = useState(false);
  const [sync, setSync] = useState<SyncState>("off");
  const [syncTitle, setSyncTitle] = useState("Sync is not set up");
  const [lastSync, setLastSync] = useState<SyncReport | null>(null);
  /** "vault id:damaged:newer" of an unreadable-records warning the user dismissed. */
  const [unreadableDismissed, setUnreadableDismissed] = useState("");

  const editor = useRef<EditorHandle>(null);
  const [findBar, setFindBar] = useState({ open: false, nonce: 0, initial: "" });
  const findQuery = useRef("");
  const findContext = useRef<{ key: string | null }>({ key: null });
  const findReturnFocus = useRef<HTMLElement | null>(null);
  const openFind = useCallback(() => {
    if (!findContext.current.key) return;
    const active = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    let selected = "";
    if (active && !active.closest(".find-bar")) {
      findReturnFocus.current = active.closest(".toolbar .search") ? null : active;
      if (active instanceof HTMLTextAreaElement || active instanceof HTMLInputElement) {
        try {
          selected = active.value.slice(active.selectionStart ?? 0, active.selectionEnd ?? 0);
        } catch {
          selected = "";
        }
      } else {
        selected = window.getSelection()?.toString() ?? "";
      }
    }
    if (selected.length > 200 || /[\r\n]/.test(selected) || active?.closest(".toolbar .search")) selected = "";
    setFindBar((f) => {
      if (!f.open) findQuery.current = selected;
      return { open: true, nonce: f.nonce + 1, initial: f.open ? f.initial : selected };
    });
  }, []);
  const closeFind = useCallback(() => {
    setFindBar((f) => ({ ...f, open: false, initial: "" }));
    const active = document.activeElement;
    if (active instanceof HTMLElement && active.closest(".find-bar")) active.blur();
    const previous = findReturnFocus.current;
    findReturnFocus.current = null;
    if (previous?.isConnected && !mobileUserAgent) previous.focus({ preventScroll: true });
  }, []);

  useEffect(() => {
    if (!vault) {
      setFindBar((f) => (f.open ? { ...f, open: false, initial: "" } : f));
      return;
    }
    const onKey = (e: KeyboardEvent) => {
      const mod = isMac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
      if (!mod || e.altKey || e.shiftKey || e.isComposing || typeof e.key !== "string" || e.key.toLowerCase() !== "f") return;
      if (isPromptDialogOpen() || document.querySelector('[aria-modal="true"]')) return;
      if (!findContext.current.key) return;
      e.preventDefault();
      e.stopPropagation();
      openFind();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [vault, openFind]);
  /** The editor selection captured when the 🔑 toolbar button was pressed. */
  const pressedSelection = useRef<EditorSelection | null>(null);
  // Pending "jump to this secret" request from the Secrets drawer (nonce so repeats re-run).
  const [jump, setJump] = useState<EditorJump | null>(null);
  const jumpNonce = useRef(0);
  const jumpToRange = useCallback((from: number, to: number) => {
    jumpNonce.current += 1;
    setPreview(false); // leave Preview so the highlighted line is visible in the editor
    setJump({ from, to, nonce: jumpNonce.current });
  }, []);
  const jumpDone = useCallback((nonce: number) => setJump((cur) => (cur && cur.nonce === nonce ? null : cur)), []);
  const secretLabels = useMemo(() => Object.fromEntries((bundle?.secrets ?? []).map((s) => [s.id, s.label])), [bundle?.secrets]);
  const draftRef = useRef<Draft | null>(null);
  draftRef.current = draft;
  const saving = useRef<Promise<boolean> | null>(null);
  const deletingPage = useRef<DeleteTarget | null>(null);
  const deletedPages = useRef<Set<string>>(new Set());
  const syncing = useRef(false);
  const quietWrites = useRef(false);
  const syncDebounce = useRef<number>(0);
  const mountedSyncing = useRef<Set<string>>(new Set());
  const mountedSyncDebounce = useRef<Map<string, number>>(new Map());
  const titleCache = useRef<Record<string, string>>({});

  const toast = useCallback((m: React.ReactNode) => {
    setToastMsg(m);
    window.setTimeout(() => setToastMsg((cur: React.ReactNode) => (cur === m ? null : cur)), 6000);
  }, []);

  // ---------------------------------------------------------------- on-screen keyboard (iPhone)
  // iOS keeps the layout viewport at full height when the keyboard opens and only
  // shrinks the visual viewport, so the bottom of the app ends up behind the
  // keyboard. Track the keyboard height and the visible height, and let CSS size
  // the app to the visible area. On a short visible area (landscape phone) the
  // top bar and tab strip are hidden so the editor keeps a usable height.
  useEffect(() => {
    const vv = window.visualViewport;
    if (!vv) return;
    const root = document.documentElement;
    let fullHeight = window.innerHeight;
    let timer = 0;
    const update = () => {
      const active = document.activeElement as HTMLElement | null;
      const typing =
        !!active &&
        (active.tagName === "TEXTAREA" ||
          active.tagName === "INPUT" ||
          active.isContentEditable);
      if (!typing) fullHeight = Math.max(window.innerHeight, vv.height);
      const keyboard = Math.max(0, fullHeight - vv.height - vv.offsetTop);
      const open = typing && keyboard > 80;
      root.style.setProperty("--keyboard-height", open ? Math.round(keyboard) + "px" : "0px");
      root.style.setProperty("--visible-height", Math.round(vv.height) + "px");
      root.classList.toggle("keyboard-open", open);
      const landscapePhone = window.innerWidth > window.innerHeight && window.innerHeight < 500;
      root.classList.toggle("keyboard-compact", open && (vv.height < 500 || landscapePhone));
      if (open) {
        window.clearTimeout(timer);
        timer = window.setTimeout(() => window.dispatchEvent(new Event("rvw-keyboard")), 60);
      }
    };
    const later = () => {
      update();
      window.setTimeout(update, 350);
    };
    vv.addEventListener("resize", later);
    vv.addEventListener("scroll", update);
    window.addEventListener("resize", later);
    window.addEventListener("orientationchange", later);
    document.addEventListener("focusin", later);
    document.addEventListener("focusout", later);
    update();
    return () => {
      window.clearTimeout(timer);
      vv.removeEventListener("resize", later);
      vv.removeEventListener("scroll", update);
      window.removeEventListener("resize", later);
      window.removeEventListener("orientationchange", later);
      document.removeEventListener("focusin", later);
      document.removeEventListener("focusout", later);
      root.classList.remove("keyboard-open", "keyboard-compact");
    };
  }, []);

  // ---------------------------------------------------------------- phone layout
  const mobileApp = useIsMobileApp();
  const narrow = useIsNarrow();
  const compactHead = useIsCompactHead();
  const phone = mobileApp || narrow;

  // Each layout keeps its own sidebar preference when the desktop window is resized.
  const phoneSidebar = phone || mobileUserAgent;
  if (phoneSidebar !== sidebarPhone) {
    setSidebarPhone(phoneSidebar);
    setSidebar(readSidebar(phoneSidebar));
  }
  useEffect(() => {
    if (phoneSidebar !== sidebarPhone) return;
    localStorage.setItem(phoneSidebar ? SIDEBAR_KEY : DESKTOP_SIDEBAR_KEY, sidebar ?? "");
  }, [sidebar, phoneSidebar, sidebarPhone]);
  useEffect(() => {
    document.documentElement.classList.toggle("mobile-app", mobileApp);
  }, [mobileApp]);
  // On <html> so portals and the lock screen share the phone layout rules.
  useLayoutEffect(() => {
    document.documentElement.classList.toggle("phone-layout", phone || mobileUserAgent);
  }, [phone]);

  // ---------------------------------------------------------------- updates (desktop only)
  // One shared updater: the startup check and manual checks (lock screen / Settings) all open the
  // same centered "Update Available" dialog, rendered once for the locked and unlocked app.
  const updater = useUpdater();
  const lockUpdate: LockScreenUpdate | undefined = mobileApp
    ? undefined
    : {
        installing: updater.installing,
        manualCheck: updater.manualCheck,
        onCheck: updater.checkNow,
      };

  // ---------------------------------------------------------------- data loading

  const refreshPages = useCallback(async () => {
    const [loadedPages, loadedRecent] = await Promise.all([backend.listPages(), backend.recentPages(20)]);
    // Ignore a list requested before a completed delete and returned after it.
    const alive = (x: PageRef) => !deletedPages.current.has(`primary:${x.id}`);
    const p = loadedPages.filter(alive);
    const r = loadedRecent.filter(alive);
    setPages(p);
    setRecent(r);
    p.forEach((x) => (titleCache.current[x.id] = x.display_name));
    backend
      .vaultInfo()
      .then((v) => v && setVault(v))
      .catch(() => {});
  }, []);

  /**
   * Write the draft if it changed. Serialised so saves never overlap.
   * Resolves `true` when nothing is left unsaved (saved, unchanged, or kept as a
   * conflict copy) and `false` when the save failed — the draft is then left
   * exactly as typed (title included), so callers must not discard it.
   */
  const refreshMountsAndOutlines = useCallback(async () => {
    const generation = outlineGeneration.current;
    try {
      const [loadedMounts, outs] = await Promise.all([
        backend.listMountedVaults(),
        backend.listOutlines(),
      ]);
      if (generation !== outlineGeneration.current) return;
      let mounts = loadedMounts;
      for (const key of deletedPages.current) {
        const split = key.lastIndexOf(":");
        const vid = key.slice(0, split);
        if (vid !== "primary") mounts = mountsWithoutPage(mounts, { id: key.slice(split + 1), vaultId: vid });
      }
      outlineStateRef.current = { primary: outs, mounts };
      setMountedVaults(mounts);
      setPrimaryOutlines(outs);
      setExtraTabs((prev) => {
        const next: OpenTab[] = [];
        for (const t of prev) {
          if (!t.vaultId) {
            if (t.kind === "outline") {
              const found = outs.find((o) => o.id === t.id);
              if (!found) continue;
              const updated = { ...t, title: found.title };
              next.push(updated);
            } else {
              next.push(t);
            }
            continue;
          }
          const mv = mounts.find((m) => m.shared_vault_id === t.vaultId);
          if (!mv) {
            // Mount record is gone from the primary vault: drop the tab.
            continue;
          }
          if (!mv.open) {
            // Mount exists in the primary vault but hasn't opened yet (e.g. still
            // downloading or temporarily offline): keep the tab pending.
            next.push({ ...t, mountName: mv.display_name });
            continue;
          }
          if (t.kind === "outline") {
            const found = mv.outlines.find((o) => o.id === t.id);
            if (!found) continue;
            const updated = { ...t, title: found.title, mountName: mv.display_name };
            next.push(updated);
          } else {
            const pg = mv.pages.find((p) => p.id === t.id);
            if (!pg) continue;
            const updated = { ...t, title: pg.display_name, mountName: mv.display_name };
            next.push(updated);
          }
        }
        return next;
      });
      // Restore after React has committed the refreshed list.
      if (pendingActiveExtraKeyRef.current) {
        restoreReadyRef.current = true;
        setRestoreCheck((n) => n + 1);
      }
    } catch {
      // ignore when locked
    }
  }, []);

  const flush = useCallback(async (): Promise<boolean> => {
    while (saving.current) await saving.current;
    const d = draftRef.current;
    const deleting = deletingPage.current;
    if (d && deleting && d.id === deleting.id && (d.vaultId || undefined) === (deleting.vaultId || undefined)) {
      // Deleting this page: don't save it at the same time. Keep the draft if it has changes.
      return !isDirty(d);
    }
    if (!d || !isDirty(d)) return true;
    const snapshot = { title: d.title, body: d.body, aliases: d.aliases, categories: d.categories };
    const job = (async (): Promise<boolean> => {
      try {
        const b = await backend.savePage(
          {
            id: d.id,
            display_name: snapshot.title.trim() || d.saved.title,
            body_md: snapshot.body,
            aliases: splitList(snapshot.aliases),
            categories: splitList(snapshot.categories),
            expected_rev: d.rev,
          },
          d.vaultId,
        );
        if (b.conflict_copy) {
          await keepConflictCopy(d, snapshot, b);
          return true;
        }
        const next = (cur: Draft | null) => (cur && cur.id === d.id ? { ...cur, saved: snapshot, rev: b.rev } : cur);
        // Update the ref now, not on the next render: a flush queued behind
        // this one must see the new revision.
        draftRef.current = next(draftRef.current);
        setDraft(next);
        setBundle((cur) => (cur && cur.page.id === b.page.id ? b : cur));
        if (d.vaultId && snapshot.title !== d.saved.title) {
          const newTitle = b.page.display_name;
          setExtraTabs((prev) =>
            prev.map((t) => (t.kind === "page" && t.vaultId === d.vaultId && t.id === d.id ? { ...t, title: newTitle } : t)),
          );
        }
        if (snapshot.title !== d.saved.title || snapshot.aliases !== d.saved.aliases) {
          void refreshPages();
          if (d.vaultId) void refreshMountsAndOutlines();
        }
        titleCache.current[d.id] = b.page.display_name;
        return true;
      } catch (e) {
        // Keep the draft exactly as typed (a bad title included) so nothing is lost.
        toast(`Couldn't save “${snapshot.title.trim() || d.saved.title}”: ${errorText(e)} Your changes are still here.`);
        return false;
      }
    })();
    saving.current = job;
    try {
      return await job;
    } finally {
      saving.current = null;
    }
    // `keepConflictCopy` (below) only uses refs, state setters and stable callbacks.
  }, [refreshPages, refreshMountsAndOutlines, toast]);

  /**
   * The page changed elsewhere (sync / live sync) or was deleted while the
   * draft was open: the backend saved the draft as a new "(Conflict …)" page
   * and left the stored page alone. Show the stored page (or the copy, when the
   * original is gone) and point the user at their version.
   */
  const keepConflictCopy = async (
    d: Draft,
    snapshot: { title: string; body: string; aliases: string; categories: string },
    b: PageBundle,
  ) => {
    const copy = b.conflict_copy!;
    const cur = draftRef.current;
    // Typed more while the save was in flight: put that into the copy too.
    if (cur && cur.id === d.id && (cur.title !== snapshot.title || cur.body !== snapshot.body || cur.aliases !== snapshot.aliases || cur.categories !== snapshot.categories)) {
      try {
        await backend.savePage({
          id: copy.id,
          display_name: copy.display_name,
          body_md: cur.body,
          aliases: splitList(cur.aliases),
          categories: splitList(cur.categories),
          expected_rev: copy.rev,
        }, d.vaultId);
      } catch (e) {
        toast(`Couldn't save your latest typing into “${copy.display_name}”: ${errorText(e)}`);
      }
    }
    const originalGone = b.page.id !== d.id;
    if (draftRef.current?.id === d.id) {
      draftRef.current = draftFrom(b, d.vaultId);
      setBundle(b);
      setDraft(draftFrom(b, d.vaultId));
      setScan(scanFrom(b));
      titleCache.current[b.page.id] = b.page.display_name;
      if (originalGone && d.vaultId) {
        const vid = d.vaultId;
        const oldKey = `page:${vid}:${d.id}`;
        const newKey = `page:${vid}:${b.page.id}`;
        setExtraTabs((prev) =>
          prev.map((t) => (t.key === oldKey ? { ...t, key: newKey, id: b.page.id, title: b.page.display_name } : t)),
        );
        setActiveExtraKey((key) => (key === oldKey ? newKey : key));
      } else if (originalGone) {
        setUi((u) => {
          const tabs = u.open_tab_page_ids.map((t) => (t === d.id ? b.page.id : t));
          return { ...u, open_tab_page_ids: tabs.filter((t, i) => tabs.indexOf(t) === i), active_tab_page_id: b.page.id };
        });
      }
    }
    void refreshPages();
    if (d.vaultId) void refreshMountsAndOutlines();
    if (originalGone) {
      toast(`This page was deleted on another device while you were editing it. Your text was kept as “${copy.display_name}”.`);
    } else {
      toast(
        <span>
          This page was changed on another device while you were editing it. Both versions were kept — yours is “{copy.display_name}”.{" "}
          <button
            className="toast-undo"
            onClick={(e) => {
              e.stopPropagation();
              setToastMsg(null);
              if (d.vaultId) void openMountedPageRef.current?.(copy.id, d.vaultId);
              else void openPageRef.current(copy.id, { newTab: true });
            }}
          >
            Open your version
          </button>
        </span>,
      );
    }
  };

  const loadPage = useCallback(async (id: string, vaultId?: string) => {
    let writes: number;
    let b: PageBundle;
    let tries = 0;
    do {
      writes = outlineLinkWrites.current;
      b = await backend.getPage(id, vaultId);
      tries++;
    } while (writes !== outlineLinkWrites.current && tries < 3);
    titleCache.current[id] = b.page.display_name;
    setBundle(b);
    setDraft(draftFrom(b, vaultId));
    setScan(scanFrom(b));
    return b;
  }, []);
  loadPageRef.current = async (id, vaultId) => {
    await loadPage(id, vaultId).catch(() => {});
  };

  const openOutline = useCallback(
    async (outlineId: string, vaultId?: string, initialTitle?: string): Promise<boolean> => {
      if (!(await flush())) return false;
      const key = `outline:${vaultId ?? "primary"}:${outlineId}`;
      const lookup = () => {
        const { primary, mounts } = outlineStateRef.current;
        const mv = vaultId ? mounts.find((m) => m.shared_vault_id === vaultId) : undefined;
        const list = vaultId ? (mv?.outlines ?? []) : primary;
        return { mv, found: list.find((o) => o.id === outlineId) };
      };
      let { mv, found } = lookup();
      let title = found?.title ?? initialTitle;
      if (title === undefined || (vaultId && !mv)) {
        await refreshMountsAndOutlines();
        ({ mv, found } = lookup());
        title = found?.title ?? initialTitle;
      }
      const mountName = mv?.display_name;
      setExtraTabs((prev) =>
        withSingleOutline(prev, {
          key,
          kind: "outline",
          id: outlineId,
          vaultId,
          title: title ?? prev.find((t) => t.key === key)?.title ?? "Outline",
          mountName,
        }),
      );
      pendingActiveExtraKeyRef.current = null;
      setActiveExtraKey(key);
      return true;
    },
    [flush, refreshMountsAndOutlines],
  );

  const openMountedPage = useCallback(
    async (pageId: string, vaultId: string) => {
      if (!(await flush())) return;
      try {
        const b = await loadPage(pageId, vaultId);
        const key = `page:${vaultId}:${pageId}`;
        const mv = mountedVaults.find((m) => m.shared_vault_id === vaultId);
        setExtraTabs((prev) =>
          prev.some((t) => t.key === key)
            ? prev
            : [
                ...prev,
                {
                  key,
                  kind: "page",
                  id: pageId,
                  vaultId,
                  title: b.page.display_name,
                  mountName: mv?.display_name,
                },
              ]
        );
        pendingActiveExtraKeyRef.current = null;
        setActiveExtraKey(key);
      } catch (e) {
        toast(errorText(e));
      }
    },
    [flush, loadPage, mountedVaults, toast],
  );
  openMountedPageRef.current = openMountedPage;

  const createNewOutline = useCallback(
    async (vaultId?: string) => {
      const title = await promptText({ title: "New outline", placeholder: "Outline title", okLabel: "Create" });
      if (!title || !title.trim()) return;
      try {
        const out = await backend.addOutlineNode({
          vaultId,
          parentId: null,
          text: title.trim(),
        });
        await refreshMountsAndOutlines();
        if (out.outcome === "saved") {
          await openOutline(out.node.id, vaultId, out.node.text || title.trim());
        }
      } catch (e) {
        toast(errorText(e));
      }
    },
    [openOutline, refreshMountsAndOutlines, toast],
  );

  const createNewMountedPage = useCallback(
    async (vaultId: string) => {
      const title = await promptText({ title: "New page in shared vault", placeholder: "Page title", okLabel: "Create" });
      if (!title || !title.trim()) return;
      try {
        const pg = await backend.createPage(title.trim(), "", vaultId);
        await refreshMountsAndOutlines();
        await openMountedPage(pg.id, vaultId);
      } catch (e) {
        toast(errorText(e));
      }
    },
    [openMountedPage, refreshMountsAndOutlines, toast],
  );

  /** Navigate to a page. `newTab` opens it beside the current tab. */
  const openPage = useCallback(
    async (id: string, opts: { newTab?: boolean; history?: boolean } = {}): Promise<boolean> => {
      // A failed save keeps the draft open (flush already said why).
      if (!(await flush())) return false;
      const current = !activeExtraKey ? (draftRef.current?.id ?? null) : null;
      pendingActiveExtraKeyRef.current = null;
      setActiveExtraKey(null);
      if (current === id && !draftRef.current?.vaultId) return true;
      try {
        await loadPage(id);
      } catch (e) {
        toast(errorText(e));
        return false;
      }
      if (opts.history !== false && current) setHistory((h) => ({ back: [...h.back, current].slice(-100), fwd: [] }));
      setUi((u) => {
        let tabs = [...u.open_tab_page_ids];
        if (!tabs.includes(id)) {
          const at = current ? tabs.indexOf(current) : -1;
          if (opts.newTab || at < 0) tabs.splice(at + 1, 0, id);
          else tabs[at] = id;
        }
        tabs = tabs.filter((t, i) => tabs.indexOf(t) === i);
        return { ...u, open_tab_page_ids: tabs, active_tab_page_id: id };
      });
      return true;
    },
    [flush, loadPage, toast],
  );
  const openPageRef = useRef(openPage);
  openPageRef.current = openPage;

  const openByName = useCallback(
    async (name: string, newTab = false) => {
      try {
        const currentVaultId = draftRef.current?.vaultId;
        const { primary, mounts } = outlineStateRef.current;
        const shared = resolveSharedLink(name, currentVaultId, primary, mounts);
        if (shared?.kind === "outline") {
          await openOutline(shared.id, shared.vaultId, shared.title);
          return;
        }
        // Strict one-way isolation: inside a mounted shared vault, only resolve within that same vault.
        if (currentVaultId) {
          const id = await backend.openPageByName(name, true, currentVaultId);
          if (id) {
            await refreshMountsAndOutlines();
            await openMountedPage(id, currentVaultId);
          }
          return;
        }

        // Primary vault: check for cross-vault [[MountPrefix:Title]] link first.
        const colon = name.indexOf(":");
        if (colon > 0) {
          const prefix = name.slice(0, colon).trim().toLowerCase();
          const target = name.slice(colon + 1).trim();
          const mv = mounts.find(
            (m) => m.open && m.link_prefix.toLowerCase() === prefix
          );
          if (mv && target) {
            const id = await backend.openPageByName(target, true, mv.shared_vault_id);
            if (id) {
              await refreshMountsAndOutlines();
              await openMountedPage(id, mv.shared_vault_id);
            }
            return;
          }
        }

        const id = await backend.openPageByName(name, true);
        if (id) {
          await refreshPages();
          await openPage(id, { newTab });
        }
      } catch (e) {
        toast(errorText(e));
      }
    },
    [
      openMountedPage,
      openOutline,
      openPage,
      refreshMountsAndOutlines,
      refreshPages,
      toast,
    ],
  );

  // ---------------------------------------------------------------- unlock / lock

  const onUnlocked = useCallback(
    async (v: VaultInfo, imported?: ImportSummary) => {
      setVault(v);
      setLastPath(v.path);
      void reloadVaults();
      setHistory({ back: [], fwd: [] });
      setSync(v.has_sync ? "idle" : "off");
      setSyncTitle(v.has_sync ? "Sync now" : "Sync is not set up (Settings → Sync)");
      backend
        .getLinkSettings()
        .then(setLinkSettings)
        .catch(() => {});
      let u = DEFAULT_UI;
      try {
        u = await backend.getUiState();
      } catch {
        /* defaults */
      }
      const p = await backend.listPages();
      setPages(p);
      const restored = restoreWikiNavigation(u, readLastOutline(v.vault_id));
      setExtraTabs(restored.extras);
      pendingActiveExtraKeyRef.current = restored.activeKey;
      restoreReadyRef.current = false;
      setActiveExtraKey(null);
      extraTabsHydratedRef.current = true;
      const migratedOrder = readOrder(tabOrderKey(v.vault_id));
      if (migratedOrder?.some(isOutlineTabId)) {
        writeOrder(tabOrderKey(v.vault_id), migratedOrder.filter((id) => !isOutlineTabId(id)));
      }
      if (restored.migrated) {
        writeLastOutline(
          v.vault_id,
          restored.outline
            ? { id: restored.outline.id, vaultId: restored.outline.vaultId, active: restored.activeKey === restored.outline.key }
            : null,
        );
      }
      const wikiExtras = (u.open_extra_tabs ?? []).filter(
        (t) => t && t.kind === "page" && typeof t.key === "string" && !isOutlineTabId(t.key),
      );
      backend.recentPages(20).then(setRecent).catch(() => {});
      p.forEach((x) => (titleCache.current[x.id] = x.display_name));
      const exists = new Set(p.map((x) => x.id));
      const tabs = u.open_tab_page_ids.filter((id) => exists.has(id));
      let active = u.active_tab_page_id && exists.has(u.active_tab_page_id) ? u.active_tab_page_id : (tabs[0] ?? v.default_page_id);
      if (!active && p[0]) active = p[0].id;
      if (active && !tabs.includes(active)) tabs.push(active);
      const restoredUi: UiState = {
        ...u,
        open_tab_page_ids: tabs,
        active_tab_page_id: active,
        open_extra_tabs: restored.migrated ? wikiExtras : (u.open_extra_tabs ?? []),
        active_extra_tab_key: restored.migrated
          ? (restored.activeKey && isOutlineTabId(restored.activeKey) ? null : restored.activeKey)
          : (u.active_extra_tab_key ?? null),
      };
      setUi(restoredUi);
      if (restored.migrated) await backend.setUiState(restoredUi).catch(() => {});
      if (active) await loadPage(active).catch((e) => toast(errorText(e)));
      await refreshMountsAndOutlines();
      if (v.unreadable_records > 0 || v.newer_records > 0) toast(unreadableText(v.unreadable_records, v.newer_records));
      if (imported) toast(<ImportSummaryText s={imported} />);
    },
    [loadPage, toast, reloadVaults],
  );

  /** Forget everything of the open vault (pages, tabs, drafts, sync status) without showing the lock screen. */
  const resetVaultState = useCallback(() => {
    outlineGeneration.current++;
    deletedPages.current.clear();
    outlineStateRef.current = { primary: [], mounts: [] };
    setBundle(null);
    setDraft(null);
    setScan(null);
    setPages([]);
    setPrimaryOutlines([]);
    setMountedVaults([]);
    extraTabsHydratedRef.current = false;
    pendingActiveExtraKeyRef.current = null;
    setExtraTabs([]);
    setActiveExtraKey(null);
    setRecent([]);
    setUi(DEFAULT_UI);
    setSettings(false);
    setSwitcher(false);
    setDrawer(false);
    setSecretDrafts({});
    setQuickSecret(null);
    setHighlightSecret(null);
    setReviewCandidate(null);
    setPreview(false);
    setLastSync(null);
    setSync("off");
    setVaultDialog(null);
    titleCache.current = {};
    // Phones: the Pages/Backlinks sidebar is a full-screen sheet that covers the
    // wiki, and switching vaults starts from the dropdown inside it. Close it so
    // that after unlocking the next vault the user lands on that vault's page.
    // Desktop keeps its docked sidebar as it was.
    if (phone) setSidebar(null);
  }, [phone]);

  const resetToLocked = useCallback(() => {
    setVault(null);
    resetVaultState();
  }, [resetVaultState]);

  /**
   * Last resort before an automatic lock when the draft can't be saved as
   * typed (e.g. its new title is taken): save the text under the page's last
   * saved title so the body is not lost with the lock.
   */
  const rescueDraft = useCallback(async (): Promise<boolean> => {
    const d = draftRef.current;
    if (!d || !isDirty(d) || d.title === d.saved.title) return false;
    try {
      await backend.savePage({
        id: d.id,
        display_name: d.saved.title,
        body_md: d.body,
        aliases: splitList(d.aliases),
        categories: splitList(d.categories),
        expected_rev: d.rev,
      }, d.vaultId);
      return true;
    } catch {
      return false;
    }
  }, []);

  /**
   * Save, lock, and show the lock screen (`switchTo`: the vault to unlock next).
   * Never wipes an unsaved draft: if it can't be saved the vault stays open
   * (an automatic lock first tries saving the text under the old title).
   * Resolves `true` once locked.
   */
  const lock = useCallback(
    async (opts: { switchTo?: string; auto?: boolean } = {}): Promise<boolean> => {
      if (!(await flush())) {
        const rescued = opts.auto && (await rescueDraft());
        if (!rescued) {
          toast(
            opts.auto
              ? "Auto-lock is waiting: the open page couldn't be saved. Fix the problem (or copy your text somewhere safe) — the vault still locks shortly as a safety measure."
              : "The vault was not locked because the open page couldn't be saved. Fix the problem (e.g. pick another title) and try again.",
          );
          return false;
        }
      }
      await backend.lockVault().catch(() => {});
      if (opts.switchTo) {
        allowAutoPrompt(opts.switchTo); // offer its Touch ID / Face ID right away
        setLastPath(opts.switchTo);
      }
      resetToLocked();
      return true;
    },
    [flush, rescueDraft, resetToLocked, toast],
  );

  /** Switch vaults: save the open page, lock this vault, then unlock the chosen one on the lock screen. */
  const switchVault = useCallback(
    async (path: string) => {
      if (!vault || path === vault.path) return;
      if (!(await flush())) {
        toast("The open page could not be saved, so the vault was not switched. Your changes are still here.");
        return;
      }
      await lock({ switchTo: path });
    },
    [vault, flush, lock, toast],
  );

  /** "+ New Vault" while a vault is open: save first, then ask for name + password. */
  const startNewVault = useCallback(async () => {
    if (!(await flush())) {
      toast("The open page could not be saved. Your changes are still here.");
      return;
    }
    setSettings(false);
    setVaultDialog("new");
  }, [flush, toast]);

  /** Desktop: add a .vault file from anywhere on disk, then switch to it. */
  const openExisting = useCallback(async () => {
    try {
      const added = await openExistingVault();
      if (!added) return;
      await reloadVaults();
      if (added.path === vault?.path) return;
      await switchVault(added.path);
    } catch (e) {
      toast(errorText(e));
    }
  }, [reloadVaults, switchVault, toast, vault?.path]);

  // Shared member vault: the server revoked this device's token or the owner
  // wiped the vault, so the backend deleted the local copy.
  useEffect(() => {
    const un = listen<MemberVaultWiped>("member-vault-wiped", (e) => {
      resetToLocked();
      void reloadVaults();
      toast(
        e.payload.reason === "vault_wiped"
          ? `The owner wiped the shared vault “${e.payload.vault_name}”, so it was removed from this device.`
          : `Your access to the shared vault “${e.payload.vault_name}” was revoked, so it was removed from this device.`,
      );
    });
    return () => {
      void un.then((f) => f());
    };
  }, [resetToLocked, reloadVaults, toast]);

  // The sync server told us this device's role (owner / member) for the open vault.
  useEffect(() => {
    const un = listen("vault-role-changed", () => {
      backend
        .vaultInfo()
        .then((v) => v && setVault(v))
        .catch(() => undefined);
    });
    return () => {
      void un.then((f) => f());
    };
  }, []);

  useEffect(() => {
    const un = listen<string>("vault-locked", (e) => {
      resetToLocked();
      toast(e.payload === "new-day" ? "Locked for the new day." : "Locked after inactivity.");
    });
    return () => {
      void un.then((f) => f());
    };
  }, [resetToLocked, toast]);

  // Whole-vault lock: once per app launch / calendar day (default), or after
  // the idle timeout when the user picked that in Settings → General.
  const idleMode = ui.lock_mode === "idle";
  useIdleTimer(ui.auto_lock_minutes, !!vault && idleMode, () => void lock({ auto: true }));
  useDailyLock(!!vault && !idleMode, () => {
    void lock({ auto: true }).then((locked) => locked && toast("Locked for the new day."));
  });

  // ---------------------------------------------------------------- persistence

  // Restore the saved view once the refreshed pages and outlines have rendered.
  useEffect(() => {
    if (!vault || !extraTabsHydratedRef.current || !restoreReadyRef.current) return;
    const key = pendingActiveExtraKeyRef.current;
    if (!key) return;
    const target = extraTabs.find((t) => t.key === key);
    if (!target) {
      pendingActiveExtraKeyRef.current = null;
      return;
    }
    if (target.vaultId) {
      const mv = outlineStateRef.current.mounts.find((m) => m.shared_vault_id === target.vaultId);
      if (!mv?.open) return;
    }
    pendingActiveExtraKeyRef.current = null;
    setActiveExtraKey(target.key);
    if (target.kind === "page" && target.vaultId) {
      void loadPageRef.current?.(target.id, target.vaultId);
    }
  }, [vault, extraTabs, restoreCheck]);

  // Saved tabs contain wiki pages only. Remember one outline separately.
  useEffect(() => {
    if (!vault || !extraTabsHydratedRef.current) return;
    const currentKey = activeExtraKey ?? pendingActiveExtraKeyRef.current ?? null;
    const outline = extraTabs.find((t) => t.kind === "outline");
    writeLastOutline(
      vault.vault_id,
      outline ? { id: outline.id, vaultId: outline.vaultId, active: currentKey === outline.key } : null,
    );
    const persisted = extraTabs.filter((t) => t.kind === "page").map((t) => ({
      key: t.key,
      kind: t.kind,
      id: t.id,
      vault_id: t.vaultId ?? null,
      title: t.title,
      mount_name: t.mountName ?? null,
    }));
    const nextActiveKey = currentKey && !isOutlineTabId(currentKey) ? currentKey : null;
    setUi((u) => {
      const sameKey = (u.active_extra_tab_key ?? null) === nextActiveKey;
      const prev = u.open_extra_tabs ?? [];
      const sameTabs =
        prev.length === persisted.length &&
        prev.every(
          (p, i) =>
            p.key === persisted[i].key &&
            p.title === persisted[i].title &&
            (p.mount_name ?? null) === persisted[i].mount_name,
        );
      if (sameKey && sameTabs) return u;
      return { ...u, open_extra_tabs: persisted, active_extra_tab_key: nextActiveKey };
    });
  }, [vault, extraTabs, activeExtraKey, restoreCheck]);

  // Remember open tabs (debounced) in the encrypted vault.
  const dUi = useDebounced(ui, 400);
  const uiLoaded = useRef(false);
  useEffect(() => {
    if (!vault) {
      uiLoaded.current = false;
      return;
    }
    if (!uiLoaded.current) {
      uiLoaded.current = true;
      return;
    }
    backend.setUiState(dUi).catch(() => {});
  }, [dUi, vault]);

  // Autosave.
  const dDraft = useDebounced(draft, AUTOSAVE_MS);
  useEffect(() => {
    if (dDraft && isDirty(dDraft)) void flush();
  }, [dDraft, flush]);

  // Live link highlighting + secret detection on the text being edited. The
  // debounced text can briefly belong to the previous page right after a
  // switch, so only scan it while it is the open page's current text.
  const dBody = useDebounced(draft?.body ?? "", 250);
  const draftId = draft?.id ?? null;
  const scanRef = useRef(scan);
  scanRef.current = scan;
  const rescanSeen = useRef(rescan);
  useEffect(() => {
    if (!vault || draftId === null) {
      scanSeq.current++; // locked / no page: drop anything still in flight
      return;
    }
    const cur = draftRef.current;
    if (!cur || cur.id !== draftId || cur.body !== dBody) return;
    // Opening a page already returns its links and secrets (`get_page`): don't
    // scan the same text a second time unless a preference asked for a rescan.
    const have = scanRef.current;
    const forced = rescanSeen.current !== rescan;
    rescanSeen.current = rescan;
    if (!forced && have && have.id === draftId && have.body === dBody) {
      // Back on the text `have` was computed on (e.g. undo): an in-flight scan
      // of other text must not replace it.
      scanSeq.current++;
      return;
    }
    const seq = ++scanSeq.current;
    Promise.all([backend.findLinks(dBody, draftId), backend.detectSecretsInText(dBody, draftId)])
      .then(([links, candidates]) => {
        // Ignore results superseded by a newer scan, or for a page no longer open.
        if (seq !== scanSeq.current || draftRef.current?.id !== draftId) return;
        setScan({ id: draftId, body: dBody, links, candidates });
      })
      .catch(() => {});
  }, [dBody, draftId, vault, rescan]);
  // The scan belongs to the open page (its text may have changed since).
  const scanForPage = draft !== null && scan !== null && scan.id === draft.id;
  // …and was computed on exactly the text now in the editor.
  const scanValid = scanForPage && draft !== null && scan !== null && scan.body === draft.body;

  // ---------------------------------------------------------------- sync

  const doSyncMounted = useCallback(
    async (vaultId: string, quiet = true): Promise<SyncReport | undefined> => {
      const mv = outlineStateRef.current.mounts.find((m) => m.shared_vault_id === vaultId);
      if (!mv || !mv.open || !mv.has_sync) return undefined;
      if (mountedSyncing.current.has(vaultId)) return undefined;
      mountedSyncing.current.add(vaultId);
      try {
        if (draftRef.current?.vaultId === vaultId) {
          quietWrites.current = true;
          try {
            await flush();
          } finally {
            quietWrites.current = false;
          }
        }
        setSync("syncing");
        const r = await backend.syncNow(vaultId);
        setSync("idle");
        if (r.rejected > 0) {
          setSync("error");
          setSyncTitle(`${mv.display_name}: ${syncIncompleteText(r.rejected)}`);
          toast(`${mv.display_name}: ${syncIncompleteText(r.rejected)}`);
        } else {
          setSyncTitle(`Synced ${mv.display_name} ${new Date().toLocaleTimeString()} — pulled ${r.pulled}, pushed ${r.pushed}`);
        }
        if (r.conflict_copies > 0) {
          toast(`${mv.display_name}: sync kept both versions of ${r.conflict_copies} edited item(s) — look for “(Conflict …)” pages.`);
        } else if (!quiet && r.rejected === 0) {
          toast(`Synced ${mv.display_name}: pulled ${r.pulled}, pushed ${r.pushed}.`);
        }
        // Every successful sync of a mounted vault redraws the outline, even
        // when nothing new arrived, so a stale screen catches up. The outline
        // holds the reload while the user is typing, like other sync refreshes.
        void refreshMountsAndOutlines();
        setOutlineRefreshTick((n) => n + 1);
        if (r.applied > 0 || r.conflicts > 0 || mv.sync_error) {
          const d = draftRef.current;
          if (d && d.vaultId === vaultId && !isDirty(d)) {
            await loadPage(d.id, vaultId).catch(() => {});
          }
        }
        return r;
      } catch (e) {
        const msg = errorText(e);
        setSync("error");
        setSyncTitle(`${mv.display_name} sync failed: ${msg}`);
        if (!quiet) toast(`${mv.display_name} sync failed: ${msg}`);
        void refreshMountsAndOutlines();
        return undefined;
      } finally {
        mountedSyncing.current.delete(vaultId);
      }
    },
    [flush, loadPage, refreshMountsAndOutlines, toast],
  );
  const syncMountedRef = useRef(doSyncMounted);
  syncMountedRef.current = doSyncMounted;

  const doSync = useCallback(
    async (quiet = false): Promise<SyncReport | undefined> => {
      const v = await backend.vaultInfo().catch(() => null);
      const syncedMounts = outlineStateRef.current.mounts.filter((m) => m.open && m.has_sync);
      if (!v?.has_sync && syncedMounts.length === 0) {
        if (!quiet) setSettings(true);
        return undefined;
      }
      if (syncing.current) return undefined;
      syncing.current = true;
      let primaryReport: SyncReport | undefined;
      try {
        // The flush is part of this sync, so it must not schedule another.
        quietWrites.current = true;
        try {
          await flush();
        } finally {
          quietWrites.current = false;
        }
        if (v?.has_sync) {
          setSync("syncing");
          const r = await backend.syncNow();
          primaryReport = r;
          setLastSync(r);
          setSync("idle");
          if (r.rejected > 0) {
            // Not an error (everything else synced), but never a silent success.
            setSync("error");
            setSyncTitle(syncIncompleteText(r.rejected));
            toast(syncIncompleteText(r.rejected));
          } else {
            setSyncTitle(`Synced ${new Date().toLocaleTimeString()} — pulled ${r.pulled}, pushed ${r.pushed}`);
          }
          if (r.conflict_copies > 0) toast(`Sync kept both versions of ${r.conflict_copies} edited item(s) — look for “(Conflict …)” pages.`);
          else if (!quiet && r.rejected === 0) toast(`Synced: pulled ${r.pulled}, pushed ${r.pushed}.`);
          // A manual or scheduled sync redraws the open outline even at 0 pulled / 0 pushed.
          void refreshMountsAndOutlines();
          setOutlineRefreshTick((n) => n + 1);
          if (r.applied > 0) {
            await refreshPages();
            const d = draftRef.current;
            if (d && !d.vaultId && !isDirty(d)) await loadPage(d.id).catch(() => {});
          }
        }
        // Also sync all open mounted shared vaults that have sync configured.
        for (const mv of syncedMounts) {
          await syncMountedRef.current(mv.shared_vault_id, quiet && Boolean(v?.has_sync));
        }
        return primaryReport;
      } catch (e) {
        setSync("error");
        setSyncTitle(`Sync failed: ${errorText(e)}`);
        if (!quiet) toast(`Sync failed: ${errorText(e)}`);
        throw e;
      } finally {
        syncing.current = false;
      }
    },
    [flush, loadPage, refreshMountsAndOutlines, refreshPages, toast],
  );
  const syncRef = useRef(doSync);
  syncRef.current = doSync;
  const hasSync = !!vault?.has_sync;
  const hasMountedSync = mountedVaults.some((m) => m.open && m.has_sync);
  const anySync = hasSync || hasMountedSync;
  const vaultPath = vault?.path;

  // Debounced sync after any local change. Re-calling restarts the timer; a
  // sync already in flight is never overlapped (the change is picked up by a
  // follow-up run once it finishes).
  const scheduleSync = useCallback(() => {
    window.clearTimeout(syncDebounce.current);
    syncDebounce.current = window.setTimeout(function run() {
      if (syncing.current) {
        syncDebounce.current = window.setTimeout(run, EDIT_SYNC_MS);
        return;
      }
      void syncRef.current(true).catch(() => {});
    }, EDIT_SYNC_MS);
  }, []);

  const scheduleMountedSync = useCallback((vaultId: string) => {
    const prev = mountedSyncDebounce.current.get(vaultId);
    if (prev !== undefined) window.clearTimeout(prev);
    const id = window.setTimeout(function run() {
      if (mountedSyncing.current.has(vaultId)) {
        mountedSyncDebounce.current.set(vaultId, window.setTimeout(run, EDIT_SYNC_MS));
        return;
      }
      mountedSyncDebounce.current.delete(vaultId);
      void syncMountedRef.current(vaultId, true).catch(() => {});
    }, EDIT_SYNC_MS);
    mountedSyncDebounce.current.set(vaultId, id);
  }, []);

  // Every local vault write (pages, outlines, secrets, attachments, links,
  // drop-box keys) syncs a few seconds later — for both primary and mounted vaults.
  useEffect(() => {
    if (!anySync) return;
    const un = onVaultMutated((mutatedVaultId) => {
      if (quietWrites.current) return;
      if (mutatedVaultId && mutatedVaultId !== vault?.vault_id) {
        scheduleMountedSync(mutatedVaultId);
      } else if (hasSync) {
        scheduleSync();
      }
    });
    const timers = mountedSyncDebounce.current;
    return () => {
      un();
      window.clearTimeout(syncDebounce.current);
      timers.forEach((t) => window.clearTimeout(t));
      timers.clear();
    };
  }, [anySync, hasSync, vault?.vault_id, vaultPath, scheduleSync, scheduleMountedSync]);

  // Shortly after unlock, then every couple of minutes.
  useEffect(() => {
    if (!anySync) return;
    const first = window.setTimeout(() => void syncRef.current(true).catch(() => {}), FIRST_SYNC_MS);
    const every = window.setInterval(() => void syncRef.current(true).catch(() => {}), AUTO_SYNC_MS);
    return () => {
      window.clearTimeout(first);
      window.clearInterval(every);
    };
  }, [anySync, vaultPath]);

  // Foreground / resume: iOS freezes sockets in the background, and a desktop
  // window may have been hidden for hours, so catch up the moment the app is
  // visible again. At most once per 5 s (focus + visibilitychange often fire
  // together) and never on top of a running sync.
  const lastForegroundSync = useRef(0);
  useEffect(() => {
    if (!anySync) return;
    const catchUp = () => {
      if (document.visibilityState !== "visible") return;
      const now = Date.now();
      if (syncing.current || now - lastForegroundSync.current < FOREGROUND_SYNC_MIN_MS) return;
      lastForegroundSync.current = now;
      void syncRef.current(true).catch(() => {});
    };
    document.addEventListener("visibilitychange", catchUp);
    window.addEventListener("focus", catchUp);
    return () => {
      document.removeEventListener("visibilitychange", catchUp);
      window.removeEventListener("focus", catchUp);
    };
  }, [anySync, vaultPath]);

  // Live push (rVaultSync server-sent events): the backend has already pulled
  // and merged what another device changed, so just refresh what is on screen.
  // A page with unsaved edits is left alone (same rule as a normal sync).
  useEffect(() => {
    if (!vault) return;
    const un = listen<RemoteUpdate>("sync-remote-updated", (ev) => {
      void (async () => {
        try {
          void refreshMountsAndOutlines();
          await refreshPages();
          const d = draftRef.current;
          if (d && !isDirty(d)) await loadPage(d.id, d.vaultId);
          setSyncTitle(`Updated live ${new Date().toLocaleTimeString()}`);
        } catch {
          toast("This page was changed on another device.");
        }
        if (ev.payload.rejected > 0) {
          setSync("error");
          setSyncTitle(syncIncompleteText(ev.payload.rejected));
          toast(syncIncompleteText(ev.payload.rejected));
        } else if (ev.payload.conflict_copies > 0) {
          toast(`Sync kept both versions of ${ev.payload.conflict_copies} edited item(s) — look for “(Conflict …)” pages.`);
        }
      })();
    });
    return () => {
      void un.then((f) => f());
    };
  }, [vault?.vault_id, refreshMountsAndOutlines, refreshPages, loadPage, toast]);

  // ---------------------------------------------------------------- actions

  const newPage = useCallback(async () => {
    const base = "New Page";
    let name = base;
    for (let n = 2; pages.some((p) => p.display_name.toLowerCase() === name.toLowerCase()); n++) name = `${base} ${n}`;
    try {
      const p = await backend.createPage(name, "");
      await refreshPages();
      await openPage(p.id, { newTab: true });
      setShowProps(true);
      setPreview(false);
    } catch (e) {
      toast(errorText(e));
    }
  }, [pages, openPage, refreshPages, toast]);

  const closeTab = useCallback(
    async (id: string) => {
      // Closing the open page must not drop a draft that failed to save.
      if (!(await flush()) && draftRef.current?.id === id) return;
      const tabs = ui.open_tab_page_ids;
      const idx = tabs.indexOf(id);
      const rest = tabs.filter((t) => t !== id);
      let active = ui.active_tab_page_id;
      if (active === id) {
        active = rest[Math.min(idx, rest.length - 1)] ?? vault?.default_page_id ?? null;
        if (active && !rest.includes(active)) rest.push(active);
        if (active) await loadPage(active).catch(() => {});
      }
      setUi((u) => ({ ...u, open_tab_page_ids: rest, active_tab_page_id: active }));
    },
    [flush, ui, vault, loadPage],
  );

  /** Return from an outline to the wiki page that was underneath it. */
  const returnToWiki = useCallback(async () => {
    if (!(await flush())) return;
    const d = draftRef.current;
    if (d?.vaultId) {
      const shared = extraTabs.find((t) => t.kind === "page" && t.vaultId === d.vaultId && t.id === d.id);
      if (shared) {
        pendingActiveExtraKeyRef.current = null;
        setActiveExtraKey(shared.key);
        return;
      }
    }
    if (d && !d.vaultId) {
      pendingActiveExtraKeyRef.current = null;
      setActiveExtraKey(null);
      return;
    }
    const candidates = [ui.active_tab_page_id, ...ui.open_tab_page_ids, vault?.default_page_id];
    const target = candidates.find((id): id is string => !!id);
    if (target) {
      await openPage(target);
    } else {
      pendingActiveExtraKeyRef.current = null;
      setActiveExtraKey(null);
    }
  }, [flush, extraTabs, ui.active_tab_page_id, ui.open_tab_page_ids, vault, openPage]);

  const goBack = useCallback(async () => {
    const prev = history.back[history.back.length - 1];
    if (!prev || !draft) return;
    const cur = draft.id;
    if (await openPage(prev, { history: false })) setHistory((h) => ({ back: h.back.slice(0, -1), fwd: [cur, ...h.fwd] }));
  }, [history, draft, openPage]);

  const goForward = useCallback(async () => {
    const next = history.fwd[0];
    if (!next || !draft) return;
    const cur = draft.id;
    if (await openPage(next, { history: false })) setHistory((h) => ({ back: [...h.back, cur], fwd: h.fwd.slice(1) }));
  }, [history, draft, openPage]);

  const goHome = useCallback(() => {
    if (vault?.default_page_id) void openPage(vault.default_page_id);
  }, [vault, openPage]);

  /** After a .vpdoc import: refresh, and if the starter Index was replaced, land on the imported Home. */
  const afterImport = useCallback(
    async (summary: ImportSummary) => {
      await refreshPages();
      const removed = summary.removed_starter_page;
      if (!removed) return;
      try {
        const u = await backend.getUiState();
        setUi(u);
        setHistory((h) => ({ back: h.back.filter((x) => x !== removed), fwd: h.fwd.filter((x) => x !== removed) }));
        if (draftRef.current?.id === removed && u.active_tab_page_id) await loadPage(u.active_tab_page_id);
      } catch (e) {
        toast(errorText(e));
      }
    },
    [refreshPages, loadPage, toast],
  );

  /** New page named for today (YYYY-MM-DD); opens it if it already exists. */
  const newDatePage = useCallback(() => {
    const d = new Date();
    const pad = (n: number) => String(n).padStart(2, "0");
    void openByName(`${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`, true);
  }, [openByName]);

  /** Tidy the page text locally; undoable via the toast or the editor's own undo. */
  const tidyPage = useCallback(async () => {
    const d = draftRef.current;
    if (!d) return;
    const before = d.body;
    try {
      const after = await backend.tidyText(before);
      if (after === before) {
        toast("Nothing to tidy.");
        return;
      }
      setPreview(false);
      await new Promise((r) => requestAnimationFrame(r));
      editor.current?.replaceAll(after);
      if (draftRef.current?.id === d.id && draftRef.current.body === before) {
        setDraft((cur) => (cur && cur.id === d.id ? { ...cur, body: after } : cur));
      }
      const msg = (
        <span>
          Formatted page —{" "}
          <button
            className="toast-undo"
            onClick={(e) => {
              e.stopPropagation();
              if (draftRef.current?.id !== d.id) {
                toast("Open the page again to undo the formatting.");
                return;
              }
              setPreview(false);
              requestAnimationFrame(() => {
                editor.current?.replaceAll(before);
                setDraft((cur) => (cur && cur.id === d.id ? { ...cur, body: before } : cur));
                setToastMsg(null);
              });
            }}
          >
            Undo
          </button>
        </span>
      );
      toast(msg);
    } catch (e) {
      toast(errorText(e));
    }
  }, [toast]);

  // Clicking a 🔒 or 📎 pill opens the drawer on that card (ids are unique across both lists).
  const openSecret = useCallback((id: string) => {
    setDrawer(true);
    setHighlightSecret(id);
    window.setTimeout(() => setHighlightSecret(null), 2500);
  }, []);

  const setHome = useCallback(async () => {
    if (!draft) return;
    try {
      if (draft.vaultId) {
        const v = await backend.setDefaultPage(draft.id, draft.vaultId);
        const mountedId = draft.vaultId;
        const update = (mounts: MountedVaultView[]) =>
          mounts.map((m) => (m.shared_vault_id === mountedId ? { ...m, default_page_id: v.default_page_id } : m));
        outlineStateRef.current = { ...outlineStateRef.current, mounts: update(outlineStateRef.current.mounts) };
        setMountedVaults(update);
        await refreshMountsAndOutlines();
        const name = mountedVaults.find((m) => m.shared_vault_id === mountedId)?.display_name;
        toast(name ? `“${draft.title}” is now the Home page of “${name}”.` : `“${draft.title}” is now the Home page of this shared vault.`);
      } else {
        setVault(await backend.setDefaultPage(draft.id));
        toast(`“${draft.title}” is now the Home page.`);
      }
    } catch (e) {
      toast(errorText(e));
    }
  }, [draft, mountedVaults, refreshMountsAndOutlines, toast]);

  const deletePage = useCallback(async () => {
    if (!draft || deletingPage.current) return;
    if (!(await confirmDialog({
      title: "Delete page",
      message: `Delete the page “${draft.title}” with its secrets and attachments? This syncs to your other computers.`,
      okLabel: "Delete",
      destructive: true,
    }))) return;
    if (deletingPage.current) return;
    const target = { id: draft.id, vaultId: draft.vaultId, title: draft.title };
    const id = target.id;
    const mountedId = target.vaultId;
    const generation = outlineGeneration.current;
    deletingPage.current = target;
    try {
      // Let a save already in progress finish before deleting the page.
      while (saving.current) await saving.current;
      await performDeletePage(target, {
        deletePage: (pageId, vaultId) => backend.deletePage(pageId, vaultId),
        removeLocally: (_target, v) => {
          if (generation !== outlineGeneration.current) return;
          setToastMsg(null);
          deletedPages.current.add(`${mountedId ?? "primary"}:${id}`);
          if (mountedId) {
            outlineStateRef.current = {
              ...outlineStateRef.current,
              mounts: mountsWithoutPage(outlineStateRef.current.mounts, target),
            };
            setMountedVaults((prev) => mountsWithoutPage(prev, target));
          } else {
            setVault(v);
            setPages((prev) => prev.filter((p) => p.id !== id));
            setRecent((prev) => prev.filter((p) => p.id !== id));
          }
          setExtraTabs((prev) => withoutDeletedPageTab(prev, target));
          const deletedKey = `page:${mountedId ?? "primary"}:${id}`;
          if (pendingActiveExtraKeyRef.current === deletedKey) pendingActiveExtraKeyRef.current = null;
          setActiveExtraKey((cur) => (cur === deletedKey ? null : cur));
          setUi((u) => {
            const primaryRest = mountedId ? u.open_tab_page_ids : u.open_tab_page_ids.filter((t) => t !== id);
            return {
              ...u,
              open_tab_page_ids: primaryRest,
              active_tab_page_id:
                !mountedId && u.active_tab_page_id === id
                  ? (primaryRest[0] ?? v.default_page_id ?? null)
                  : u.active_tab_page_id,
              ...(u.open_extra_tabs
                ? {
                    open_extra_tabs: u.open_extra_tabs.filter(
                      (t) => !(t.kind === "page" && t.id === id && (t.vault_id || undefined) === (mountedId || undefined)),
                    ),
                  }
                : {}),
              active_extra_tab_key: u.active_extra_tab_key === deletedKey ? null : u.active_extra_tab_key,
            };
          });
          if (!mountedId) {
            setHistory((h) => ({ back: h.back.filter((x) => x !== id), fwd: h.fwd.filter((x) => x !== id) }));
          }
          const cur = draftRef.current;
          if (!cur || (cur.id === id && (cur.vaultId || undefined) === (mountedId || undefined))) {
            draftRef.current = null;
            setDraft(null);
            setBundle(null);
            setScan(null);
            setDrawer(false);
          }
        },
        refresh: async () => {
          if (generation !== outlineGeneration.current) return;
          const results = await Promise.allSettled([refreshPages(), refreshMountsAndOutlines()]);
          if (results.some((r) => r.status === "rejected")) throw new Error("refresh failed");
        },
        openNext: async (_target, v) => {
          if (generation !== outlineGeneration.current || draftRef.current) return;
          const primaryTabs = mountedId ? ui.open_tab_page_ids : ui.open_tab_page_ids.filter((t) => t !== id);
          const isGone = (pageId: string) => deletedPages.current.has(`primary:${pageId}`);
          const clear = () => {
            draftRef.current = null;
            setDraft(null);
            setBundle(null);
            setScan(null);
          };
          try {
            if (mountedId) {
              const sharedTabs = withoutDeletedPageTab(extraTabs, target).filter(
                (t) =>
                  t.kind === "page" &&
                  t.vaultId &&
                  !deletedPages.current.has(`${t.vaultId}:${t.id}`) &&
                  outlineStateRef.current.mounts.some(
                    (m) => m.shared_vault_id === t.vaultId && m.open && m.pages.some((p) => p.id === t.id),
                  ),
              );
              const shared = sharedTabs.find((t) => t.vaultId === mountedId) ?? sharedTabs[0];
              if (shared?.vaultId) {
                await loadPage(shared.id, shared.vaultId);
                pendingActiveExtraKeyRef.current = null;
                setActiveExtraKey(shared.key);
                return;
              }
            }
            const candidates = mountedId
              ? [ui.active_tab_page_id, ...primaryTabs, vault?.default_page_id]
              : [...primaryTabs, v.default_page_id];
            const next = candidates.find((c): c is string => !!c && !isGone(c));
            if (!next) {
              clear();
              if (!mountedId) setUi((u) => ({ ...u, open_tab_page_ids: [], active_tab_page_id: null }));
              return;
            }
            await loadPage(next);
            pendingActiveExtraKeyRef.current = null;
            setActiveExtraKey(null);
            setUi((u) => {
              const rest = mountedId ? u.open_tab_page_ids : u.open_tab_page_ids.filter((t) => t !== id);
              return { ...u, open_tab_page_ids: rest.includes(next) ? rest : [...rest, next], active_tab_page_id: next };
            });
          } catch (e) {
            clear();
            throw e;
          }
        },
        error: toast,
      });
    } finally {
      deletingPage.current = null;
    }
  }, [draft, ui, vault, extraTabs, refreshPages, refreshMountsAndOutlines, loadPage, toast]);

  const extractAll = useCallback(async () => {
    if (!draft) return;
    setBusy(true);
    try {
      if (!(await flush())) return;
      const b = await backend.extractAllSecrets(draft.id, draft.vaultId);
      setBundle(b);
      setDraft(draftFrom(b, draft.vaultId));
      setScan(scanFrom(b));
      toast(`Moved to Secrets. The page now shows placeholders instead of the values.`);
      void refreshPages();
    } catch (e) {
      toast(errorText(e));
    } finally {
      setBusy(false);
    }
  }, [draft, flush, refreshPages, toast]);

  /** Move one detected secret out of the page, with the user's edits. */
  const extractOne = useCallback(
    async (c: SecretCandidate, meta?: SecretMeta) => {
      if (!draft) return;
      setBusy(true);
      try {
        if (!(await flush())) throw new Error("Save the page first — it couldn't be saved.");
        const fresh = await backend.getPage(draft.id, draft.vaultId);
        const match =
          fresh.candidates.find((x) => x.fingerprint === c.fingerprint && x.start_utf16 === c.start_utf16) ??
          fresh.candidates.find((x) => x.fingerprint === c.fingerprint);
        if (!match) throw new Error("That secret is no longer in the page.");
        const b = await backend.extractSecret(draft.id, match, meta?.label, meta, draft.vaultId);
        setBundle(b);
        setDraft(draftFrom(b, draft.vaultId));
        setScan(scanFrom(b));
        void refreshPages();
      } catch (e) {
        toast(errorText(e));
        throw e;
      } finally {
        setBusy(false);
      }
    },
    [draft, flush, refreshPages, toast],
  );

  /** Keep `bundle.page` in step after a link/secret preference changes. */
  const applyPage = useCallback((page: Page) => {
    setBundle((cur) => (cur && cur.page.id === page.id ? { ...cur, page } : cur));
    setRescan((n) => n + 1);
  }, []);

  const dismissCandidate = useCallback(
    async (c: SecretCandidate) => {
      if (!draft) return;
      try {
        applyPage(await backend.dismissSecret(draft.id, c.fingerprint));
        // Hide it straight away; the rescan confirms.
        setScan((cur) => (cur ? { ...cur, candidates: cur.candidates.filter((x) => x.fingerprint !== c.fingerprint) } : cur));
        const pageId = draft.id;
        const fp = c.fingerprint;
        toast(
          <span>
            Marked as not a secret{" "}
            <button
              className="toast-undo"
              onClick={(e) => {
                e.stopPropagation();
                backend
                  .undismissSecret(pageId, fp)
                  .then((page) => {
                    applyPage(page);
                    setToastMsg(null);
                  })
                  .catch((err) => toast(errorText(err)));
              }}
            >
              Undo
            </button>
          </span>,
        );
      } catch (e) {
        toast(errorText(e));
      }
    },
    [draft, applyPage, toast],
  );

  const setPageAutolink = useCallback(
    async (id: string, auto: boolean) => {
      try {
        applyPage(await backend.setPageNoAutolink(id, !auto));
        await refreshPages();
      } catch (e) {
        toast(errorText(e));
      }
    },
    [applyPage, refreshPages, toast],
  );

  const relinkWord = useCallback(
    async (word: string) => {
      if (!draft) return;
      try {
        applyPage(await backend.relinkWordOnPage(draft.id, word));
      } catch (e) {
        toast(errorText(e));
      }
    },
    [draft, applyPage, toast],
  );

  const unlinkWord = useCallback(
    async (word: string) => {
      if (!draft) return;
      const pid = draft.id;
      try {
        applyPage(await backend.unlinkWordOnPage(pid, word));
        toast(
          <span>
            “{word}” won’t auto-link on this page —{" "}
            <button
              className="toast-undo"
              onClick={(e) => {
                e.stopPropagation();
                backend
                  .relinkWordOnPage(pid, word)
                  .then((p) => {
                    applyPage(p);
                    setToastMsg(null);
                  })
                  .catch((err) => toast(errorText(err)));
              }}
            >
              Undo
            </button>
          </span>,
        );
      } catch (e) {
        toast(errorText(e));
      }
    },
    [draft, applyPage, toast],
  );

  const neverAutolink = useCallback(
    async (targetId: string) => {
      const name = titleCache.current[targetId] ?? "that page";
      try {
        applyPage(await backend.setPageNoAutolink(targetId, true));
        await refreshPages();
        toast(
          <span>
            “{name}” is no longer auto-linked anywhere ([[{name}]] still works) —{" "}
            <button
              className="toast-undo"
              onClick={(e) => {
                e.stopPropagation();
                void setPageAutolink(targetId, true).then(() => setToastMsg(null));
              }}
            >
              Undo
            </button>
          </span>,
        );
      } catch (e) {
        toast(errorText(e));
      }
    },
    [applyPage, refreshPages, setPageAutolink, toast],
  );

  /**
   * "Make Link": make `[start, end)` a link to a page called `title`, creating
   * that page (empty) when it doesn't exist. Plain text is left as it is and
   * becomes a live auto-link; only when the target opted out of auto-linking is
   * it wrapped in `[[…]]`.
   */
  const makeLink = useCallback(
    async (title: string, start: number, end: number, open: boolean) => {
      const d = draftRef.current;
      const name = title.replace(/\s+/g, " ").trim();
      if (!d || !name) return;
      try {
        if (!(await flush())) return;
        const pagesNow = await backend.listPages();
        const existing = pagesNow.find((p) => p.display_name.toLowerCase() === name.toLowerCase());
        const id = existing ? existing.id : await backend.openPageByName(name, true);
        if (!id) throw new Error(`Couldn't create “${name}”.`);
        const target = (await backend.getPage(id)).page;
        const key = name.toLowerCase();
        const unlinked = (await backend.getPage(d.id)).page.unlinked_words;
        if (unlinked.some((w) => w.replace(/\s+/g, " ").trim().toLowerCase() === key)) {
          applyPage(await backend.relinkWordOnPage(d.id, name));
        }
        const settings = await backend.getLinkSettings();
        if (settings.ignored_autolink_words.some((w) => w.toLowerCase() === key)) {
          setLinkSettings(await backend.setAutolinkWordIgnored(name, false));
        }
        const keys = [target.display_name, ...target.aliases].map((k) => k.replace(/\s+/g, " ").trim().toLowerCase());
        const plainAutoLinks = !target.no_autolink && keys.includes(key) && target.id !== d.id;
        if (!plainAutoLinks) {
          const body = draftRef.current?.body ?? "";
          const slice = body.slice(start, end);
          if (slice.replace(/\s+/g, " ").trim().toLowerCase() === key && !slice.startsWith("[[")) {
            editor.current?.replaceRange(start, end, slice, `[[${slice}]]`);
          }
        }
        await refreshPages();
        setRescan((n) => n + 1);
        if (open) {
          await openPage(id, { newTab: true });
        } else {
          toast(`Linked “${name}”${target.id !== d.id ? " — click to open" : ""}`);
        }
      } catch (e) {
        toast(errorText(e));
      }
    },
    [flush, applyPage, refreshPages, openPage, toast],
  );

  const neverAutolinkWord = useCallback(
    async (word: string) => {
      try {
        await backend.setAutolinkWordIgnored(word, true);
        setLinkSettings(await backend.getLinkSettings());
        setRescan((n) => n + 1);
        toast(
          <span>
            “{word}” is no longer auto-linked anywhere ([[{word}]] still works) —{" "}
            <button
              className="toast-undo"
              onClick={(e) => {
                e.stopPropagation();
                backend
                  .setAutolinkWordIgnored(word, false)
                  .then((ls) => {
                    setLinkSettings(ls);
                    setRescan((n) => n + 1);
                    setToastMsg(null);
                  })
                  .catch((err) => toast(errorText(err)));
              }}
            >
              Undo
            </button>
          </span>,
        );
      } catch (e) {
        toast(errorText(e));
      }
    },
    [toast],
  );

  /** Open the drawer's Move form for what is highlighted in the editor. */
  const pickSelection = useCallback(
    (sel?: EditorSelection | null) => {
      const s2 = sel ?? editor.current?.selectionInfo() ?? null;
      if (!s2) {
        toast("Highlight some text in the page first.");
        return;
      }
      setDrawer(true);
      setMoveSelection({ ...s2 });
    },
    [toast],
  );

  /** Swap `[start, end)` of the editor for a secret placeholder (only if the text is unchanged). */
  const replaceInEditor = useCallback(
    (start: number, end: number, expected: string, placeholder: string) => {
      setPreview(false);
      requestAnimationFrame(() => {
        if (!editor.current?.replaceRange(start, end, expected, placeholder)) {
          // The text moved on: still link the secret, at the end of the page.
          editor.current?.insertReference(placeholder);
          toast("The text changed, so the secret's reference was added at the end of the page instead.");
        }
      });
    },
    [toast],
  );

  const reloadBundle = useCallback(async () => {
    if (!draft) return;
    await flush();
    try {
      const b = await backend.getPage(draft.id, draft.vaultId);
      const current = draftRef.current;
      if (!current || current.id !== draft.id || current.vaultId !== draft.vaultId) return;
      setBundle(b);
      void refreshPages();
      if (draft.vaultId) void refreshMountsAndOutlines();
    } catch (e) {
      toast(errorText(e));
    }
  }, [draft, flush, refreshPages, refreshMountsAndOutlines, toast]);

  /** Text waiting to go into the editor once it is showing again (after Preview). */
  const pendingInsert = useRef<string[]>([]);
  const insert = useCallback(
    (text: string) => {
      setPreview(false);
      requestAnimationFrame(() => {
        if (editor.current) editor.current.insertReference(text);
        // Preview hides the editor, so it may not be mounted yet: insert once it is.
        else pendingInsert.current.push(text);
      });
    },
    [],
  );
  useEffect(() => {
    if (preview || pendingInsert.current.length === 0 || !editor.current) return;
    const texts = pendingInsert.current;
    pendingInsert.current = [];
    for (const t of texts) editor.current.insertReference(t);
  });

  /**
   * "Paste as Secret": the selection (or the clipboard) becomes a new secret on
   * this page, linked by a chip where the cursor is.
   */
  const startQuickSecret = useCallback(async () => {
    const d = draftRef.current;
    if (!d) {
      toast("Open a page first — a secret is always linked from a page.");
      return;
    }
    const body = d.body;
    const c = editor.current?.caret() ?? { text: "", start: body.length, end: body.length };
    let start = c.start;
    let end = c.end;
    let value = "";
    let label = "";
    let username = "";
    let source: QuickSecretRequest["source"] = "selection";
    const sel = body.slice(start, end);
    if (/\[\[secret:/.test(sel)) {
      toast("The selection already holds a secret.");
      return;
    }
    if (sel.trim()) {
      // Trim the selection to its text.
      start += sel.length - sel.trimStart().length;
      end -= sel.length - sel.trimEnd().length;
      value = body.slice(start, end);
      if (/\s/.test(value)) {
        // Several words or lines: the whole selection stays the secret. The
        // detector only suggests a label and username; it never narrows the value.
        try {
          const s = await backend.suggestSecretFromSelection(body.slice(start, end));
          if (s.label && s.label !== "Secret" && s.label !== "Password") label = s.label;
          username = s.username ?? "";
        } catch {
          // Keep the whole selection without suggestions.
        }
      }
    } else {
      start = end = c.end;
      source = "clipboard";
      try {
        value = await backend.readClipboardText();
      } catch {
        try {
          value = await navigator.clipboard.readText();
        } catch {
          value = "";
        }
      }
      value = value.trim();
      if (!value || value.length > 4000) {
        value = "";
        source = "none";
      }
    }
    if (!label) label = headingAbove(body, start) ?? d.title.trim();
    if (!username) username = userBefore(body, start);
    setQuickSecret({ pageId: d.id, vaultId: d.vaultId, start, end, expected: body.slice(start, end), value, label: label || "Secret", username, source });
  }, [toast]);

  const quickSecretSaved = useCallback(
    (created: SecretView) => {
      const req = quickSecret;
      setQuickSecret(null);
      if (!req) return;
      const ref = `[[secret:${created.id}|${created.label}]]`;
      setPreview(false);
      requestAnimationFrame(() => {
        const ed = editor.current;
        if (!ed?.replaceRange(req.start, req.end, req.expected, ref)) {
          // The text moved on: still link the secret, at the end of the page.
          ed?.insertReference(ref);
          toast("The page changed, so the secret's chip was added at the end of the page instead.");
        }
        void reloadBundle();
      });
      if (drawer) openSecret(created.id);
      toast(`Saved “${created.label}” to this page’s Secrets.`);
    },
    [quickSecret, drawer, openSecret, reloadBundle, toast],
  );

  /** Videos over 20 MB waiting for the "add as link" dialog (shown one at a time). */
  const [bigVideos, setBigVideos] = useState<{ pageId: string; filename: string; size: number; outline?: { target: OutlineDropTarget; title: string } }[]>([]);

  /**
   * Adds files to the open page (pasted, dropped or picked):
   * pictures are shrunk first, videos over 20 MB are offered as a link instead.
   */
  const addFiles = useCallback(
    async (files: IncomingFile[]) => {
      const page = draftRef.current;
      if (!page) return;
      const notes: string[] = [];
      const tooBig: { pageId: string; filename: string; size: number }[] = [];
      for (const f of files) {
        try {
          let name = f.name;
          let mime = f.mime;
          let size = f.size;
          let blob: Blob | null = f.blob ?? null;
          if (f.path !== undefined) {
            const src = await backend.readAttachmentSource(f.path);
            name = src.filename;
            mime = src.mime_type;
            size = src.size;
            blob = src.data_b64 === null ? null : base64ToBlob(src.data_b64, mime);
          }
          // Pasted screenshots arrive as "image.png"; give them a unique name.
          if (!name || (name === "image.png" && f.path === undefined)) {
            name = "pasted-" + new Date().toISOString().replace(/[:.]/g, "-") + "." + (mime.split("/")[1] || "bin").replace("jpeg", "jpg");
          }
          const kind = fileKind(name, mime);
          if (kind === "video" && videoTooLarge(size)) {
            tooBig.push({ pageId: page.id, filename: name, size });
            continue;
          }
          if (!blob) {
            toast("“" + name + "” is larger than 20 MB, so it can’t be stored in the vault.");
            continue;
          }
          let filename = name;
          let data = blob;
          if (kind === "image") {
            const pic = await preparePicture(blob, name);
            filename = pic.filename;
            data = pic.blob;
            if (pic.shrunk) notes.push("Shrunk “" + name + "” from " + formatSize(pic.originalSize) + " to " + formatSize(data.size) + ".");
          }
          const a = await backend.addAttachmentBytes(page.id, filename, await fileToBase64(data), page.vaultId);
          insert(a.mime_type.startsWith("image/") ? "![" + a.filename + "](attachment:" + a.id + ")" : "[" + a.filename + "](attachment:" + a.id + ")");
        } catch (e) {
          toast(errorText(e));
        }
      }
      if (notes.length > 0) toast(notes.join(" "));
      if (tooBig.length > 0) setBigVideos((q) => [...q, ...tooBig]);
      void reloadBundle();
    },
    [insert, reloadBundle, toast],
  );

  const attachFiles = useCallback(
    async (files: File[]) => {
      await addFiles(files.map((f) => ({ name: f.name, mime: f.type, size: f.size, blob: f })));
    },
    [addFiles],
  );

  const attachPaths = useCallback(
    async (paths: string[]) => {
      await addFiles(paths.map((path) => ({ name: "", mime: "", size: 0, path })));
    },
    [addFiles],
  );

  const attachFromDisk = useCallback(async () => {
    if (!draftRef.current) return;
    const picked = await open({ multiple: false, directory: false });
    if (typeof picked !== "string") return;
    await attachPaths([picked]);
  }, [attachPaths]);

  const outlineDropQueue = useRef(createDropQueue());

  const guardOutlineDrop = (target: OutlineDropTarget) => {
    if (outlineGeneration.current !== target.generation) {
      throw new Error("The vault was closed, so the file wasn’t added.");
    }
  };

  /** Add a link at the end of the outline's page without losing the open editor's text. */
  const appendOutlineLink = async (page: OutlineDropPage, target: OutlineDropTarget, link: string) => {
    const matches = (d: Draft | null): d is Draft =>
      !!d && d.id === page.id && (d.vaultId || undefined) === (target.vaultId || undefined);
    for (let wait = 0; ; wait++) {
      guardOutlineDrop(target);
      if (wait >= 10) throw new Error("The wiki page is busy, so the file wasn’t added.");
      while (saving.current) await saving.current;
      guardOutlineDrop(target);
      const deleting = deletingPage.current;
      if (deleting && deleting.id === page.id && (deleting.vaultId || undefined) === (target.vaultId || undefined)) {
        throw new Error("The wiki page is being deleted, so the file wasn’t added.");
      }
      const d = draftRef.current;
      if (matches(d) && isDirty(d)) {
        if (!(await flush())) throw new Error("Couldn’t save the wiki page, so the file wasn’t added.");
        continue;
      }
      break;
    }

    const initial = draftRef.current;
    const job = (async () => {
      for (let attempt = 0; attempt < 3; attempt++) {
        guardOutlineDrop(target);
        const fresh = await backend.getPage(page.id, target.storageVaultId);
        guardOutlineDrop(target);
        const saved = await backend.savePage(
          {
            id: fresh.page.id,
            display_name: fresh.page.display_name,
            body_md: appendAttachmentLink(fresh.page.body_md, link),
            aliases: fresh.page.aliases,
            categories: fresh.page.categories,
            expected_rev: fresh.rev,
          },
          target.storageVaultId,
        );
        guardOutlineDrop(target);
        if (saved.conflict_copy) {
          if (saved.page.id !== page.id) {
            throw new AttachmentKeptElsewhere("The wiki page was deleted. The file link was kept in “" + saved.conflict_copy.display_name + "”.");
          }
          // This copy was made only by our append. Remove it and append to the latest page.
          await backend.deletePage(saved.conflict_copy.id, target.storageVaultId);
          continue;
        }
        outlineLinkWrites.current++;
        const cur = draftRef.current;
        if (matches(cur)) {
          let next: Draft;
          const stored = draftFrom(saved, cur.vaultId);
          const unchanged =
            matches(initial) &&
            cur.title === initial.title &&
            cur.body === initial.body &&
            cur.aliases === initial.aliases &&
            cur.categories === initial.categories;
          if (cur.rev === saved.rev && !isDirty(cur)) {
            next = stored;
          } else if (unchanged && !isDirty(cur)) {
            next = stored;
          } else if (cur.body === saved.page.body_md && !isDirty(cur)) {
            next = stored;
          } else {
            next = { ...cur, body: appendAttachmentLink(cur.body, link), saved: stored.saved, rev: saved.rev };
          }
          draftRef.current = next;
          setDraft((state) => (matches(state) ? next : state));
          setBundle((b) => (b && b.page.id === page.id ? saved : b));
          setScan(scanFrom(saved));
        }
        return;
      }
      throw new Error("The wiki page kept changing, so the file wasn’t added.");
    })();
    const lock: Promise<boolean> = job.then(
      () => true,
      () => true,
    );
    saving.current = lock;
    try {
      await job;
    } finally {
      if (saving.current === lock) saving.current = null;
    }
  };

  const showOutlineDropToast = (page: OutlineDropPage, target: OutlineDropTarget, message: string) => {
    toast(
      <span>
        {message}{" "}
        <button
          className="toast-undo"
          onClick={(e) => {
            e.stopPropagation();
            setToastMsg(null);
            if (outlineGeneration.current !== target.generation) return;
            if (target.vaultId) void openMountedPageRef.current?.(page.id, target.vaultId);
            else void openPageRef.current(page.id, { newTab: true });
          }}
        >
          Open page
        </button>
      </span>,
    );
  };

  const refreshOutlineDrop = (target: OutlineDropTarget) => {
    if (outlineGeneration.current !== target.generation) return;
    if (target.vaultId) void refreshMountsAndOutlines();
    else void refreshPages().catch((e) => toast(errorText(e)));
  };

  const dropOnOutline = (target: OutlineDropTarget, files: IncomingFile[]) => {
    const finish = target.nodeId
      ? beginOutlineItemDrop({ outlineId: target.outlineId, vaultId: target.vaultId, nodeId: target.nodeId })
      : () => {};
    return outlineDropQueue.current(async () => {
      try {
        const guard = () => guardOutlineDrop(target);
        guard();
        const result = await dropFilesOnOutline(
          {
            listOutlines: backend.listOutlines,
            listPages: backend.listPages,
            createPage: backend.createPage,
            linkOutlinePage: (t, pageId) =>
              backend.setOutlinePage({ vaultId: t.storageVaultId, outlineId: t.outlineId, pageId }, t.vaultId),
            readAttachmentSource: backend.readAttachmentSource,
            decode: base64ToBlob,
            encode: fileToBase64,
            preparePicture,
            addAttachmentBytes: backend.addAttachmentBytes,
            deleteAttachment: backend.deleteAttachment,
            appendLink: appendOutlineLink,
            linkToItem: async (item, attachment) => {
              guard();
              await linkOutlineItemAttachment(
                { outlineId: item.outlineId, vaultId: item.vaultId, nodeId: item.nodeId },
                () => backend.addOutlineAttachmentLink(
                  {
                    vaultId: item.storageVaultId,
                    outlineId: item.outlineId,
                    id: item.nodeId,
                    link: { label: attachment.filename, target: "attachment:" + attachment.id },
                  },
                  item.vaultId,
                ),
              );
            },
            guard,
            errorText,
          },
          target,
          files,
        );
        guard();
        refreshOutlineDrop(target);
        if (result.bigVideos.length > 0) {
          const videos = result.bigVideos.map((v) => ({
            pageId: result.page?.id ?? "",
            ...v,
            outline: { target, title: result.title },
          }));
          setBigVideos((q) => [...q, ...videos]);
        }
        if (result.page && result.added.length > 0) {
          const what = result.added.length === 1 ? "“" + result.added[0] + "”" : result.added.length + " files";
          const message = target.nodeId
            ? "Added " + what + " to the outline item. The file is also on the " + (result.created ? "new " : "") + "wiki page “" + result.page.title + "”."
            : "Added " + what + " to the " + (result.created ? "new " : "") + "wiki page “" + result.page.title + "”.";
          showOutlineDropToast(result.page, target, [message, ...result.notes, ...result.errors].join(" "));
        } else if (result.errors.length > 0) {
          toast(result.errors.join(" "));
        }
      } catch (e) {
        if (outlineGeneration.current === target.generation) {
          refreshOutlineDrop(target);
          toast(errorText(e));
        }
      } finally {
        finish();
      }
    });
  };

  const addOutlineVideoLink = (outline: { target: OutlineDropTarget; title: string }, pageId: string, link: string, video: { label: string; target: string }) =>
    outlineDropQueue.current(async () => {
      const { target } = outline;
      try {
        const guard = () => guardOutlineDrop(target);
        guard();
        let page: OutlineDropPage;
        let created = false;
        if (pageId) {
          const b = await backend.getPage(pageId, target.storageVaultId);
          guard();
          page = { id: b.page.id, title: b.page.display_name };
        } else {
          const dropBackend: OutlineDropBackend = {
            listOutlines: backend.listOutlines,
            listPages: backend.listPages,
            createPage: backend.createPage,
            linkOutlinePage: (t, id) =>
              backend.setOutlinePage({ vaultId: t.storageVaultId, outlineId: t.outlineId, pageId: id }, t.vaultId),
          };
          const resolved = await resolveOutlinePage(dropBackend, target, guard);
          page = resolved.page;
          created = resolved.created;
        }
        await appendOutlineLink(page, target, link);
        guard();
        if (target.nodeId) {
          const nodeId = target.nodeId;
          try {
            await linkOutlineItemAttachment(
              { outlineId: target.outlineId, vaultId: target.vaultId, nodeId },
              () => backend.addOutlineAttachmentLink(
                { vaultId: target.storageVaultId, outlineId: target.outlineId, id: nodeId, link: video },
                target.vaultId,
              ),
            );
          } catch (e) {
            guard();
            refreshOutlineDrop(target);
            showOutlineDropToast(page, target, "Added the video link to the wiki page “" + page.title + "”, but not to the outline item. " + errorText(e));
            return;
          }
          guard();
          refreshOutlineDrop(target);
          showOutlineDropToast(page, target, "Added the video link to the outline item and the wiki page “" + page.title + "”.");
          return;
        }
        refreshOutlineDrop(target);
        showOutlineDropToast(page, target, "Added the video link to the " + (created ? "new " : "") + "wiki page “" + page.title + "”.");
      } catch (e) {
        if (outlineGeneration.current === target.generation) {
          refreshOutlineDrop(target);
          toast(errorText(e));
        }
      }
    });

  const pickingOutlineImage = useRef(false);
  const pickOutlineImage = async (nodeId: string) => {
    if (!vault || !activeExtraTab || activeExtraTab.kind !== "outline" || pickingOutlineImage.current) return;
    pickingOutlineImage.current = true;
    const target = {
      outlineId: activeExtraTab.id,
      vaultId: activeExtraTab.vaultId,
      storageVaultId: activeExtraTab.vaultId ?? vault.vault_id,
      generation: outlineGeneration.current,
      nodeId,
    };
    try {
      await pickImageForOutline(target, {
        open: () => open({
          multiple: false,
          directory: false,
          pickerMode: "image",
          filters: [{ name: "Images", extensions: ["png", "jpg", "jpeg", "gif", "webp", "bmp", "heic", "heif", "tif", "tiff", "svg"] }],
        }),
        guard: () => guardOutlineDrop(target),
        attach: dropOnOutline,
        onError: (e) => {
          if (outlineGeneration.current === target.generation) toast(errorText(e));
        },
      });
    } finally {
      pickingOutlineImage.current = false;
    }
  };

  const outlineDropRef = useRef<(key: string, files: IncomingFile[], nodeId?: string) => Promise<void> | void>(() => undefined);
  outlineDropRef.current = (key, files, nodeId) => {
    if (!vault || !activeExtraTab || activeExtraTab.kind !== "outline" || activeExtraTab.key !== key) return;
    return dropOnOutline(
      {
        outlineId: activeExtraTab.id,
        vaultId: activeExtraTab.vaultId,
        storageVaultId: activeExtraTab.vaultId ?? vault.vault_id,
        generation: outlineGeneration.current,
        ...(nodeId ? { nodeId } : {}),
      },
      files,
    );
  };
  // Files dropped onto the window arrive as paths from Tauri on desktop (the
  // web view's own drop event doesn't fire there). Only drops over a page or an outline count.
  const attachPathsRef = useRef(attachPaths);
  attachPathsRef.current = attachPaths;
  const lastHtmlDrop = useRef(0);
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let disposed = false;
    getCurrentWebview()
      .onDragDropEvent((event) => {
        if (event.payload.type !== "drop" || event.payload.paths.length === 0) return;
        if (Date.now() - lastHtmlDrop.current < 1500) return;
        const ratio = window.devicePixelRatio || 1;
        const el = document.elementFromPoint(event.payload.position.x / ratio, event.payload.position.y / ratio);
        const dropTarget = fileDropTarget(el);
        if (!dropTarget) return;
        if (dropTarget.kind === "outline") {
          void outlineDropRef.current(dropTarget.key, event.payload.paths.map((path) => ({ name: "", mime: "", size: 0, path })), dropTarget.nodeId);
          return;
        }
        void attachPathsRef.current(event.payload.paths);
      })
      .then((u) => {
        if (disposed) u();
        else unlisten = u;
      })
      .catch(() => undefined);
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  // Web-view drops (when Tauri doesn't deliver the files itself).
  useEffect(() => {
    const over = (e: DragEvent) => {
      if (!Array.from(e.dataTransfer?.types ?? []).includes("Files")) return;
      const el = e.target instanceof Element ? e.target : null;
      if (fileDropTarget(el)?.kind === "outline") e.preventDefault();
    };
    const drop = (e: DragEvent) => {
      const el = e.target instanceof Element ? e.target : null;
      const dropTarget = fileDropTarget(el);
      if (dropTarget?.kind !== "outline") return;
      const files = Array.from(e.dataTransfer?.files ?? []);
      if (files.length === 0) return;
      e.preventDefault();
      lastHtmlDrop.current = Date.now();
      void outlineDropRef.current(dropTarget.key, files.map((f) => ({ name: f.name, mime: f.type, size: f.size, blob: f })), dropTarget.nodeId);
    };
    window.addEventListener("dragover", over);
    window.addEventListener("drop", drop);
    return () => {
      window.removeEventListener("dragover", over);
      window.removeEventListener("drop", drop);
    };
  }, []);

  const onEditorDropFiles = useCallback(
    (files: File[]) => {
      lastHtmlDrop.current = Date.now();
      void attachFiles(files);
    },
    [attachFiles],
  );

  /**
   * A secret was saved under a new label. The page text holds the label inside
   * each `[[secret:<id>|label]]` reference, so rewrite those too (the editor and
   * preview pills already follow the live label). Goes through the editor's
   * undo-able text path when it is showing, else straight into the draft;
   * either way the page becomes dirty and autosaves.
   */
  const secretRenamed = useCallback(
    async (id: string, label: string) => {
      await reloadBundle();
      const d = draftRef.current;
      if (!d) return;
      const next = relabelSecretRefs(d.body, id, label);
      if (next === null) return;
      let from = 0;
      const max = Math.min(d.body.length, next.length);
      while (from < max && d.body.charCodeAt(from) === next.charCodeAt(from)) from += 1;
      let tail = 0;
      while (tail < max - from && d.body.charCodeAt(d.body.length - 1 - tail) === next.charCodeAt(next.length - 1 - tail)) tail += 1;
      const to = d.body.length - tail;
      const ok = editor.current?.replaceRange(from, to, d.body.slice(from, to), next.slice(from, next.length - tail)) ?? false;
      if (!ok) setDraft((cur) => (cur && cur.id === d.id ? { ...cur, body: next } : cur));
    },
    [reloadBundle],
  );

  const saveAttachmentAs = useCallback(
    async (id: string) => {
      const info = bundle?.attachments.find((a) => a.id === id);
      const dest = await save({ defaultPath: info?.filename ?? "attachment" });
      if (!dest) return;
      backend
        .exportAttachment(id, dest)
        .then(() => toast("Attachment saved."))
        .catch((e) => toast(errorText(e)));
    },
    [bundle, toast],
  );

  const updateUi = useCallback((u: UiState) => {
    setUi(u);
    backend.setUiState(u).catch(() => {});
  }, []);

  // ---------------------------------------------------------------- keyboard

  useEffect(() => {
    if (!vault) return;
    const onKey = (e: KeyboardEvent) => {
      if (isPromptDialogOpen()) return;
      // Handled separately below; do not treat it as the Save shortcut.
      if (!phone && isSidebarShortcut(e)) return;
      // Alt+Left / Alt+Right = Back / Forward. On macOS ⌥← → move by word while typing, so
      // there they only apply outside text fields (use ⌘[ / ⌘] while editing).
      if (e.altKey && !e.metaKey && !e.ctrlKey && !e.shiftKey && (e.key === "ArrowLeft" || e.key === "ArrowRight")) {
        const t = e.target as HTMLElement | null;
        const typing = !!t && (t.tagName === "TEXTAREA" || t.tagName === "INPUT");
        if (!isMac || !typing) {
          e.preventDefault();
          void (e.key === "ArrowLeft" ? goBack() : goForward());
        }
        return;
      }
      if (!hasMod(e)) return;
      const k = e.key.toLowerCase();
      // ⌃⌘J (macOS) / Ctrl+Alt+J: new page named for today.
      if (e.code === "KeyJ" && (isMac ? e.ctrlKey && e.metaKey : e.ctrlKey && e.altKey)) {
        e.preventDefault();
        newDatePage();
      } else if (k === "h" && e.shiftKey) {
        e.preventDefault();
        goHome();
      } else if (k === "w" && !e.shiftKey && !e.altKey) {
        e.preventDefault();
        // Closing an outline view must not close the hidden wiki page underneath it.
        if (activeExtraKey && isOutlineTabId(activeExtraKey)) {
          void returnToWiki();
          return;
        }
        const id = draftRef.current?.id;
        if (id) void closeTab(id);
      } else if (k === "k") {
        e.preventDefault();
        setSwitcher(true);
      } else if (k === "s" && e.shiftKey && !e.altKey) {
        // ⌘⇧S / Ctrl+Shift+S: Paste as Secret.
        e.preventDefault();
        void startQuickSecret();
      } else if (k === "s") {
        e.preventDefault();
        void flush();
      } else if (k === "n" && !e.shiftKey) {
        e.preventDefault();
        void newPage();
      } else if (k === "e") {
        e.preventDefault();
        setPreview((p) => !p);
      } else if (k === "[") {
        e.preventDefault();
        void goBack();
      } else if (k === "]") {
        e.preventDefault();
        void goForward();
      } else if (k === "l" && e.shiftKey) {
        e.preventDefault();
        void lock();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [vault, phone, flush, newPage, newDatePage, closeTab, goHome, goBack, goForward, lock, startQuickSecret, activeExtraKey, returnToWiki]);

  // Desktop sidebar: keyboard shortcut and native View menu share one toggle.
  const unlockedForSidebar = !!vault;
  const sidebarShortcutLast = useRef<{ source: "keyboard" | "menu"; at: number } | null>(null);
  useEffect(() => {
    if (!unlockedForSidebar || phone) return;
    let alive = true;
    let unlisten: (() => void) | undefined;
    const toggle = (source: "keyboard" | "menu") => {
      if (isPromptDialogOpen() || document.querySelector('[aria-modal="true"]')) return;
      const now = Date.now();
      const last = sidebarShortcutLast.current;
      // Some platforms deliver one keypress both to the web view and to the native menu.
      if (last && last.source !== source && now - last.at < 300) {
        sidebarShortcutLast.current = null;
        return;
      }
      sidebarShortcutLast.current = { source, at: now };
      setSidebar((cur) => (cur ? null : "pages"));
    };
    const onKey = (e: KeyboardEvent) => {
      if (!isSidebarShortcut(e)) return;
      e.preventDefault();
      if (!e.repeat) toggle("keyboard");
    };
    window.addEventListener("keydown", onKey, true);
    void listen("toggle-sidebar", () => toggle("menu"))
      .then((fn) => {
        if (alive) unlisten = fn;
        else fn();
      })
      .catch(() => {});
    return () => {
      alive = false;
      window.removeEventListener("keydown", onKey, true);
      unlisten?.();
    };
  }, [unlockedForSidebar, phone]);

  const sidebarOpen = sidebar !== null;
  useEffect(() => {
    if (mobileApp || mobileUserAgent) return;
    void backend.updateSidebarMenu(sidebarOpen, unlockedForSidebar && !phone).catch(() => {});
  }, [mobileApp, sidebarOpen, unlockedForSidebar, phone]);

  useEffect(() => {
    if (!vault) return;
    let alive = true;
    let unlistenUpdate: (() => void) | undefined;
    let unlistenWiped: (() => void) | undefined;
    let unlistenReconciled: (() => void) | undefined;
    listen<MountedVaultUpdateEvent>("mounted-vault-updated", (ev) => {
      if (!alive) return;
      void refreshMountsAndOutlines();
      setOutlineRefreshTick((n) => n + 1);
      const d = draftRef.current;
      if (d && d.vaultId === ev.payload.vault_id && !isDirty(d)) {
        void loadPage(d.id, d.vaultId).catch(() => {});
      }
      if (ev.payload.rejected > 0) {
        setSync("error");
        setSyncTitle(syncIncompleteText(ev.payload.rejected));
        toast(syncIncompleteText(ev.payload.rejected));
      } else if (ev.payload.conflict_copies > 0) {
        toast(`Sync kept both versions of ${ev.payload.conflict_copies} edited item(s) — look for “(Conflict …)” pages.`);
      }
    })
      .then((fn) => {
        if (alive) unlistenUpdate = fn;
        else fn();
      })
      .catch(() => {});

    listen<MountedVaultWipedEvent>("mounted-vault-wiped", (ev) => {
      if (!alive) return;
      const wipedId = ev.payload.vault_id;
      setExtraTabs((prev) => prev.filter((t) => t.vaultId !== wipedId));
      setActiveExtraKey((prev) => {
        if (!prev) return prev;
        const belongs = prev.includes(`:${wipedId}:`);
        return belongs ? null : prev;
      });
      if (draftRef.current?.vaultId === wipedId) {
        const fallback = ui.active_tab_page_id ?? vault.default_page_id;
        if (fallback) void loadPage(fallback).catch(() => {});
      }
      void refreshMountsAndOutlines();
      setOutlineRefreshTick((n) => n + 1);
      toast(
        ev.payload.reason === "vault_wiped"
          ? `The owner wiped the mounted shared vault “${ev.payload.vault_name}”, so it was removed from this device.`
          : `Your access to the mounted shared vault “${ev.payload.vault_name}” was revoked, so it was removed from this device.`,
      );
    })
      .then((fn) => {
        if (alive) unlistenWiped = fn;
        else fn();
      })
      .catch(() => {});

    listen<MountsReconciledEvent>("mounts-reconciled", (ev) => {
      if (!alive) return;
      const closedIds = ev.payload.closed;
      if (closedIds.length > 0) {
        const closedSet = new Set(closedIds);
        setExtraTabs((prev) => prev.filter((t) => !t.vaultId || !closedSet.has(t.vaultId)));
        setActiveExtraKey((prev) => {
          if (!prev) return prev;
          for (const cid of closedIds) {
            if (prev.includes(`:${cid}:`)) return null;
          }
          return prev;
        });
        if (draftRef.current?.vaultId && closedSet.has(draftRef.current.vaultId)) {
          const fallback = ui.active_tab_page_id ?? vault.default_page_id;
          if (fallback) void loadPage(fallback).catch(() => {});
        }
      }
      void refreshMountsAndOutlines();
      setOutlineRefreshTick((n) => n + 1);
    })
      .then((fn) => {
        if (alive) unlistenReconciled = fn;
        else fn();
      })
      .catch(() => {});

    return () => {
      alive = false;
      unlistenUpdate?.();
      unlistenWiped?.();
      unlistenReconciled?.();
    };
  }, [vault, ui.active_tab_page_id, loadPage, refreshMountsAndOutlines, toast]);

  // One-way [[ autocomplete suggestions:
  // - Primary vault pages see primary pages, primary outlines, and mounted vault pages/outlines (Prefix:Title).
  // - Mounted shared vault pages ONLY see items in that same mounted shared vault (never primary titles!).
  const linkSuggestions = useMemo<WikiLinkSuggestion[]>(() => {
    const curVaultId = draft?.vaultId;
    if (curVaultId) {
      const mv = mountedVaults.find((m) => m.shared_vault_id === curVaultId);
      if (!mv) return [];
      return [
        ...mv.outlines.map((o) => ({
          group: `Shared · ${mv.display_name}`,
          label: o.title,
          insert: o.title,
          kind: "outline" as const,
        })),
        ...mv.pages.map((pg) => ({
          group: `Shared · ${mv.display_name}`,
          label: pg.display_name,
          insert: pg.display_name,
          kind: "page" as const,
        })),
      ];
    }
    const out: WikiLinkSuggestion[] = [
      ...primaryOutlines.map((o) => ({
        group: vault?.name ?? "Primary",
        label: o.title,
        insert: o.title,
        kind: "outline" as const,
      })),
      ...pages.map((pg) => ({
        group: vault?.name ?? "Primary",
        label: pg.display_name,
        insert: pg.display_name,
        kind: "page" as const,
      })),
    ];
    for (const mv of mountedVaults) {
      if (!mv.open) continue;
      for (const o of mv.outlines) {
        out.push({
          group: `Shared · ${mv.display_name}`,
          label: `${mv.link_prefix}:${o.title}`,
          insert: `${mv.link_prefix}:${o.title}`,
          kind: "outline",
        });
      }
      for (const pg of mv.pages) {
        out.push({
          group: `Shared · ${mv.display_name}`,
          label: `${mv.link_prefix}:${pg.display_name}`,
          insert: `${mv.link_prefix}:${pg.display_name}`,
          kind: "page",
        });
      }
    }
    return out;
  }, [draft?.vaultId, mountedVaults, pages, primaryOutlines, vault?.name]);

  const rawLinks = useMemo(
    () => (!scanForPage || !scan || !draft ? [] : scanValid ? scan.links : carryLinks(scan.body, draft.body, scan.links)),
    [scanForPage, scan, scanValid, draft?.body],
  );
  const links = useMemo(
    () => resolveOutlineLinks(rawLinks, draft?.vaultId, primaryOutlines, mountedVaults),
    [rawLinks, draft?.vaultId, primaryOutlines, mountedVaults],
  );

  const changedOutlines = useMemo(() => {
    const set = new Set<string>();
    const activeKey = activeExtraKey && activeExtraKey.startsWith("outline:") ? activeExtraKey : null;
    for (const o of primaryOutlines) {
      const key = `outline:primary:${o.id}`;
      if (key !== activeKey && outlineChangedSinceSeen(o, undefined)) set.add(key);
    }
    for (const mv of mountedVaults) {
      for (const o of mv.outlines ?? []) {
        const key = `outline:${mv.shared_vault_id}:${o.id}`;
        if (key !== activeKey && outlineChangedSinceSeen(o, mv.shared_vault_id)) set.add(key);
      }
    }
    return set;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [primaryOutlines, mountedVaults, activeExtraKey, outlineSeenTick]);

  const changedOutlineIds = useMemo(() => {
    const set = new Set<string>();
    for (const key of changedOutlines) set.add(key.slice(key.lastIndexOf(":") + 1));
    return set;
  }, [changedOutlines]);

  // Opening an outline marks it seen on this device, and keeps it seen while it stays open.
  useEffect(() => {
    const openTab = activeExtraKey ? extraTabs.find((t) => t.key === activeExtraKey) : undefined;
    if (!openTab || openTab.kind !== "outline") {
      try {
        for (let i = sessionStorage.length - 1; i >= 0; i--) {
          const k = sessionStorage.key(i);
          if (k && k.startsWith("rvw.outlineVisit.")) sessionStorage.removeItem(k);
        }
      } catch {
        // ignore
      }
      setOutlineVisitBaseline(null);
      return;
    }
    // Read the last-looked point now, before this visit marks the outline seen.
    // (A state updater would run later, after the mark below.)
    const visitKey = `rvw.outlineVisit.${openTab.key}`;
    let visitAt: number | null | undefined;
    let visitStored = false;
    try {
      const stored = sessionStorage.getItem(visitKey);
      if (stored != null) {
        visitStored = true;
        visitAt = stored === "null" ? null : Number(stored);
      }
    } catch {
      // ignore
    }
    if (!visitStored) {
      visitAt = readOutlineSeen(openTab.vaultId, openTab.id);
      try {
        for (let i = sessionStorage.length - 1; i >= 0; i--) {
          const k = sessionStorage.key(i);
          if (k && k.startsWith("rvw.outlineVisit.") && k !== visitKey) sessionStorage.removeItem(k);
        }
        sessionStorage.setItem(visitKey, visitAt == null ? "null" : String(visitAt));
      } catch {
        // ignore
      }
    }
    const baselineAt = visitAt ?? null;
    setOutlineVisitBaseline((prev) =>
      prev && prev.key === openTab.key && prev.at === baselineAt ? prev : { key: openTab.key, at: baselineAt }
    );
    const list = openTab.vaultId
      ? mountedVaults.find((m) => m.shared_vault_id === openTab.vaultId)?.outlines
      : primaryOutlines;
    const summary = list?.find((o) => o.id === openTab.id);
    if (!summary) return;
    markOutlineSeen(openTab.vaultId, summary.id, seenPointFor(summary));
    setOutlineSeenTick((n) => n + 1);
  }, [activeExtraKey, extraTabs, primaryOutlines, mountedVaults]);

  // Record the initial order and append newly seen outlines, so editing an
  // outline never moves it and new outlines stay at the end.
  useEffect(() => {
    if (!vault) return;
    const groups: [string | undefined, OutlineSummary[]][] = [
      [vault?.vault_id, primaryOutlines ?? []],
      ...(mountedVaults ?? []).map((mv): [string | undefined, OutlineSummary[]] => [mv.shared_vault_id, mv.outlines ?? []]),
    ];
    for (const [vaultId, outlines] of groups) {
      if (!outlines.length) continue;
      const byId = new Map(outlines.map((o) => [o.id, o]));
      const key = outlineOrderKey(vaultId);
      rememberOrder(key, orderIds(outlines.map((o) => o.id), readOrder(key), (id) => byId.get(id)?.created_at));
    }
  }, [vault, primaryOutlines, mountedVaults]);

  // ---------------------------------------------------------------- render

  if (!vault) {
    return (
      <>
        <LockScreen preselect={lastPath} onUnlocked={(v, s) => void onUnlocked(v, s)} update={lockUpdate} />
        {!mobileApp && <UpdateDialog updater={updater} />}
      </>
    );
  }

  const activeExtraTab = activeExtraKey
    ? extraTabs.find((t) => t.key === activeExtraKey) ?? null
    : null;
  const tabs = [
    ...ui.open_tab_page_ids.map((id) => ({
      id,
      title: !draft?.vaultId && id === draft?.id ? draft.title || "Untitled" : (titleCache.current[id] ?? "…"),
      dirty: !draft?.vaultId && id === draft?.id && isDirty(draft),
      shared: false,
      kind: "page" as const,
    })),
    ...extraTabs.map((t) => {
      const outline = t.kind === "outline"
        ? (t.vaultId ? mountedVaults.find((m) => m.shared_vault_id === t.vaultId)?.outlines : primaryOutlines)?.find((o) => o.id === t.id)
        : undefined;
      return {
        id: t.key,
        title: outline ? outline.title
          : t.kind === "page" && draft?.vaultId === t.vaultId && draft?.id === t.id ? draft.title || "Untitled" : t.title,
        dirty: t.kind === "page" && draft?.vaultId === t.vaultId && draft?.id === t.id && isDirty(draft),
        shared: Boolean(t.vaultId),
        mountName: t.mountName,
        kind: t.kind,
        changed: t.kind === "outline" && changedOutlines.has(t.key),
      };
    }),
  ];
  const wikiTabs = tabs.filter((t) => t.kind !== "outline");
  const lastOutline = extraTabs.find((t) => t.kind === "outline") ?? null;
  const viewingOutline = activeExtraTab?.kind === "outline";
  const findViewKey = viewingOutline
    ? activeExtraTab!.key
    : draft
      ? "page:" + (draft.vaultId ?? "primary") + ":" + draft.id
      : null;
  findContext.current = { key: findViewKey };
  const replaceFindPage = async (expected: string, next: string) => {
    const d = draftRef.current;
    if (!d || draft?.id !== d.id || draft.vaultId !== d.vaultId || d.body !== expected) {
      throw new Error("The page changed. Check the matches and try replacing again.");
    }
    const updated = { ...d, body: next };
    draftRef.current = updated;
    setDraft((cur) => (cur && cur.id === d.id && cur.vaultId === d.vaultId ? { ...cur, body: next } : cur));
    if (!(await flush())) throw new Error("The replacement has not been saved yet. Your changes are still in the page.");
  };
  const lastOutlineTitle = lastOutline
    ? ((lastOutline.vaultId
        ? mountedVaults.find((m) => m.shared_vault_id === lastOutline.vaultId)?.outlines
        : primaryOutlines
      )?.find((o) => o.id === lastOutline.id)?.title ?? lastOutline.title)
    : "";
  const outlineSwitch = viewingOutline
    ? {
        label: phone ? "← Wiki" : "← Back to wiki page",
        title: "Return to the previous wiki page",
        active: false,
        onClick: () => void returnToWiki(),
      }
    : lastOutline
      ? {
          label: (phone ? "≡ " : "≡ Open outline: ") + lastOutlineTitle,
          title: "Open outline: " + lastOutlineTitle,
          active: true,
          onClick: () => void openOutline(lastOutline.id, lastOutline.vaultId, lastOutlineTitle),
        }
      : {
          label: phone ? "≡ Outlines" : "≡ Choose outline",
          title: "Show the Pages list to choose an outline",
          active: false,
          onClick: () => setSidebar("pages"),
        };

  // Until the debounced rescan lands, carry the last scan's spans over to the
  // text being typed, so link / secret highlights and the banner don't blink.
  const openResolvedLink = (l: LinkSpan, newTab: boolean) => {
    if (l.resolved?.kind === "outline") {
      void openOutline(l.resolved.id, l.resolved.vaultId, l.resolved.title);
    } else if (l.resolved?.kind === "page" && l.resolved.vaultId) {
      void openMountedPage(l.resolved.id, l.resolved.vaultId);
    } else if (l.page_id) {
      void openPage(l.page_id, { newTab });
    } else {
      void openByName(l.target, newTab);
    }
  };
  // Text already moved into a `[[secret:…]]` chip is never offered again.
  const candidates =
    !scanForPage || !scan || !draft
      ? []
      : withoutChipSpans(draft.body, scanValid ? scan.candidates : carryCandidates(scan.body, draft.body, scan.candidates));
  const secretCount = bundle?.secrets.length ?? 0;
  const conflictOf = bundle?.page.conflict_of;
  const openExistingAction = mobileApp ? undefined : () => void openExisting();
  const vaultSwitcher = (
    <VaultSwitcher
      current={vault}
      vaults={known?.vaults ?? []}
      onSwitch={(p) => void switchVault(p)}
      onNew={() => void startNewVault()}
      onOpenExisting={openExistingAction}
      onManage={() => setVaultDialog("manage")}
    />
  );
  const vaultManager = (
    <VaultManager
      known={known}
      reload={reloadVaults}
      openPath={vault.path}
      onSwitch={(p) => void switchVault(p)}
      onRenamedOpen={setVault}
      onAddedVault={(v) => {
        setVaultDialog(null);
        setVault(v);
        void reloadVaults();
      }}
      onNew={() => void startNewVault()}
      onOpenExisting={openExistingAction}
    />
  );

  return (
    <div className={`app${phone ? " phone" : ""}`}>
      <Toolbar
        phone={phone}
        canBack={history.back.length > 0}
        canForward={history.fwd.length > 0}
        onBack={() => void goBack()}
        onForward={() => void goForward()}
        onHome={goHome}
        onNewPage={() => void newPage()}
        onOpen={(id) => void openPage(id)}
        outlines={primaryOutlines}
        onOpenOutline={(id, nodeId) => {
          void openOutline(id).then((opened) => {
            if (opened && nodeId) showOutlineItem(nodeId);
          });
        }}
        onSwitcher={() => setSwitcher(true)}
        sidebar={sidebar}
        onSidebar={setSidebar}
        drawerOpen={drawer}
        onDrawerPress={() => {
          pressedSelection.current = editor.current?.selectionInfo() ?? null;
        }}
        onDrawer={() => {
          // Text highlighted in the note when 🔑 was pressed → move it to Secrets.
          const sel = pressedSelection.current;
          pressedSelection.current = null;
          if (sel && sel.text.trim() !== "") pickSelection(sel);
          else setDrawer((d) => !d);
        }}
        secretBadge={secretCount + candidates.length}
        warnBadge={candidates.length > 0}
        sync={sync}
        syncTitle={syncTitle}
        onSync={() => void doSync(false).catch(() => {})}
        onSettings={() => setSettings(true)}
        onLock={() => void lock()}
        vaultSwitcher={phone ? undefined : vaultSwitcher}
        onNewVault={compactHead ? undefined : () => void startNewVault()}
      />
      <TabBar
        key={vault.vault_id}
        vaultId={vault.vault_id}
        tabs={wikiTabs}
        outlineSwitch={outlineSwitch}
        active={activeExtraTab ? activeExtraTab.key : ui.active_tab_page_id}
        onSelect={(id) => {
          const extra = extraTabs.find((t) => t.key === id);
          if (extra) {
            if (extra.kind === "outline") void openOutline(extra.id, extra.vaultId);
            else if (extra.vaultId) void openMountedPage(extra.id, extra.vaultId);
          } else {
            void openPage(id);
          }
        }}
        onClose={(id) => {
          const extra = extraTabs.find((t) => t.key === id);
          if (extra) {
            setExtraTabs((prev) => prev.filter((t) => t.key !== id));
            if (activeExtraKey === id) setActiveExtraKey(null);
          } else {
            void closeTab(id);
          }
        }}
        onNew={() => void newPage()}
      />
      {findBar.open && findViewKey && (
        <FindBar
          key={(vault.vault_id ?? "") + ":" + findViewKey}
          viewKey={findViewKey}
          outline={viewingOutline}
          body={draft?.body ?? ""}
          preview={preview}
          editor={editor}
          focusNonce={findBar.nonce}
          initialQuery={findQuery.current}
          onQueryChange={(q) => {
            findQuery.current = q;
          }}
          onClose={closeFind}
          onShowEditor={() => setPreview(false)}
          replacePage={replaceFindPage}
        />
      )}
      <div className="main">
        {sidebar && (
          <Sidebar
            mode={sidebar}
            vaultId={vault.vault_id}
            pages={pages}
            outlines={primaryOutlines}
            changedOutlines={changedOutlines}
            mountedVaults={mountedVaults}
            backlinks={bundle?.backlinks ?? []}
            active={activeExtraTab?.kind === "outline" ? null : (draft?.id ?? null)}
            activeOutlineKey={activeExtraTab?.kind === "outline" ? activeExtraTab.key : null}
            defaultId={vault.default_page_id}
            onToast={toast}
            onOpen={(id, vaultId, opts) => {
              if (phone) setSidebar(null); // full-screen drawer on phones: close after picking
              if (vaultId) void openMountedPage(id, vaultId);
              else void openPage(id, opts);
            }}
            onOpenOutline={(outlineId, vaultId) => {
              if (phone) setSidebar(null);
              void openOutline(outlineId, vaultId);
            }}
            onNewOutline={(vaultId) => void createNewOutline(vaultId)}
            onNewMountedPage={(vaultId) => void createNewMountedPage(vaultId)}
            onMode={setSidebar}
            onClose={phone ? () => setSidebar(null) : undefined}
            vaultSwitcher={phone ? vaultSwitcher : undefined}
            resizable={!phone}
          />
        )}
        <section className="content">
          {activeExtraTab?.kind === "outline" ? (
            <OutlineView
              key={activeExtraTab.key}
              onFind={openFind}
              seenBeforeOpen={
                outlineVisitBaseline && outlineVisitBaseline.key === activeExtraTab.key
                  ? outlineVisitBaseline.at
                  : undefined
              }
              localAuthor={
                (activeExtraTab.vaultId
                  ? mountedVaults.find((m) => m.shared_vault_id === activeExtraTab.vaultId)?.outlines
                  : primaryOutlines
                )?.find((o) => o.id === activeExtraTab.id)?.local_author ?? "Owner"
              }
              vaultId={activeExtraTab.vaultId}
              storageVaultId={activeExtraTab.vaultId ?? vault.vault_id}
              outlineId={activeExtraTab.id}
              mountName={activeExtraTab.mountName}
              isOwner={
                activeExtraTab.vaultId
                  ? mountedVaults.find((m) => m.shared_vault_id === activeExtraTab.vaultId)?.sync_role !== "member"
                  : vault.sync_role !== "member"
              }
              phone={phone}
              onAddImage={pickOutlineImage}
              refreshTick={outlineRefreshTick}
              onOutlineChanged={() => void refreshMountsAndOutlines()}
              onSaveAttachment={async (id, filename) => {
                const dest = await save({ defaultPath: filename });
                if (!dest) return;
                await backend.exportAttachment(id, dest);
                toast("Attachment saved.");
              }}
              onRootTitleChange={(title) => {
                const tab = activeExtraTab;
                const state = outlineStateRef.current;
                const list = tab.vaultId
                  ? state.mounts.find((m) => m.shared_vault_id === tab.vaultId)?.outlines
                  : state.primary;
                const found = list?.find((o) => o.id === tab.id);
                setExtraTabs((prev) =>
                  prev.some((t) => t.key === tab.key && t.title !== title)
                    ? prev.map((t) => (t.key === tab.key ? { ...t, title } : t))
                    : prev
                );
                if (!found || found.title !== title) void refreshMountsAndOutlines();
              }}
              onOpenArchivedPage={(pageId, vid) => {
                if (vid) void openMountedPage(pageId, vid);
                else void openPage(pageId, { newTab: true });
              }}
              onToast={toast}
              onOutlineDeleted={() => {
                const key = activeExtraTab.key;
                setExtraTabs((prev) => prev.filter((t) => t.key !== key));
                setActiveExtraKey((cur) => (cur === key ? null : cur));
              }}
              onOpenLinked={(t) => {
                if (t.kind === "outline") {
                  void openOutline(t.id, t.vaultId, t.title);
                } else if (t.kind === "page") {
                  if (t.vaultId) void openMountedPage(t.id, t.vaultId);
                  else void openPage(t.id, { newTab: true });
                } else if (t.kind === "node") {
                  void openOutline(t.outlineId, t.vaultId);
                }
              }}
            />
          ) : draft ? (
            <>
              <div className="page-head">
                <input
                  className="page-title"
                  value={draft.title}
                  onChange={(e) => {
                    const title = e.target.value;
                    setDraft((d) => (d ? { ...d, title } : d));
                  }}
                  aria-label="Page name"
                />
                <button
                  className="quick-secret-btn"
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => void startQuickSecret()}
                  title={`Paste as Secret: the selection or clipboard becomes a secret linked here (${modKey}⇧S)`}
                  aria-label="Paste as Secret"
                >
                  {compactHead ? "🔒＋" : "🔒 Paste Secret"}
                </button>
                <button
                  className={`subtle ${preview ? "active" : ""}`}
                  onClick={() => setPreview((p) => !p)}
                  title={`Show the page as rendered Markdown (${modKey}E)`}
                  aria-pressed={preview}
                >
                  Preview
                </button>
                {!compactHead && (
                  <>
                    <button onClick={() => void tidyPage()} title="Tidy: clean bullets, tables, JSON and long logs (offline, undoable)">
                      ✨ Tidy
                    </button>
                    <button onClick={() => setTableDialog(true)} title="Insert Table">
                      ▦ Table
                    </button>
                    <button onClick={() => insert(logDumpSnippet(editor.current?.selection() ?? ""))} title="Insert a collapsible Log / Text Dump block">
                      ▤ Log Dump
                    </button>
                  </>
                )}
                {phone && <FindButton onClick={openFind} />}
                <button onClick={() => setShowProps((s) => !s)} title="Aliases & categories" className={showProps ? "active" : ""}>
                  ⋯
                </button>
              </div>
              {showProps && (
                <div className="page-props">
                  {compactHead && (
                    <div className="row page-tools">
                      <button onClick={() => void tidyPage()}>✨ Tidy</button>
                      <button onClick={() => setTableDialog(true)}>▦ Table</button>
                      <button onClick={() => insert(logDumpSnippet(editor.current?.selection() ?? ""))}>▤ Log Dump</button>
                    </div>
                  )}
                  <label>
                    Aliases (comma separated — also become links)
                    <input
                      value={draft.aliases}
                      onChange={(e) => {
                        const aliases = e.target.value;
                        setDraft((d) => (d ? { ...d, aliases } : d));
                      }}
                    />
                  </label>
                  <label>
                    Categories
                    <input
                      value={draft.categories}
                      onChange={(e) => {
                        const categories = e.target.value;
                        setDraft((d) => (d ? { ...d, categories } : d));
                      }}
                    />
                  </label>
                  <div className="autolink-opts">
                    <label className="check">
                      <input
                        type="checkbox"
                        checked={!bundle?.page.no_autolink}
                        onChange={(e) => void setPageAutolink(draft.id, e.target.checked)}
                      />
                      Auto-link this page’s title
                    </label>
                    <span className="muted small">
                      Off: “{draft.title}” is never linked automatically in other pages, but [[{draft.title}]] still works.
                    </span>
                    {(bundle?.page.unlinked_words.length ?? 0) > 0 && (
                      <div className="chips" aria-label="Unlinked on this page">
                        <span className="muted small">Unlinked on this page:</span>
                        {bundle?.page.unlinked_words.map((w) => (
                          <span className="chip" key={w}>
                            {w}
                            <button aria-label={`Auto-link “${w}” again`} title="Auto-link again" onClick={() => void relinkWord(w)}>
                              ×
                            </button>
                          </span>
                        ))}
                      </div>
                    )}
                    {(bundle?.page.dismissed_secrets.length ?? 0) > 0 && (
                      <div className="muted small">
                        {bundle?.page.dismissed_secrets.length} value(s) dismissed as “not a secret” on this page.{" "}
                        <button
                          className="subtle"
                          onClick={() =>
                            void backend
                              .clearDismissedSecrets(draft.id)
                              .then(applyPage)
                              .catch((e) => toast(errorText(e)))
                          }
                        >
                          Reset dismissed secrets
                        </button>
                      </div>
                    )}
                  </div>
                  <div className="row">
                    {draft.id === (draft.vaultId ? mountedVaults.find((m) => m.shared_vault_id === draft.vaultId)?.default_page_id : vault.default_page_id) ? (
                      <button disabled title="This is the Home page">
                        Home Page
                      </button>
                    ) : (
                      <button onClick={() => void setHome()} title="Make this page the Home page">
                        Set as Home
                      </button>
                    )}
                    <button
                      className="danger"
                      onClick={() => void deletePage()}
                      disabled={(draft.vaultId ? (mountedVaults.find((m) => m.shared_vault_id === draft!.vaultId)?.pages.length ?? 0) : pages.length) <= 1}
                      title={(draft.vaultId ? (mountedVaults.find((m) => m.shared_vault_id === draft!.vaultId)?.pages.length ?? 0) : pages.length) <= 1 ? "A vault needs at least one page" : "Delete this page"}
                    >
                      Delete Page
                    </button>
                    <span className="muted small">
                      Paste is plain text · {modKey}⇧V pastes HTML as Markdown · {modKey}⇧S pastes a secret · Click a link to open it in a new tab · {modKey}-click opens it in this tab · {altKey}-click edits the link
                    </span>
                  </div>
                </div>
              )}
              {(vault.unreadable_records > 0 || vault.newer_records > 0) &&
                unreadableDismissed !== `${vault.vault_id}:${vault.unreadable_records}:${vault.newer_records}` && (
                  <div className="banner warn" role="status">
                    <span>⚠ {unreadableText(vault.unreadable_records, vault.newer_records)}</span>
                    <button onClick={() => setUnreadableDismissed(`${vault.vault_id}:${vault.unreadable_records}:${vault.newer_records}`)}>Dismiss</button>
                  </div>
                )}
              {conflictOf && (
                <div className="banner info">
                  This is a conflict copy made by sync.{" "}
                  <button onClick={() => void openPage(conflictOf)}>Open the original</button> — merge what you need, then delete this page.
                </div>
              )}
              {candidates.length > 0 && (
                <div className="banner warn">
                  Detected {candidates.length} secret{candidates.length === 1 ? "" : "s"} —{" "}
                  <button className="primary" onClick={() => void extractAll()} disabled={busy}>
                    Move to Secrets
                  </button>{" "}
                  <button
                    onClick={() => {
                      setDrawer(true);
                      setReviewTick((n) => n + 1);
                    }}
                  >
                    Review…
                  </button>
                </div>
              )}
              <div className="panes">
                {!preview && (
                  <Editor
                    ref={editor}
                    value={draft.body}
                    onChange={(body) => setDraft((d) => (d ? { ...d, body } : d))}
                    links={links}
                    changedOutlineIds={changedOutlineIds}
                    candidates={candidates}
                    onOpenLink={openResolvedLink}
                    onOpenSecret={openSecret}
                    secrets={bundle?.secrets}
                    attachments={bundle?.attachments}
                    onOpenAttachment={openSecret}
                    onSaveAttachment={(id) => void saveAttachmentAs(id)}
                    onOpenUrl={(url) => backend.openUrl(url).catch((err) => toast(String(err)))}
                    onPasteFiles={(f) => void attachFiles(f)}
                    onDropFiles={onEditorDropFiles}
                    onError={toast}
                    pageTitle={(id) => titleCache.current[id]}
                    onUnlinkWord={(w) => void unlinkWord(w)}
                    onNeverAutolink={(id) => void neverAutolink(id)}
                    onNeverAutolinkWord={(w) => void neverAutolinkWord(w)}
                    onMakeLink={(title, start, end, open) => void makeLink(title, start, end, open)}
                    onMoveSelection={(sel) => pickSelection(sel)}
                    onNotSecret={(c) => void dismissCandidate(c)}
                    onMoveCandidate={moveCandidate}
                    linkSuggestions={linkSuggestions}
                    jump={jump}
                    onJumpDone={jumpDone}
                  />
                )}
                {preview && (
                  <PageView
                    body={draft.body}
                    links={links}
                    changedOutlineIds={changedOutlineIds}
                    secretLabels={secretLabels}
                    onWiki={(id, newTab) => void openPage(id, { newTab })}
                    onNewPage={(name, newTab) => void openByName(name, newTab)}
                    onResolvedLink={openResolvedLink}
                    onSecret={openSecret}
                    onAttachment={(id) => void saveAttachmentAs(id)}
                    onError={toast}
                  />
                )}
              </div>
            </>
          ) : (
            <div className="empty muted">No page open. Press {modKey}K to find one or ＋ to create one.</div>
          )}
        </section>
        {draft && bundle && (
          <SecretsDrawer
            pageId={draft.id}
            vaultId={draft.vaultId}
            open={drawer}
            newDraft={secretDrafts[draft.id]}
            onNewDraftChange={(d) =>
              setSecretDrafts((m) => {
                const next = { ...m };
                if (d) next[draft.id] = d;
                else delete next[draft.id];
                return next;
              })
            }
            secrets={bundle.secrets}
            candidates={candidates}
            attachments={bundle.attachments}
            highlight={highlightSecret}
            busy={busy}
            onExtractAll={() => void extractAll()}
            body={draft.body}
            review={reviewTick}
            reviewCandidate={reviewCandidate}
            onReviewCandidateHandled={reviewCandidateHandled}
            selection={moveSelection}
            onSelectionHandled={() => setMoveSelection(null)}
            onReviewHandled={() => setReviewTick(0)}
            onExtractOne={extractOne}
            onDismiss={(c) => void dismissCandidate(c)}
            onPickSelection={() => pickSelection()}
            onReplaceInEditor={replaceInEditor}
            onOpenUrl={(url) => backend.openUrl(url).catch((err) => toast(String(err)))}
            onChanged={() => void reloadBundle()}
            onRenamed={(id, label) => void secretRenamed(id, label)}
            onInsert={insert}
            onAttach={() => void attachFromDisk()}
            toast={toast}
            onClose={() => setDrawer(false)}
            onJump={jumpToRange}
          />
        )}
      </div>
      {switcher && (
        <QuickSwitcher
          pages={pages}
          recent={recent}
          onOpen={(id) => void openPage(id)}
          onCreate={(name) => void openByName(name)}
          onClose={() => setSwitcher(false)}
        />
      )}
      {settings && (
        <SettingsModal
          updater={updater}
          vault={vault}
          ui={ui}
          activePageId={draft?.id ?? null}
          activeMountedVaultId={draft?.vaultId}
          activeMountedHome={!!draft?.vaultId && mountedVaults.find((m) => m.shared_vault_id === draft.vaultId)?.default_page_id === draft.id}
          onMountedVaultsChanged={() => void refreshMountsAndOutlines()}
          lastSync={lastSync}
          onUi={updateUi}
          onVault={(v) => {
            setVault(v);
            void reloadVaults();
            setSync(v.has_sync ? "idle" : "off");
            setSyncTitle(v.has_sync ? "Sync now" : "Sync is not set up (Settings → Sync)");
          }}
          onSyncNow={() => doSync(false)}
          linkSettings={linkSettings}
          onLinkSettings={(ls) => {
            setLinkSettings(ls);
            setRescan((n) => n + 1);
          }}
          onImported={(summary) => void afterImport(summary)}
          onClose={() => setSettings(false)}
          vaultsPane={vaultManager}
          onMountsChanged={() => {
            void refreshMountsAndOutlines();
            setOutlineRefreshTick((n) => n + 1);
          }}
          onToast={toast}
          onVaultDeleted={(name) => {
            // The backend already closed and removed the vault: show the lock screen on the next vault.
            void backend.lockVault().catch(() => {});
            draftRef.current = null;
            setLastPath(null);
            resetToLocked();
            void reloadVaults();
            toast(`Deleted “${name}” from this device.`);
          }}
        />
      )}
      {vaultDialog === "manage" && (
        <Modal title="Manage Vaults" onClose={() => setVaultDialog(null)} wide>
          {vaultManager}
        </Modal>
      )}
      {vaultDialog === "new" && (
        <NewVaultDialog
          defaultName=""
          onClose={() => setVaultDialog(null)}
          onDone={(v) => {
            // The backend closed the previous vault and opened the new one.
            resetVaultState();
            void onUnlocked(v);
          }}
        />
      )}
      {tableDialog && (
        <InsertTableDialog
          onInsert={(r, c) => {
            setTableDialog(false);
            insert(tableSnippet(r, c));
          }}
          onClose={() => setTableDialog(false)}
        />
      )}
      {bigVideos.length > 0 && (
        <VideoLinkDialog
          key={bigVideos[0].filename + "-" + bigVideos.length}
          filename={bigVideos[0].filename}
          size={bigVideos[0].size}
          onAddLink={(url) => {
            const v = bigVideos[0];
            setBigVideos((q) => q.slice(1));
            if (v.outline) {
              void addOutlineVideoLink(v.outline, v.pageId, videoLinkMarkdown(v.filename, url), { label: v.filename || "Video", target: url });
              return;
            }
            if (draftRef.current?.id === v.pageId) insert(videoLinkMarkdown(v.filename, url));
            else toast("The page changed, so the video link wasn’t added.");
          }}
          onClose={() => setBigVideos((q) => q.slice(1))}
        />
      )}
      {quickSecret && <QuickSecretDialog req={quickSecret} onCancel={() => setQuickSecret(null)} onSaved={quickSecretSaved} />}
      <SecretAuthPrompt />
      <PromptDialogHost />
      {!mobileApp && <UpdateDialog updater={updater} />}
      {toastMsg && (
        <div className="toast" role="status" onClick={() => setToastMsg(null)}>
          {toastMsg}
        </div>
      )}
    </div>
  );
}