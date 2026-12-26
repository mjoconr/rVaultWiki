// Multi-vault: the toolbar / lock-screen vault switcher and "Manage Vaults".
//
// Same model as rContact: every vault is its own encrypted file; switching
// saves pending edits, locks the open vault and shows the lock screen for the
// chosen one (with its own Touch ID / Face ID / PIN / master password). The
// app remembers the last opened vault and starts on it.
import { useCallback, useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { backend, errorText } from "../api";
import type { KnownVaults, VaultFile, VaultInfo } from "../types";

const NEW = "__new__";
const OPEN = "__open__";
const MANAGE = "__manage__";

/** Vault list + "which one to offer first", reloadable after changes. */
export function useKnownVaults(): { known: KnownVaults | null; reload: () => Promise<KnownVaults | null> } {
  const [known, setKnown] = useState<KnownVaults | null>(null);
  const reload = useCallback(async () => {
    try {
      const k = await backend.knownVaults();
      setKnown(k);
      return k;
    } catch {
      return null;
    }
  }, []);
  useEffect(() => {
    void reload();
  }, [reload]);
  return { known, reload };
}

/** Desktop: choose a .vault file anywhere on disk and add it to the list. */
export async function openExistingVault(): Promise<VaultFile | null> {
  const picked = await open({ multiple: false, directory: false, filters: [{ name: "rVaultWiki vault", extensions: ["vault"] }] });
  if (typeof picked !== "string") return null;
  return backend.addExistingVault(picked);
}

/**
 * Native dropdown of vaults with "New Vault…", "Open Existing Vault…" (desktop)
 * and "Manage Vaults…" at the bottom. Picking a vault calls `onSwitch`.
 */
export function VaultSwitcher(p: {
  current: VaultInfo;
  vaults: VaultFile[];
  onSwitch: (path: string) => void;
  onNew: () => void;
  onOpenExisting?: () => void;
  onManage: () => void;
  className?: string;
}) {
  const visible = p.vaults.filter((v) => !v.hidden);
  const hasCurrent = visible.some((v) => v.path === p.current.path);
  return (
    <select
      className={`vault-select ${p.className ?? ""}`}
      value={p.current.path}
      aria-label="Vault"
      title={`Vault: ${p.current.name}`}
      onChange={(e) => {
        const v = e.target.value;
        if (v === NEW) p.onNew();
        else if (v === OPEN) p.onOpenExisting?.();
        else if (v === MANAGE) p.onManage();
        else if (v !== p.current.path) p.onSwitch(v);
      }}
    >
      {!hasCurrent && <option value={p.current.path}>{p.current.name}</option>}
      {visible.map((v) => (
        <option key={v.path} value={v.path}>
          {v.path === p.current.path ? p.current.name : v.label}
        </option>
      ))}
      <option disabled value="">
        ──────────
      </option>
      <option value={NEW}>＋ New Vault…</option>
      {p.onOpenExisting && <option value={OPEN}>📂 Open Existing Vault…</option>}
      <option value={MANAGE}>Manage Vaults…</option>
    </select>
  );
}

function when(ms: number | null): string {
  if (!ms) return "never opened on this device";
  return `last opened ${new Date(ms).toLocaleString([], { dateStyle: "medium", timeStyle: "short" })}`;
}

/**
 * The vault list with Switch / Rename / Remove from list. Removing never
 * deletes a file: a vault in the app's folder is hidden (and can be restored
 * here), an external file is simply forgotten.
 */
export function VaultManager(p: {
  known: KnownVaults | null;
  reload: () => Promise<KnownVaults | null>;
  /** The vault that is unlocked now (null on the lock screen). */
  openPath: string | null;
  /** The vault selected on the lock screen, if any. */
  selectedPath?: string | null;
  onSwitch: (path: string) => void;
  /** The open vault was renamed (its new info). */
  onRenamedOpen?: (v: VaultInfo) => void;
  onNew?: () => void;
  onOpenExisting?: () => void;
}) {
  const [renaming, setRenaming] = useState<string | null>(null);
  const [label, setLabel] = useState("");
  const [confirmRemove, setConfirmRemove] = useState<string | null>(null);
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);
  const all = p.known?.vaults ?? [];
  const visible = all.filter((v) => !v.hidden);
  const hidden = all.filter((v) => v.hidden);

  const act = async (f: () => Promise<void>) => {
    setBusy(true);
    setErr("");
    try {
      await f();
      await p.reload();
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const saveRename = (v: VaultFile) =>
    act(async () => {
      const renamed = await backend.renameKnownVault(v.path, label);
      if (renamed) p.onRenamedOpen?.(renamed);
      setRenaming(null);
    });

  return (
    <div className="vault-manager">
      {visible.length === 0 && <p className="muted">No vaults on this device yet.</p>}
      <ul className="vault-list">
        {visible.map((v) => {
          const isOpen = v.path === p.openPath;
          const isSel = !p.openPath && v.path === p.selectedPath;
          return (
            <li key={v.path} className={isOpen || isSel ? "current" : ""}>
              {renaming === v.path ? (
                <form
                  className="row"
                  onSubmit={(e) => {
                    e.preventDefault();
                    void saveRename(v);
                  }}
                >
                  <input value={label} onChange={(e) => setLabel(e.target.value)} autoFocus aria-label="Vault name" />
                  <button className="primary" type="submit" disabled={busy || (isOpen && !label.trim())}>
                    Save
                  </button>
                  <button type="button" onClick={() => setRenaming(null)}>
                    Cancel
                  </button>
                </form>
              ) : (
                <div className="vault-row">
                  <div className="vault-main">
                    <b>{v.label}</b>
                    {isOpen && <span className="tag on">Open</span>}
                    {v.external && <span className="tag">Outside vault folder</span>}
                    {v.member ? (
                      <div className="small muted">Shared vault (member) — kept in private app storage</div>
                    ) : (
                      <div className="mono small muted vault-path" title={v.path}>
                        {v.path}
                      </div>
                    )}
                    <div className="small muted">{when(v.last_opened)}</div>
                  </div>
                  <div className="row wrap vault-actions">
                    {!isOpen && !isSel && (
                      <button className="primary" onClick={() => p.onSwitch(v.path)} disabled={busy}>
                        {p.openPath ? "Switch" : "Select"}
                      </button>
                    )}
                    <button
                      onClick={() => {
                        setRenaming(v.path);
                        setLabel(v.label);
                        setConfirmRemove(null);
                      }}
                      disabled={busy}
                      title={isOpen ? "Renames the vault (synced to your other devices)" : "Changes the name shown on this device"}
                    >
                      Rename
                    </button>
                    {!isOpen && (
                      <button className="danger" onClick={() => setConfirmRemove(v.path)} disabled={busy}>
                        Remove…
                      </button>
                    )}
                  </div>
                </div>
              )}
              {confirmRemove === v.path && (
                <div className="banner warn vault-confirm">
                  <span>
                    Remove <b>{v.label}</b> from this list?{" "}
                    {v.external
                      ? "The file stays where it is — you can add it again with Open Existing Vault…"
                      : "The vault file is not deleted — you can show it again below."}
                  </span>
                  <span className="row">
                    <button onClick={() => setConfirmRemove(null)}>Cancel</button>
                    <button
                      className="danger"
                      onClick={() =>
                        void act(async () => {
                          await backend.forgetVault(v.path);
                          setConfirmRemove(null);
                        })
                      }
                    >
                      Remove from List
                    </button>
                  </span>
                </div>
              )}
            </li>
          );
        })}
      </ul>
      {hidden.length > 0 && (
        <>
          <h4 className="vault-hidden-head">Removed from the list</h4>
          <ul className="vault-list">
            {hidden.map((v) => (
              <li key={v.path} className="vault-row">
                <div className="vault-main">
                  <span>{v.label}</span>
                  {!v.member && <div className="mono small muted vault-path">{v.path}</div>}
                </div>
                <button onClick={() => void act(() => backend.restoreVault(v.path))} disabled={busy}>
                  Show Again
                </button>
              </li>
            ))}
          </ul>
        </>
      )}
      {err && <p className="error">{err}</p>}
      {(p.onNew || p.onOpenExisting) && (
        <div className="row wrap vault-manager-actions">
          {p.onNew && <button onClick={p.onNew}>＋ New Vault…</button>}
          {p.onOpenExisting && <button onClick={p.onOpenExisting}>📂 Open Existing Vault…</button>}
        </div>
      )}
      {p.known?.folder && (
        <p className="hint">
          New vaults are created in <span className="mono">{p.known.folder}</span>. Each vault has its own master password,
          Touch ID / Face ID / PIN unlock and sync settings.
        </p>
      )}
    </div>
  );
}
