const EDITABLE =
  'input, textarea, select, [contenteditable=""], [contenteditable="true"]';
const MENU = ".ctx-menu";

function targetElement(target: EventTarget | null): Element | null {
  const el = target as Element | null;
  if (!el) return null;
  if (typeof el.closest === "function") return el;
  return el.parentElement ?? null;
}

export function clearOutlineSelection(doc: Document): void {
  const selection = doc.defaultView?.getSelection();
  if (!selection || selection.rangeCount === 0) return;
  if (
    targetElement(selection.anchorNode)?.closest(EDITABLE) ||
    targetElement(selection.focusNode)?.closest(EDITABLE)
  ) {
    return;
  }
  selection.removeAllRanges();
}

/** Stop touch gestures from selecting display text behind or on outline menus. */
export function guardOutlineTouchSelection(
  doc: Document,
  root: HTMLElement,
  isMenuOpen: () => boolean,
) {
  let touch = false;

  const protectedTarget = (target: EventTarget | null): boolean => {
    const el = targetElement(target);
    if (!el || el.closest(EDITABLE)) return false;
    const tree = el.closest(".outline-tree");
    if (tree && root.contains(tree)) return true;
    return isMenuOpen() && !!el.closest(MENU);
  };

  const pointerDown = (ev: Event) => {
    const e = ev as PointerEvent;
    if (e.pointerType === "mouse") {
      touch = false;
      return;
    }
    if (e.pointerType === "touch" || e.pointerType === "pen") {
      touch = protectedTarget(e.target);
    }
  };
  const touchStart = (ev: Event) => {
    touch = protectedTarget(ev.target);
  };
  const selectStart = (ev: Event) => {
    if ((touch || (isMenuOpen() && isTouchLayout(doc))) && protectedTarget(ev.target)) {
      ev.preventDefault();
    }
  };
  const selectionChange = () => {
    if (!touch && !(isMenuOpen() && isTouchLayout(doc))) return;
    const selection = doc.defaultView?.getSelection();
    if (!selection || selection.isCollapsed || selection.rangeCount === 0) return;
    if (protectedTarget(selection.anchorNode) || protectedTarget(selection.focusNode)) {
      clearOutlineSelection(doc);
    }
  };
  const listeners: [string, (ev: Event) => void][] = [
    ["pointerdown", pointerDown],
    ["touchstart", touchStart],
    ["selectstart", selectStart],
    ["selectionchange", selectionChange],
  ];
  const options = (name: string) => ({ capture: true, passive: name !== "selectstart" });
  for (const [name, listener] of listeners) {
    doc.addEventListener(name, listener, options(name));
  }
  return {
    clearForMenu() {
      if (touch || isTouchLayout(doc)) {
        const selection = doc.defaultView?.getSelection();
        if (
          selection &&
          (protectedTarget(selection.anchorNode) || protectedTarget(selection.focusNode))
        ) {
          clearOutlineSelection(doc);
        }
      }
    },
    dispose() {
      for (const [name, listener] of listeners) {
        doc.removeEventListener(name, listener, options(name));
      }
    },
  };
}

function isTouchLayout(doc: Document): boolean {
  return (
    doc.documentElement.classList.contains("mobile-app") ||
    !!doc.defaultView?.matchMedia?.("(pointer: coarse)").matches
  );
}
