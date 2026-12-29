import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import "./styles.css";

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);

// iOS can scroll the web view itself (not just inner panes) to bring a focused
// field above the keyboard, or leave it scrolled after the keyboard closes. That
// shifts the whole app, toolbar and tab strip included. The shell is never meant
// to scroll, so put it back whenever the window or visual viewport moves.
const resetShellScroll = () => {
  if (window.scrollX !== 0 || window.scrollY !== 0) window.scrollTo(0, 0);
  if (document.documentElement.scrollTop !== 0) document.documentElement.scrollTop = 0;
  if (document.body.scrollTop !== 0) document.body.scrollTop = 0;
};
window.addEventListener("scroll", resetShellScroll, { passive: true });
window.visualViewport?.addEventListener("scroll", resetShellScroll);
window.visualViewport?.addEventListener("resize", resetShellScroll);

// Page zoom is locked (viewport maximum-scale=1, user-scalable=no). A pinch on the
// content area (page view, editor, outline) changes the content text size instead,
// between 80% and 200%, stored per device. The chrome never scales.
const CONTENT_SELECTOR = ".content, .outline-shell, .page-view, .editor";
const MIN_SCALE = 0.8;
const MAX_SCALE = 2;

function currentContentScale(): number {
  const v = parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--content-scale"));
  return v >= MIN_SCALE && v <= MAX_SCALE ? v : 1;
}

function setContentScale(v: number, persist: boolean) {
  const clamped = Math.max(MIN_SCALE, Math.min(MAX_SCALE, Math.round(v * 100) / 100));
  document.documentElement.style.setProperty("--content-scale", String(clamped));
  if (persist) {
    try {
      localStorage.setItem("rvw.contentScale", String(clamped));
    } catch {
      // ignore storage errors
    }
  }
}

function inContent(target: EventTarget | null): boolean {
  return target instanceof Element && !!target.closest(CONTENT_SELECTOR);
}

let gestureBase: number | null = null;
let gestureActive = false;
document.addEventListener(
  "gesturestart",
  (e) => {
    e.preventDefault();
    if (!inContent(e.target)) return;
    gestureActive = true;
    gestureBase = currentContentScale();
  },
  { passive: false },
);
document.addEventListener(
  "gesturechange",
  (e) => {
    e.preventDefault();
    if (!gestureActive || gestureBase === null) return;
    const scale = (e as Event & { scale?: number }).scale ?? 1;
    setContentScale(gestureBase * scale, false);
  },
  { passive: false },
);
document.addEventListener(
  "gestureend",
  (e) => {
    e.preventDefault();
    if (gestureActive) setContentScale(currentContentScale(), true);
    gestureActive = false;
    gestureBase = null;
  },
  { passive: false },
);

// Fallback for engines without gesture events: two-finger touch distance.
let touchBase: { dist: number; scale: number } | null = null;
const touchDistance = (t: TouchList) => Math.hypot(t[0].clientX - t[1].clientX, t[0].clientY - t[1].clientY);
const gestureEventsSupported = "ongesturestart" in window;
document.addEventListener(
  "touchstart",
  (e) => {
    if (gestureEventsSupported || e.touches.length !== 2 || !inContent(e.target)) return;
    touchBase = { dist: touchDistance(e.touches), scale: currentContentScale() };
  },
  { passive: true },
);
document.addEventListener(
  "touchmove",
  (e) => {
    if (!touchBase || e.touches.length !== 2) return;
    e.preventDefault();
    const d = touchDistance(e.touches);
    if (touchBase.dist > 0) setContentScale((touchBase.scale * d) / touchBase.dist, false);
  },
  { passive: false },
);
const endTouch = (e: TouchEvent) => {
  if (touchBase && e.touches.length < 2) {
    setContentScale(currentContentScale(), true);
    touchBase = null;
  }
};
document.addEventListener("touchend", endTouch);
document.addEventListener("touchcancel", endTouch);

// Content text size (Settings -> General), stored per device.
try {
  const saved = Number(localStorage.getItem("rvw.contentScale"));
  if (saved >= MIN_SCALE && saved <= MAX_SCALE) {
    document.documentElement.style.setProperty("--content-scale", String(saved));
  }
} catch {
  // ignore storage errors
}
