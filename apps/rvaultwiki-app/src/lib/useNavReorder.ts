import { useEffect, useRef, useState, useSyncExternalStore, type MouseEvent as ReactMouseEvent, type PointerEvent as ReactPointerEvent } from "react";
import { orderVersion, subscribeOrder } from "./navOrder";

export function useOrderVersion(): number {
  return useSyncExternalStore(subscribeOrder, orderVersion, orderVersion);
}

type Drop = { id: string; after: boolean };
type Session = {
  pointerId: number;
  group: string;
  id: string;
  x: number;
  y: number;
  touch: boolean;
  armed: boolean;
  active: boolean;
  timer: number | null;
  lastX: number;
  lastY: number;
  drop: Drop | null;
  onDrop: (id: string, target: string, after: boolean) => void;
  onLongPressRelease?: (x: number, y: number) => void;
  cleanup: () => void;
};

/** Pointer-based reordering within one group: mouse drags immediately; touch long-presses first. */
export function useNavReorder(axis: "x" | "y") {
  const [state, setState] = useState<{ group: string; id: string; drop: Drop | null } | null>(null);
  const session = useRef<Session | null>(null);
  const suppress = useRef(false);
  const lastTouch = useRef(0);

  useEffect(() => () => session.current?.cleanup(), []);

  const start = (
    e: ReactPointerEvent<HTMLElement>,
    group: string,
    id: string,
    onDrop: Session["onDrop"],
    onLongPressRelease?: Session["onLongPressRelease"],
  ) => {
    if (e.pointerType === "mouse" && e.button !== 0) return;
    if (!e.isPrimary) return;
    const target = e.target as HTMLElement;
    if (target.closest("input, textarea, select, [contenteditable='true'], [data-reorder-ignore]")) return;
    session.current?.cleanup();
    suppress.current = false;
    const touch = e.pointerType === "touch" || e.pointerType === "pen";
    if (touch) lastTouch.current = Date.now();

    let autoScroll = 0;
    const locate = (x: number, y: number): Drop | null => {
      const hit = document.elementFromPoint(x, y) as HTMLElement | null;
      if (!hit) return null;
      const item = hit.closest<HTMLElement>("[data-reorder-id]");
      if (item && item.dataset.reorderGroup === group) {
        const targetId = item.dataset.reorderId ?? "";
        const rect = item.getBoundingClientRect();
        const after = axis === "x" ? x > rect.left + rect.width / 2 : y > rect.top + rect.height / 2;
        return { id: targetId, after };
      }
      // Dropping onto the empty part of the list, or after the outlines in a shared vault,
      // puts the dragged item at the end of that group.
      const container = hit.closest<HTMLElement>("[data-reorder-container]");
      const c = container?.dataset.reorderContainer === group ? container : null;
      if (!c) return null;
      const items = [...c.querySelectorAll<HTMLElement>("[data-reorder-id]")].filter(
        (el) => el.dataset.reorderGroup === group,
      );
      if (!items.length) return null;
      const last = items[items.length - 1];
      const lastRect = last.getBoundingClientRect();
      if ((axis === "x" ? x >= lastRect.right : y >= lastRect.bottom)) {
        return { id: last.dataset.reorderId ?? "", after: true };
      }
      const first = items[0];
      const firstRect = first.getBoundingClientRect();
      if ((axis === "x" ? x <= firstRect.left : y <= firstRect.top)) {
        return { id: first.dataset.reorderId ?? "", after: false };
      }
      // Between items: use the nearest boundary.
      let best: Drop | null = null;
      let distance = Infinity;
      for (const el of items) {
        const r = el.getBoundingClientRect();
        const p = axis === "x" ? x : y;
        const lo = axis === "x" ? r.left : r.top;
        const hi = axis === "x" ? r.right : r.bottom;
        const d0 = Math.abs(p - lo);
        const d1 = Math.abs(p - hi);
        if (d0 < distance) {
          distance = d0;
          best = { id: el.dataset.reorderId ?? "", after: false };
        }
        if (d1 < distance) {
          distance = d1;
          best = { id: el.dataset.reorderId ?? "", after: true };
        }
      }
      return best;
    };

    const update = (x: number, y: number) => {
      const s = session.current;
      if (!s || !s.active) return;
      s.drop = locate(x, y);
      setState({ group: s.group, id: s.id, drop: s.drop });
    };

    const move = (ev: PointerEvent) => {
      const s = session.current;
      if (!s || ev.pointerId !== s.pointerId) return;
      const distance = Math.hypot(ev.clientX - s.x, ev.clientY - s.y);
      if (!s.active) {
        if (s.touch && !s.armed) {
          if (distance > 10) s.cleanup();
          return;
        }
        if (distance < (s.touch ? 8 : 5)) return;
        s.active = true;
        window.getSelection()?.removeAllRanges();
        document.body.classList.add("nav-reordering");
        autoScroll = window.setInterval(() => {
          const cur = session.current;
          if (!cur || !cur.active) return;
          const hit = document.elementFromPoint(cur.lastX, cur.lastY) as HTMLElement | null;
          const scroller = hit?.closest<HTMLElement>(axis === "x" ? ".tabbar" : ".sidebar-scroll");
          if (!scroller) return;
          const r = scroller.getBoundingClientRect();
          const p = axis === "x" ? cur.lastX : cur.lastY;
          const lo = axis === "x" ? r.left : r.top;
          const hi = axis === "x" ? r.right : r.bottom;
          const delta = p < lo + 24 ? -10 : p > hi - 24 ? 10 : 0;
          if (delta) {
            if (axis === "x") scroller.scrollLeft += delta;
            else scroller.scrollTop += delta;
            update(cur.lastX, cur.lastY);
          }
        }, 50);
      }
      s.lastX = ev.clientX;
      s.lastY = ev.clientY;
      if (ev.cancelable) ev.preventDefault();
      window.getSelection()?.removeAllRanges();
      update(ev.clientX, ev.clientY);
    };

    const blockClick = () => {
      suppress.current = true;
      const handler = (ev: MouseEvent) => {
        ev.preventDefault();
        ev.stopPropagation();
        window.removeEventListener("click", handler, true);
      };
      window.addEventListener("click", handler, true);
      window.setTimeout(() => {
        window.removeEventListener("click", handler, true);
        suppress.current = false;
      }, 400);
    };

    const up = (ev: PointerEvent) => {
      const s = session.current;
      if (!s || ev.pointerId !== s.pointerId) return;
      const active = s.active;
      const armed = s.armed;
      const drop = active ? locate(ev.clientX, ev.clientY) : null;
      const { id: dragged, onDrop: commit, onLongPressRelease: release } = s;
      s.cleanup();
      if (active) {
        blockClick();
        if (drop && drop.id !== dragged) commit(dragged, drop.id, drop.after);
      } else if (touch && armed) {
        blockClick();
        release?.(ev.clientX, ev.clientY);
      }
    };

    const cancel = (ev: PointerEvent) => {
      if (session.current && ev.pointerId === session.current.pointerId) session.current.cleanup();
    };
    const key = (ev: KeyboardEvent) => {
      if (ev.key === "Escape" && session.current) {
        if (session.current.active) blockClick();
        session.current.cleanup();
      }
    };
    const touchMove = (ev: TouchEvent) => {
      const s = session.current;
      if (s && s.touch && (s.armed || s.active) && ev.cancelable) ev.preventDefault();
    };

    const s: Session & { lastX: number; lastY: number } = {
      pointerId: e.pointerId,
      group,
      id,
      x: e.clientX,
      y: e.clientY,
      lastX: e.clientX,
      lastY: e.clientY,
      touch,
      armed: false,
      active: false,
      timer: null,
      drop: null,
      onDrop,
      onLongPressRelease,
      cleanup: () => {
        if (s.timer !== null) window.clearTimeout(s.timer);
        s.timer = null;
        window.clearInterval(autoScroll);
        window.removeEventListener("pointermove", move);
        window.removeEventListener("pointerup", up);
        window.removeEventListener("pointercancel", cancel);
        window.removeEventListener("keydown", key);
        window.removeEventListener("touchmove", touchMove);
        window.removeEventListener("blur", blur);
        document.body.classList.remove("nav-reordering");
        if (touch) lastTouch.current = Date.now();
        if (session.current === s) session.current = null;
        setState(null);
      },
    };
    const blur = () => s.cleanup();
    session.current = s;
    window.addEventListener("pointermove", move, { passive: false });
    window.addEventListener("pointerup", up);
    window.addEventListener("pointercancel", cancel);
    window.addEventListener("keydown", key);
    window.addEventListener("touchmove", touchMove, { passive: false });
    window.addEventListener("blur", blur);

    if (touch) {
      s.timer = window.setTimeout(() => {
        s.timer = null;
        if (session.current !== s) return;
        s.armed = true;
        window.getSelection()?.removeAllRanges();
        setState({ group, id, drop: null });
      }, 450);
    }
  };

  const classes = (group: string, id: string): string => {
    if (!state || state.group !== group) return "";
    const out: string[] = [];
    if (state.id === id) out.push("nav-reorder-dragging");
    if (state.drop && state.drop.id === id && state.id !== id) {
      out.push(axis === "x"
        ? (state.drop.after ? "nav-drop-right" : "nav-drop-left")
        : (state.drop.after ? "nav-drop-below" : "nav-drop-above"));
    }
    return out.join(" ");
  };

  const isTouchContextMenu = (e: ReactMouseEvent): boolean => {
    const native = e.nativeEvent as globalThis.MouseEvent & { pointerType?: string };
    return Boolean(session.current?.touch) || native.pointerType === "touch" ||
      (lastTouch.current > 0 && Date.now() - lastTouch.current < 800);
  };

  return { start, classes, isTouchContextMenu, suppress };
}

