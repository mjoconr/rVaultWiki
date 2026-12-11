import { useEffect, useLayoutEffect, useRef, useState } from "react";

export interface MenuItem {
  label: string;
  onClick?: () => void;
  disabled?: boolean;
  /** Draw a divider above this item. */
  separator?: boolean;
  /** Keyboard shortcut shown at the right (e.g. `⌘L`). */
  hint?: string;
}

interface Props {
  x: number;
  y: number;
  items: MenuItem[];
  onClose: () => void;
}

const MARGIN = 6;

/**
 * A small native-feeling dropdown opened at the pointer. It follows the
 * system light/dark theme, stays inside the window, and closes on Escape,
 * an outside click, scrolling, resizing or choosing an item.
 */
export function ContextMenu({ x, y, items, onClose }: Props) {
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState({ left: x, top: y });
  const [active, setActive] = useState(-1);

  // Keep the menu fully on screen (measure, then clamp).
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const w = el.offsetWidth;
    const h = el.offsetHeight;
    const left = Math.max(MARGIN, Math.min(x, window.innerWidth - w - MARGIN));
    const top = Math.max(MARGIN, Math.min(y, window.innerHeight - h - MARGIN));
    setPos({ left, top });
    el.focus();
  }, [x, y, items]);

  useEffect(() => {
    const close = () => onClose();
    const onDown = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) onClose();
    };
    window.addEventListener("mousedown", onDown, true);
    window.addEventListener("contextmenu", onDown, true);
    window.addEventListener("resize", close);
    window.addEventListener("blur", close);
    window.addEventListener("scroll", close, true);
    return () => {
      window.removeEventListener("mousedown", onDown, true);
      window.removeEventListener("contextmenu", onDown, true);
      window.removeEventListener("resize", close);
      window.removeEventListener("blur", close);
      window.removeEventListener("scroll", close, true);
    };
  }, [onClose]);

  const enabled = items.map((it, i) => (it.disabled ? -1 : i)).filter((i) => i >= 0);
  const move = (dir: 1 | -1) => {
    if (enabled.length === 0) return;
    const at = enabled.indexOf(active);
    const next = at < 0 ? (dir === 1 ? 0 : enabled.length - 1) : (at + dir + enabled.length) % enabled.length;
    setActive(enabled[next]);
  };
  const run = (it: MenuItem) => {
    if (it.disabled) return;
    onClose();
    it.onClick?.();
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      onClose();
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      move(1);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      move(-1);
    } else if (e.key === "Enter" && active >= 0) {
      e.preventDefault();
      run(items[active]);
    }
  };

  return (
    <div className="ctx-menu" role="menu" ref={ref} tabIndex={-1} style={pos} onKeyDown={onKeyDown} onContextMenu={(e) => e.preventDefault()}>
      {items.map((it, i) => (
        <div key={i}>
          {it.separator && <div className="ctx-sep" role="separator" />}
          <button
            role="menuitem"
            className={`ctx-item ${active === i ? "active" : ""}`}
            disabled={it.disabled}
            onMouseEnter={() => setActive(i)}
            onClick={() => run(it)}
          >
            {it.label}
            {it.hint && <span className="ctx-hint">{it.hint}</span>}
          </button>
        </div>
      ))}
    </div>
  );
}
