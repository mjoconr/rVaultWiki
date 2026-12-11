import { useEffect, useRef, useState } from "react";
import { backend } from "./api";
import type { PlatformInfo, UpdateProgress } from "./types";

let platformPromise: Promise<PlatformInfo> | null = null;
/** Cached `platform_info` (it never changes while the app runs). */
export function platformInfo(): Promise<PlatformInfo> {
  platformPromise ??= backend.platformInfo().catch(() => ({ kind: "desktop", os: "unknown", mobile: false }) as PlatformInfo);
  return platformPromise;
}

/**
 * True when running inside the iPhone/Android app. Desktop-only features
 * (auto-update, VoodooPad import) are hidden there.
 */
export function useIsMobileApp(): boolean {
  const [mobileApp, setMobileApp] = useState(false);
  useEffect(() => {
    let alive = true;
    platformInfo().then((p) => alive && setMobileApp(p.mobile));
    return () => {
      alive = false;
    };
  }, []);
  return mobileApp;
}

/** Live `window.matchMedia(query)` result. */
export function useMediaQuery(query: string): boolean {
  const [matches, setMatches] = useState(() => typeof window !== "undefined" && window.matchMedia(query).matches);
  useEffect(() => {
    const mq = window.matchMedia(query);
    const on = () => setMatches(mq.matches);
    on();
    mq.addEventListener("change", on);
    return () => mq.removeEventListener("change", on);
  }, [query]);
  return matches;
}

/** True when the viewport is phone-sized (≤ 720px wide). */
export function useIsNarrow(): boolean {
  return useMediaQuery("(max-width: 720px)");
}

/** True on narrow portrait phones (≤ 600px wide): the page header folds its extra tools into ⋯. */
export function useIsCompactHead(): boolean {
  return useMediaQuery("(max-width: 600px)");
}

/** Button / status text while an update downloads and installs. */
export function updateProgressText(p: UpdateProgress | null): string {
  if (p?.phase === "installing") return "Installing & restarting…";
  if (p?.phase === "downloading" && p.total && p.total > 0) {
    const pct = Math.min(100, Math.floor((p.downloaded * 100) / p.total));
    return `Downloading update… ${pct}%`;
  }
  return "Downloading update…";
}

/** How often (at most) user activity is reported to the Rust auto-lock. */
const HEARTBEAT_MS = 30_000;

/**
 * Calls `onIdle` after `minutes` without keyboard/mouse activity. Activity is
 * also reported to the backend (throttled), which enforces its own auto-lock
 * a minute later in case the web view stops running.
 */
export function useIdleTimer(minutes: number, enabled: boolean, onIdle: () => void) {
  const cb = useRef(onIdle);
  cb.current = onIdle;
  useEffect(() => {
    if (!enabled) return;
    const ms = Math.max(1, minutes) * 60_000;
    let t = window.setTimeout(() => cb.current(), ms);
    let lastBeat = 0;
    const reset = () => {
      window.clearTimeout(t);
      t = window.setTimeout(() => cb.current(), ms);
      const now = Date.now();
      if (now - lastBeat > HEARTBEAT_MS) {
        lastBeat = now;
        backend.touchActivity().catch(() => {});
      }
    };
    const events = ["mousemove", "keydown", "click", "scroll", "wheel", "touchstart"];
    events.forEach((e) => window.addEventListener(e, reset, { passive: true }));
    return () => {
      window.clearTimeout(t);
      events.forEach((e) => window.removeEventListener(e, reset));
    };
  }, [minutes, enabled]);
}

/** `value`, updated only after it has been stable for `ms`. */
export function useDebounced<T>(value: T, ms: number): T {
  const [v, setV] = useState(value);
  useEffect(() => {
    const t = window.setTimeout(() => setV(value), ms);
    return () => window.clearTimeout(t);
  }, [value, ms]);
  return v;
}

export const isMac = typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform);
export const modKey = isMac ? "⌘" : "Ctrl+";
export const altKey = isMac ? "⌥" : "Alt+";

/** Cmd on macOS, Ctrl elsewhere. */
export function hasMod(e: { metaKey: boolean; ctrlKey: boolean }): boolean {
  return isMac ? e.metaKey : e.ctrlKey;
}

export function formatDate(ms: number): string {
  if (!ms) return "";
  return new Date(ms).toLocaleString();
}

export function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}
