import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { OutlineStatus } from "../types";

/** Small status symbols. Each status has its own shape, so colour is never the only cue. */
export const STATUS_MARKS: Record<OutlineStatus, string> = {
  open: "○",
  done: "✓",
  blocked: "!",
  decided: "◆",
  info: "•",
};

const STATUSES: { status: OutlineStatus; label: string; meaning: string }[] = [
  { status: "open", label: "Open", meaning: "Still to do" },
  { status: "blocked", label: "Blocked", meaning: "Waiting on something else" },
  { status: "decided", label: "Decided", meaning: "A decision has been made" },
  { status: "done", label: "Done", meaning: "Finished" },
  { status: "info", label: "Info", meaning: "For reference only" },
];

interface Props {
  anchor: HTMLElement;
  phone?: boolean;
  kind: "menu" | "key";
  current?: OutlineStatus;
  onSelect?: (status: OutlineStatus) => void;
  onClose: () => void;
}

const MARGIN = 6;

/** Status chooser and the matching key, anchored to the button that opened it. */
export function OutlineStatusPopup({ anchor, phone, kind, current, onSelect, onClose }: Props) {
  const ref = useRef<HTMLDivElement>(null);
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  const [pos, setPos] = useState({ left: MARGIN, top: MARGIN });

  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    let inset = { top: 0, right: 0, bottom: 0, left: 0 };
    if (phone || document.documentElement.classList.contains("phone-layout")) {
      const probe = document.createElement("div");
      probe.style.cssText = "position:fixed;visibility:hidden;pointer-events:none;padding:var(--safe-area-top) var(--safe-area-right) var(--safe-area-bottom) var(--safe-area-left);";
      document.body.appendChild(probe);
      const cs = getComputedStyle(probe);
      inset = {
        top: parseFloat(cs.paddingTop) || 0,
        right: parseFloat(cs.paddingRight) || 0,
        bottom: parseFloat(cs.paddingBottom) || 0,
        left: parseFloat(cs.paddingLeft) || 0,
      };
      probe.remove();
    }
    const r = anchor.getBoundingClientRect();
    const w = el.offsetWidth;
    const h = el.offsetHeight;
    const minLeft = inset.left + MARGIN;
    const minTop = inset.top + MARGIN;
    const maxLeft = window.innerWidth - inset.right - w - MARGIN;
    const maxTop = window.innerHeight - inset.bottom - h - MARGIN;
    const wantedLeft = kind === "key" ? r.right - w : r.left;
    let wantedTop = r.bottom + 4;
    if (wantedTop > maxTop && r.top - 4 - h >= minTop) wantedTop = r.top - 4 - h;
    setPos({
      left: Math.max(minLeft, Math.min(wantedLeft, maxLeft)),
      top: Math.max(minTop, Math.min(wantedTop, maxTop)),
    });
    const target = el.querySelector<HTMLElement>('[aria-checked="true"]') ?? el.querySelector<HTMLElement>("button");
    (target ?? el).focus({ preventScroll: true });
  }, [anchor, phone, kind]);

  useEffect(() => {
    const close = () => closeRef.current();
    const outside = (e: Event) => {
      const target = e.target as Node;
      if (!ref.current?.contains(target) && !anchor.contains(target)) close();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      close();
      if (anchor.isConnected) anchor.focus({ preventScroll: true });
    };
    const onScroll = (e: Event) => {
      if (e.target instanceof Node && ref.current?.contains(e.target)) return;
      close();
    };
    window.addEventListener("pointerdown", outside, true);
    window.addEventListener("mousedown", outside, true);
    window.addEventListener("contextmenu", outside, true);
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("resize", close);
    window.addEventListener("scroll", onScroll, true);
    return () => {
      window.removeEventListener("pointerdown", outside, true);
      window.removeEventListener("mousedown", outside, true);
      window.removeEventListener("contextmenu", outside, true);
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("resize", close);
      window.removeEventListener("scroll", onScroll, true);
    };
  }, [anchor]);

  const onKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.key === "Tab") {
      closeRef.current();
      if (anchor.isConnected) anchor.focus({ preventScroll: true });
      return;
    }
    if (kind !== "menu") return;
    const buttons = Array.from(ref.current?.querySelectorAll<HTMLButtonElement>("button") ?? []);
    const at = buttons.indexOf(document.activeElement as HTMLButtonElement);
    let next = -1;
    if (e.key === "ArrowDown") next = (at + 1) % buttons.length;
    else if (e.key === "ArrowUp") next = (at - 1 + buttons.length) % buttons.length;
    else if (e.key === "Home") next = 0;
    else if (e.key === "End") next = buttons.length - 1;
    if (next >= 0) {
      e.preventDefault();
      buttons[next]?.focus({ preventScroll: true });
    }
  };

  return createPortal(
    <div
      ref={ref}
      className={`ctx-menu outline-status-popup ${kind === "key" ? "outline-status-key" : ""}`}
      role={kind === "menu" ? "menu" : "dialog"}
      aria-label={kind === "menu" ? "Change status" : "Status key"}
      tabIndex={-1}
      style={pos}
      onKeyDown={onKeyDown}
      onContextMenu={(e) => e.preventDefault()}
    >
      {kind === "menu"
        ? STATUSES.map((s) => (
            <button
              key={s.status}
              type="button"
              role="menuitemradio"
              aria-checked={current === s.status}
              className="ctx-item outline-status-entry"
              onClick={() => {
                closeRef.current();
                if (anchor.isConnected) anchor.focus({ preventScroll: true });
                if (current !== s.status) onSelect?.(s.status);
              }}
            >
              <span className={`status-mark status-${s.status}`} aria-hidden="true">{STATUS_MARKS[s.status]}</span>
              <span>{s.label}</span>
              {current === s.status && <span className="outline-status-current">Current</span>}
            </button>
          ))
        : (
          <>
            <div className="outline-status-key-title">Status key</div>
            <dl className="outline-status-key-list">
              {STATUSES.map((s) => (
                <div key={s.status} className="outline-status-entry">
                  <dd className={`status-mark status-${s.status}`} aria-hidden="true">{STATUS_MARKS[s.status]}</dd>
                  <dt>{s.label}</dt>
                  <dd>{s.meaning}</dd>
                </div>
              ))}
            </dl>
          </>
        )}
    </div>,
    document.body
  );
}
