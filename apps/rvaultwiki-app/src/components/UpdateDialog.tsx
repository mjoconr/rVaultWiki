import { isPromptDialogOpen } from "./PromptDialog";
import { useCallback, useEffect, useRef, useState } from "react";
import { backend, errorText } from "../api";
import { platformInfo, updateProgressText } from "../hooks";
import type { UpdateProgress, UpdateStatus } from "../types";

/** Result line shown next to a manual "Check for updates" when there is nothing to install. */
export interface ManualCheck {
  busy: boolean;
  text: string;
}

export interface Updater {
  /** Newer signed desktop version, once one has been found. */
  status: UpdateStatus | null;
  /** The update dialog is showing. */
  open: boolean;
  /** The dialog was opened by a button press (not by the automatic startup check). */
  userInitiated: boolean;
  installing: boolean;
  error: string;
  progress: UpdateProgress | null;
  manualCheck: ManualCheck | null;
  /** Manual check (lock screen / Settings): opens the dialog when an update exists. */
  checkNow: () => void;
  install: () => void;
  /** "Later": closes the dialog (ignored while an install is running). */
  dismiss: () => void;
}

/**
 * One shared update state for the whole app. The startup check runs straight away
 * (desktop only) and, like a manual check, opens the centered update dialog when a newer
 * version exists. Background failures stay silent.
 */
export function useUpdater(): Updater {
  const [status, setStatus] = useState<UpdateStatus | null>(null);
  const [open, setOpen] = useState(false);
  const [userInitiated, setUserInitiated] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [error, setError] = useState("");
  const [progress, setProgress] = useState<UpdateProgress | null>(null);
  const [manualCheck, setManualCheck] = useState<ManualCheck | null>(null);
  const installingRef = useRef(false);

  useEffect(() => {
    let alive = true;
    void platformInfo().then((p) => {
      if (p.mobile || !alive) return;
      backend
        .checkForUpdate()
        .then((s) => {
          if (!alive || !s.available) return;
          setStatus(s);
          setUserInitiated(false);
          setOpen(true);
        })
        .catch(() => {});
    });
    return () => {
      alive = false;
    };
  }, []);

  const install = useCallback(() => {
    if (installingRef.current) return;
    installingRef.current = true;
    setInstalling(true);
    setError("");
    setProgress(null);
    void (async () => {
      let unlisten: (() => void) | null = null;
      try {
        unlisten = await backend.onUpdateProgress(setProgress).catch(() => null);
        await backend.installUpdate(); // relaunches on success
      } catch (e) {
        setError(errorText(e));
        installingRef.current = false;
        setInstalling(false);
      } finally {
        unlisten?.();
      }
    })();
  }, []);

  const checkNow = useCallback(() => {
    if (installingRef.current) return;
    setManualCheck({ busy: true, text: "" });
    void (async () => {
      try {
        const s = await backend.checkForUpdate();
        if (s.available) {
          setStatus(s);
          setError("");
          setUserInitiated(true);
          setOpen(true);
          setManualCheck(null);
        } else {
          setManualCheck({ busy: false, text: s.message ?? "You're on the latest version." });
        }
      } catch {
        setManualCheck({ busy: false, text: "Couldn't check for updates right now." });
      }
    })();
  }, []);

  const dismiss = useCallback(() => {
    if (installingRef.current) return;
    setOpen(false);
    setError("");
  }, []);

  return { status, open, userInitiated, installing, error, progress, manualCheck, checkNow, install, dismiss };
}

function progressPercent(p: UpdateProgress | null): number | null {
  if (p?.phase === "installing") return 100;
  if (p?.phase === "downloading" && p.total && p.total > 0) {
    return Math.min(100, Math.floor((p.downloaded * 100) / p.total));
  }
  return null;
}

/**
 * Centered "Update Available" dialog with Upgrade / Later. It is a fixed overlay, so it never
 * moves the lock screen or the editor underneath. Escape and a click outside mean "Later".
 */
export function UpdateDialog({ updater }: { updater: Updater }) {
  if (!updater.open || !updater.status?.available) return null;
  return <UpdateDialogBody updater={updater} status={updater.status} />;
}

function UpdateDialogBody({ updater: u, status }: { updater: Updater; status: UpdateStatus }) {
  const dialogRef = useRef<HTMLDivElement>(null);
  const upgradeRef = useRef<HTMLButtonElement>(null);
  const laterRef = useRef<HTMLButtonElement>(null);
  const dismissRef = useRef(u.dismiss);
  dismissRef.current = u.dismiss;
  const installingRef = useRef(u.installing);
  installingRef.current = u.installing;

  // Take focus when the dialog opens and give it back (e.g. to the password field) when it closes.
  // A dialog the app opened by itself at startup focuses "Later", so a stray Enter while you type
  // your password can never start an upgrade.
  useEffect(() => {
    const previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    (u.userInitiated ? upgradeRef.current : laterRef.current)?.focus();
    return () => {
      if (previous && document.contains(previous)) previous.focus();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (isPromptDialogOpen()) return;
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        if (!installingRef.current) dismissRef.current();
      } else if (e.key === "Tab" && dialogRef.current) {
        const items = Array.from(dialogRef.current.querySelectorAll<HTMLElement>("button:not(:disabled)"));
        if (items.length === 0) {
          e.preventDefault();
          return;
        }
        const first = items[0];
        const last = items[items.length - 1];
        const active = document.activeElement;
        if (!dialogRef.current.contains(active)) {
          e.preventDefault();
          first.focus();
        } else if (e.shiftKey && active === first) {
          e.preventDefault();
          last.focus();
        } else if (!e.shiftKey && active === last) {
          e.preventDefault();
          first.focus();
        }
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);

  const pct = progressPercent(u.progress);
  const notes = status.notes?.trim();
  const failed = u.error && !u.installing;
  return (
    <div className="modal-backdrop centered safe-area safe-area-dialog" onMouseDown={(e) => e.target === e.currentTarget && !u.installing && u.dismiss()}>
      <div ref={dialogRef} className="modal update-modal" role="alertdialog" aria-modal="true" aria-labelledby="update-dialog-title" aria-describedby="update-dialog-version">
        <div className="modal-head">
          <h2 id="update-dialog-title">Update Available</h2>
        </div>
        <div className="modal-body">
          <p className="update-title">
            <strong>rVaultWiki v{status.version}</strong> is ready to install.
          </p>
          <p id="update-dialog-version" className="muted update-version">
            {status.current_version ? "v" + status.current_version + " → " : ""}v{status.version}
          </p>
          {notes && <div className="update-notes">{notes}</div>}
          {failed && <p className="error update-error">{/^(the )?update failed/i.test(u.error) ? u.error : "Update failed: " + u.error}</p>}
          {u.installing && (
            <div className="update-progress" role="status" aria-live="polite">
              <div className="update-bar" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={pct ?? undefined}>
                <div className={"update-bar-fill" + (pct === null ? " indeterminate" : "")} style={pct === null ? undefined : { width: pct + "%" }} />
              </div>
              <p className="hint">{updateProgressText(u.progress)}</p>
              <p className="hint">Keep rVaultWiki open — it restarts by itself, then you unlock once.</p>
            </div>
          )}
          <div className="update-actions">
            {!u.installing && (
              <button ref={laterRef} type="button" className="subtle" onClick={u.dismiss}>
                Later
              </button>
            )}
            <button ref={upgradeRef} type="button" className="primary" onClick={u.install} disabled={u.installing}>
              {u.installing ? "Upgrading…" : failed ? "Retry Upgrade & Restart" : "Upgrade & Restart"}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
