import { useId, useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import { Modal } from "./Modal";

export interface PromptTextOptions {
  title: string;
  placeholder?: string;
  defaultValue?: string;
  okLabel?: string;
}

export interface ConfirmDialogOptions {
  title: string;
  message: string;
  okLabel?: string;
  destructive?: boolean;
}

interface BaseRequest {
  id: number;
  title: string;
  okLabel?: string;
  cancel: () => void;
}

interface PromptRequest extends BaseRequest {
  kind: "prompt";
  placeholder?: string;
  defaultValue?: string;
  resolve: (value: string | null) => void;
}

interface ConfirmRequest extends BaseRequest {
  kind: "confirm";
  message: string;
  destructive?: boolean;
  resolve: (ok: boolean) => void;
}

type Request = PromptRequest | ConfirmRequest;

let queue: Request[] = [];
let mounted = false;
let nextId = 0;
let previousFocus: HTMLElement | null = null;
const listeners = new Set<() => void>();

function emit() {
  listeners.forEach((l) => l());
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function current() {
  return queue[0] ?? null;
}

/** True while an in-app prompt or confirmation is open; global shortcuts should ignore keys then. */
export function isPromptDialogOpen(): boolean {
  return queue.length > 0;
}

let restoringFocus = false;
function restoreFocus() {
  const previous = previousFocus;
  previousFocus = null;
  restoringFocus = true;
  try {
    if (previous && document.contains(previous)) previous.focus();
  } finally {
    restoringFocus = false;
  }
}

function enqueue(req: Request): boolean {
  if (!mounted) return false;
  if (queue.length === 0) {
    previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  }
  queue = [...queue, req];
  emit();
  return true;
}

function remove(req: Request): boolean {
  if (!queue.includes(req)) return false;
  queue = queue.filter((r) => r !== req);
  if (queue.length === 0) restoreFocus();
  emit();
  return true;
}

/** Ask for a line of text. Resolves null when the user cancels. */
export function promptText(opts: PromptTextOptions): Promise<string | null> {
  return new Promise((resolve) => {
    const req: PromptRequest = {
      ...opts,
      id: ++nextId,
      kind: "prompt",
      resolve: (value) => {
        if (remove(req)) resolve(value);
      },
      cancel: () => req.resolve(null),
    };
    if (!enqueue(req)) resolve(null);
  });
}

/** Ask for confirmation. Resolves false when the user cancels or the vault locks. */
export function confirmDialog(opts: ConfirmDialogOptions): Promise<boolean> {
  return new Promise((resolve) => {
    const req: ConfirmRequest = {
      ...opts,
      id: ++nextId,
      kind: "confirm",
      resolve: (ok) => {
        if (remove(req)) resolve(ok);
      },
      cancel: () => req.resolve(false),
    };
    if (!enqueue(req)) resolve(false);
  });
}

function DialogBody({ req }: { req: Request }) {
  const [value, setValue] = useState(req.kind === "prompt" ? (req.defaultValue ?? "") : "");
  const valueRef = useRef(value);
  valueRef.current = value;
  const hostRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const okRef = useRef<HTMLButtonElement>(null);
  const inputId = useId();

  const accept = () => {
    if (req.kind === "prompt") req.resolve(valueRef.current);
    else req.resolve(true);
  };
  const actions = useRef({ accept, cancel: req.cancel });
  actions.current = { accept, cancel: req.cancel };

  useLayoutEffect(() => {
    const initial = () =>
      req.kind === "prompt" ? inputRef.current : req.destructive ? cancelRef.current : okRef.current;

    const focusables = () =>
      Array.from(hostRef.current?.querySelectorAll<HTMLElement>("button:not(:disabled), input:not(:disabled)") ?? []);

    const focusInitial = () => {
      initial()?.focus();
      if (req.kind === "prompt") inputRef.current?.select();
    };
    focusInitial();

    const onKeyDown = (e: KeyboardEvent) => {
      // Let an input method use Enter and Escape while composing text.
      if (e.isComposing || e.keyCode === 229) return;
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopImmediatePropagation();
        actions.current.cancel();
      } else if (e.key === "Enter") {
        e.preventDefault();
        e.stopImmediatePropagation();
        if (e.repeat) return;
        const target = e.target instanceof HTMLElement ? e.target : null;
        if (target?.closest("[data-dialog-cancel]")) actions.current.cancel();
        else actions.current.accept();
      } else if (e.key === "Tab") {
        e.preventDefault();
        e.stopImmediatePropagation();
        const items = focusables();
        if (items.length === 0) return;
        const index = items.indexOf(document.activeElement as HTMLElement);
        const next = e.shiftKey
          ? index <= 0 ? items.length - 1 : index - 1
          : index < 0 || index === items.length - 1 ? 0 : index + 1;
        items[next]?.focus();
      }
    };

    const onFocusIn = (e: FocusEvent) => {
      const host = hostRef.current;
      if (restoringFocus) return;
      if (host && e.target instanceof Node && !host.contains(e.target)) initial()?.focus();
    };

    window.addEventListener("keydown", onKeyDown, true);
    document.addEventListener("focusin", onFocusIn, true);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      document.removeEventListener("focusin", onFocusIn, true);
    };
  }, [req]);

  return (
    <div
      ref={hostRef}
      className="prompt-dialog-host"
    >
      <Modal title={req.title} onClose={req.cancel} className="prompt-dialog">
        <form
          className="prompt-dialog-form"
          onSubmit={(e) => {
            e.preventDefault();
            accept();
          }}
        >
          {req.kind === "prompt" ? (
            <input
              id={inputId}
              ref={inputRef}
              type="text"
              autoFocus
              autoComplete="off"
              aria-label={req.title}
              placeholder={req.placeholder}
              value={value}
              onChange={(e) => {
                valueRef.current = e.target.value;
                setValue(e.target.value);
              }}
            />
          ) : (
            <p className="prompt-dialog-message">{req.message}</p>
          )}
          <div className="row end">
            <button ref={cancelRef} type="button" data-dialog-cancel onClick={req.cancel}>
              Cancel
            </button>
            <button
              ref={okRef}
              type="submit"
              className={req.kind === "confirm" && req.destructive ? "danger" : "primary"}
            >
              {req.okLabel ?? "OK"}
            </button>
          </div>
        </form>
      </Modal>
    </div>
  );
}

/** Mount once while the vault is unlocked. Locking or unmounting cancels pending dialogs. */
export function PromptDialogHost() {
  const req = useSyncExternalStore(subscribe, current, current);

  useLayoutEffect(() => {
    mounted = true;
    return () => {
      mounted = false;
      previousFocus = null;
      [...queue].forEach((r) => r.cancel());
    };
  }, []);

  return req ? <DialogBody key={req.id} req={req} /> : null;
}
