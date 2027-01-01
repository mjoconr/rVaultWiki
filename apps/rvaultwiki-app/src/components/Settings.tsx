import { useEffect, useState, type ReactNode } from "react";
import { save } from "@tauri-apps/plugin-dialog";
import { backend, errorText } from "../api";
import { syncIncompleteText, unreadableText } from "../lib/syncText";
import type { ImportSummary, InviteOutcome, LinkSettings, InspectReport, LockMode, QuickUnlockStatus, SyncConfigView, SyncReport, UiState, UnlinkedSecret, VaultInfo } from "../types";
import { Modal } from "./Modal";
import { confirmDialog } from "./PromptDialog";
import { InspectTable, ImportSummaryText } from "./InspectTable";
import { deviceAuthName, pickVpdoc } from "./LockScreen";
import { ConnectVaultDialog, InviteCard, PairDeviceDialog } from "./Pairing";
import { PasswordInput } from "./PasswordInput";
import { useIsMobileApp } from "../hooks";
import type { Updater } from "./UpdateDialog";
import { DeleteVaultDialog } from "./DeleteVaultDialog";
import { EmergencySheet } from "./EmergencySheet";
import { MEMBER_RESTRICTED_HINT, SharedMembersPanel } from "./SharedVaults";
import { MountedVaultsSettings } from "./MountedVaultsSettings";

type Tab = "general" | "vaults" | "mounts" | "sync" | "security" | "backup" | "about";

interface Props {
  updater: Updater;
  vault: VaultInfo;
  ui: UiState;
  activePageId: string | null;
  activeMountedVaultId?: string;
  activeMountedHome?: boolean;
  onMountedVaultsChanged?: () => void;
  initialTab?: Tab;
  lastSync: SyncReport | null;
  onUi: (ui: UiState) => void;
  onVault: (v: VaultInfo) => void;
  onSyncNow: () => Promise<SyncReport | undefined>;
  linkSettings: LinkSettings;
  onLinkSettings: (ls: LinkSettings) => void;
  onImported: (s: ImportSummary) => void;
  onClose: () => void;
  /** The Vaults tab: switch / rename / remove vaults, new / open existing. */
  vaultsPane?: ReactNode;
  /** The open vault's local copy was deleted (Danger Zone). */
  onVaultDeleted: (name: string) => void;
  /** Called after mounting/unmounting a shared vault or publishing sealed keys. */
  onMountsChanged?: () => void;
  onToast?: (msg: string) => void;
}

export function SettingsModal(p: Props) {
  const [tab, setTab] = useState<Tab>(p.initialTab ?? "general");
  return (
    <Modal title="Settings & Sync" onClose={p.onClose} wide>
      <div className="seg">
        {(
          [
            ["general", "General"],
            ["vaults", "Vaults"],
            ["mounts", "Shared Mounts"],
            ["sync", "Sync"],
            ["security", "Security"],
            ["backup", "Backup & Import"],
            ["about", "About"],
          ] as [Tab, string][]
        ).map(([k, label]) => (
          <button key={k} className={tab === k ? "active" : ""} onClick={() => setTab(k)}>
            {label}
          </button>
        ))}
      </div>
      {tab === "general" && <General {...p} />}
      {tab === "vaults" && (
        <div className="settings-pane">
          {p.vaultsPane}
          <DangerZone {...p} />
        </div>
      )}
      {tab === "mounts" && (
        <div className="settings-pane">
          <MountedVaultsSettings
            isMemberVault={p.vault.sync_role === "member"}
            onMountsChanged={() => p.onMountsChanged?.()}
            onToast={p.onToast}
          />
        </div>
      )}
      {tab === "sync" && <Sync {...p} />}
      {tab === "security" && <Security {...p} />}
      {tab === "backup" && <Backup {...p} />}
      {tab === "about" && <About updater={p.updater} />}
    </Modal>
  );
}

function DangerZone(p: Props) {
  const [open, setOpen] = useState(false);
  return (
    <section className="danger-zone">
      <h3>Danger Zone</h3>
      <p className="hint">
        Delete <b>{p.vault.name}</b> from this device: its encrypted file and its Touch ID / Face ID / PIN unlock. If the
        vault is synced, the copy on the server and on your other devices is not touched.
      </p>
      <button className="danger-outline" onClick={() => setOpen(true)}>
        Delete Vault from This Device…
      </button>
      {open && <DeleteVaultDialog vault={p.vault} onClose={() => setOpen(false)} onDeleted={p.onVaultDeleted} />}
    </section>
  );
}

function Msg({ ok, err }: { ok: string; err: string }) {
  return (
    <>
      {ok && <p className="ok">{ok}</p>}
      {err && <p className="error">{err}</p>}
    </>
  );
}

const CONTENT_SCALE_KEY = "rvw.contentScale";

function readContentScale(): number {
  try {
    const v = Number(localStorage.getItem(CONTENT_SCALE_KEY));
    if (v >= 0.8 && v <= 2) return v;
  } catch {
    // ignore storage errors
  }
  return 1;
}

function applyContentScale(v: number) {
  const clamped = Math.max(0.8, Math.min(2, Math.round(v * 10) / 10));
  document.documentElement.style.setProperty("--content-scale", String(clamped));
  try {
    localStorage.setItem(CONTENT_SCALE_KEY, String(clamped));
  } catch {
    // ignore storage errors
  }
  return clamped;
}

function ContentTextSize() {
  const [scale, setScale] = useState(readContentScale);
  const set = (v: number) => setScale(applyContentScale(v));
  return (
    <fieldset className="content-text-size">
      <legend>Content text size</legend>
      <p className="muted small">
        Scales the text of pages, the editor and outlines on this device. Toolbars, tabs and the sidebar stay the same size.
      </p>
      <div className="row gap-sm">
        <button type="button" onClick={() => set(scale - 0.1)} disabled={scale <= 0.8} aria-label="Smaller content text">
          A−
        </button>
        <input
          type="range"
          min={80}
          max={200}
          step={10}
          value={Math.round(scale * 100)}
          onChange={(e) => set(Number(e.target.value) / 100)}
          aria-label="Content text size"
        />
        <button type="button" onClick={() => set(scale + 0.1)} disabled={scale >= 2} aria-label="Larger content text">
          A+
        </button>
        <span className="content-text-size-value">{Math.round(scale * 100)}%</span>
        <button type="button" className="small" onClick={() => set(1)} disabled={scale === 1}>
          Reset
        </button>
      </div>
    </fieldset>
  );
}

function General(p: Props) {
  const [name, setName] = useState(p.vault.name);
  const [minutes, setMinutes] = useState(p.ui.auto_lock_minutes);
  const [lockMode, setLockMode] = useState<LockMode>(p.ui.lock_mode ?? "daily");
  const [secretMinutes, setSecretMinutes] = useState(p.ui.secret_unlock_minutes ?? 30);
  const clampMinutes = (n: number, fallback: number) => Math.max(1, Math.min(240, Math.round(n || fallback)));
  const [ok, setOk] = useState("");
  const [err, setErr] = useState("");
  const run = async (f: () => Promise<void>, msg: string) => {
    setOk("");
    setErr("");
    try {
      await f();
      setOk(msg);
    } catch (e) {
      setErr(errorText(e));
    }
  };
  return (
    <div className="settings-pane">
      <label>
        Vault name
        <span className="row">
          <input value={name} onChange={(e) => setName(e.target.value)} />
          <button onClick={() => void run(async () => p.onVault(await backend.renameVault(name)), "Vault renamed.")}>Rename</button>
        </span>
      </label>
      <ContentTextSize />
      <fieldset className="lock-mode">
        <legend>Vault lock</legend>
        <label className="check">
          <input
            type="radio"
            name="lock-mode"
            checked={lockMode === "daily"}
            onChange={() => {
              setLockMode("daily");
              void run(async () => p.onUi({ ...p.ui, lock_mode: "daily" }), "The vault now locks on a new day or when the app restarts.");
            }}
          />{" "}
          Daily (lock on a new day or app restart)
        </label>
        <label className="check">
          <input
            type="radio"
            name="lock-mode"
            checked={lockMode === "idle"}
            onChange={() => {
              setLockMode("idle");
              void run(
                async () => p.onUi({ ...p.ui, lock_mode: "idle", auto_lock_minutes: clampMinutes(minutes, 10) }),
                "The vault now locks after the idle timeout.",
              );
            }}
          />{" "}
          After idle timeout
        </label>
        {lockMode === "idle" && (
          <label>
            Lock automatically after (minutes idle)
            <span className="row">
              <input type="number" min={1} max={240} value={minutes} onChange={(e) => setMinutes(Number(e.target.value))} />
              <button onClick={() => void run(async () => p.onUi({ ...p.ui, lock_mode: "idle", auto_lock_minutes: clampMinutes(minutes, 10) }), "Saved.")}>
                Save
              </button>
            </span>
          </label>
        )}
      </fieldset>
      <label>
        Secret access timeout (without Face ID / Touch ID / PIN), minutes
        <span className="row">
          <input type="number" min={1} max={240} value={secretMinutes} onChange={(e) => setSecretMinutes(Number(e.target.value))} />
          <button onClick={() => void run(async () => p.onUi({ ...p.ui, secret_unlock_minutes: clampMinutes(secretMinutes, 30) }), "Saved.")}>
            Save
          </button>
        </span>
      </label>
      <p className="muted small">
        After you type the master password, secrets can be shown and copied for this long. Devices with Face ID, Touch ID or an app PIN confirm
        every secret instead.
      </p>
      {p.activePageId && (
        <button
          onClick={() => void run(async () => {
            if (p.activeMountedVaultId) {
              await backend.setDefaultPage(p.activePageId!, p.activeMountedVaultId);
              p.onMountedVaultsChanged?.();
            } else {
              p.onVault(await backend.setDefaultPage(p.activePageId!));
            }
          }, "This page is now the home page.")}
          disabled={p.activeMountedVaultId ? !!p.activeMountedHome : p.activePageId === p.vault.default_page_id}
        >
          ⌂ Make current page the home page
        </button>
      )}
      <label className="check">
        <input
          type="checkbox"
          checked={p.linkSettings.autolink_camelcase}
          onChange={(e) => {
            const on = e.target.checked;
            void run(async () => p.onLinkSettings(await backend.setAutolinkCamelcase(on)), on ? "CamelCase words are linked." : "CamelCase linking is off.");
          }}
        />{" "}
        Auto-link CamelCase words (WikiWords)
      </label>
      <p className="muted small">
        Words like <code>MyNewPage</code> become links as you type, even before that page exists (dashed underline). Click one to create and open the page.
      </p>
      {p.linkSettings.ignored_autolink_words.length > 0 && (
        <div className="chips" aria-label="Never auto-linked words">
          <span className="muted small">Never auto-linked:</span>
          {p.linkSettings.ignored_autolink_words.map((w) => (
            <span className="chip" key={w}>
              {w}
              <button
                aria-label={`Auto-link “${w}” again`}
                title="Auto-link again"
                onClick={() => void run(async () => p.onLinkSettings(await backend.setAutolinkWordIgnored(w, false)), `“${w}” can auto-link again.`)}
              >
                ×
              </button>
            </span>
          ))}
        </div>
      )}
      <p className="muted small">
        {p.vault.stats.pages} pages · {p.vault.stats.secrets} secrets · {p.vault.stats.attachments} attachments
      </p>
      <Msg ok={ok} err={err} />
    </div>
  );
}

function Sync(p: Props) {
  const [cfg, setCfg] = useState<SyncConfigView | null>(null);
  const [url, setUrl] = useState("");
  const [token, setToken] = useState("");
  const [ok, setOk] = useState("");
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);
  const [pairing, setPairing] = useState<"pair" | "code" | null>(null);
  const mobileApp = useIsMobileApp();

  const load = () =>
    backend
      .getSyncConfig()
      .then((c) => {
        setCfg(c);
        setUrl(c?.server_url ?? "https://");
      })
      .catch((e) => setErr(errorText(e)));
  useEffect(() => {
    void load();
  }, []);

  const saveCfg = async () => {
    setOk("");
    setErr("");
    try {
      await backend.setSyncConfig(url, token);
      setToken("");
      await load();
      p.onVault({ ...p.vault, has_sync: true });
      setOk("Sync settings saved.");
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const syncNow = async () => {
    setBusy(true);
    setOk("");
    setErr("");
    try {
      const r = await p.onSyncNow();
      if (r && r.rejected > 0) setErr(syncIncompleteText(r.rejected));
      else setOk("Synced.");
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const disconnect = async () => {
    if (!(await confirmDialog({
      title: "Stop syncing",
      message: "Stop syncing this vault on this computer? Nothing is deleted on the server.",
      okLabel: "Stop syncing",
      destructive: true,
    }))) return;
    try {
      await backend.clearSyncConfig();
      p.onVault({ ...p.vault, has_sync: false });
      await load();
      setOk("Sync turned off on this computer.");
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const applied = (o: InviteOutcome) => {
    void load();
    p.onVault(o.vault);
    const who = o.invite.label ? ` (${o.invite.label})` : "";
    const keys = o.shortcuts_cleared ? " Touch ID / Face ID / PIN shortcuts were turned off — set them up again under Security." : "";
    if (o.report) {
      setOk(`Connected to ${o.invite.server_url}${who} — pushed ${o.report.pushed} item${o.report.pushed === 1 ? "" : "s"}. Vault ID updated.${keys}`);
    } else {
      setOk(`Connected to ${o.invite.server_url}${who}, but the first sync didn't finish: ${o.sync_error ?? "unknown error"} It will retry automatically.${keys}`);
    }
  };

  return (
    <div className="settings-pane">
      <h4>Sync</h4>
      <p className="hint">Everything is encrypted on this device before it is sent. The server only ever stores scrambled data.</p>
      <Msg ok={ok} err={err} />
      {cfg ? (
        <div className="sync-status on">
          <div className="sync-status-text">
            <strong>● Syncing with {cfg.server_url}</strong>
            {p.lastSync && (
              <span className="muted small">
                Last sync: pulled {p.lastSync.pulled}, pushed {p.lastSync.pushed}
                {p.lastSync.conflict_copies > 0 && `, ${p.lastSync.conflict_copies} conflict copies created`}.
              </span>
            )}
            {p.lastSync && p.lastSync.rejected > 0 && <span className="error small">⚠ {syncIncompleteText(p.lastSync.rejected)}</span>}
            {(p.vault.unreadable_records > 0 || p.vault.newer_records > 0) && (
              <span className="error small">⚠ {unreadableText(p.vault.unreadable_records, p.vault.newer_records)}</span>
            )}
          </div>
          <div className="row wrap">
            <button className="primary" onClick={() => void syncNow()} disabled={busy}>
              {busy ? "Syncing…" : "Sync Now"}
            </button>
            <button className="danger" onClick={() => void disconnect()}>
              Turn off sync
            </button>
          </div>
          <p className="hint">Syncs automatically: shortly after unlocking, a few seconds after each change, when you return to the app, and every 2 minutes.</p>
        </div>
      ) : (
        <>
          <InviteCard onApplied={applied} />
          <div className="or-divider">Or configure manually</div>
        </>
      )}
      <h4>Server settings</h4>
      {!cfg && (
        <p className="hint">
          Run <code>rvault-sync-server</code> (rVaultSync, shared with rContact) on your own server, create a token with{" "}
          <code>rvault-sync-server token create &lt;vault-id&gt;</code>, and paste it here.
        </p>
      )}
      <label>
        Sync server address
        <input value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://sync.example.com" />
      </label>
      <label>
        Sync token {cfg?.has_token && <span className="muted">(saved — leave blank to keep)</span>}
        <input type="password" className="mono" value={token} onChange={(e) => setToken(e.target.value)} autoComplete="off" />
      </label>
      <label>
        Vault ID (needed to add this vault on another device)
        <span className="row">
          <input className="mono" readOnly value={p.vault.vault_id} onFocus={(e) => e.target.select()} />
          <button onClick={() => void navigator.clipboard?.writeText(p.vault.vault_id).then(() => setOk("Vault ID copied."))}>Copy</button>
        </span>
      </label>
      <div className="row wrap">
        <button className={cfg ? "" : "primary"} onClick={() => void saveCfg()}>
          Save Sync Settings
        </button>
      </div>
      <h4>Add another device</h4>
      <p className="hint">
        {mobileApp
          ? "Scan or paste a setup code from your computer to update this vault's sync server address and token."
          : "Show a QR code your iPhone scans to download this vault (still encrypted) and keep it in sync. The code holds the server address, vault ID and sync token — never your master password."}
      </p>
      <div className="row wrap">
        {!mobileApp && (
          <button className="primary" onClick={() => setPairing("pair")} disabled={!cfg}>
            📱 Pair iPhone (QR Code)
          </button>
        )}
        <button onClick={() => setPairing("code")}>{mobileApp ? "📷 Scan or Paste Setup Code" : "Paste Setup Code…"}</button>
      </div>
      {!cfg && <p className="hint">Save the sync server address and token first, then you can pair another device.</p>}
      {cfg && p.vault.sync_role !== "member" && <SharedMembersPanel />}
      {pairing === "pair" && <PairDeviceDialog onClose={() => setPairing(null)} notify={(m) => setOk(m)} />}
      {pairing === "code" && (
        <ConnectVaultDialog
          mode="existing"
          onClose={() => setPairing(null)}
          onApplied={() => {
            setPairing(null);
            void load();
            p.onVault({ ...p.vault, has_sync: true });
            setOk("Sync settings updated from the setup code.");
          }}
          onInviteApplied={(o) => {
            setPairing(null);
            applied(o);
          }}
        />
      )}
    </div>
  );
}

function Security(p: Props) {
  const mobileApp = useIsMobileApp();
  const [oldPw, setOldPw] = useState("");
  const [newPw, setNewPw] = useState("");
  const [newPw2, setNewPw2] = useState("");
  const [qu, setQu] = useState<QuickUnlockStatus | null>(null);
  const [quPw, setQuPw] = useState("");
  const [newPin, setNewPin] = useState("");
  const [newPin2, setNewPin2] = useState("");
  const [ok, setOk] = useState("");
  const [err, setErr] = useState("");
  // Bumped whenever the password fields are cleared, so their Show / Hide goes back to hidden.
  const [pwReset, setPwReset] = useState(0);
  const reload = () => backend.quickUnlockStatus().then(setQu).catch(() => setQu(null));
  useEffect(() => {
    void reload();
  }, []);
  // Mac: "Touch ID" / "Apple Watch" / "Mac Password" come from the system prompt.
  const macAuth = !mobileApp && !!qu?.biometric;
  const deviceName = deviceAuthName(qu?.biometric ?? null, mobileApp);

  const run = async (f: () => Promise<void>, msg: string) => {
    setOk("");
    setErr("");
    try {
      await f();
      setOk(msg);
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const change = async () => {
    setOk("");
    setErr("");
    if (newPw.length < 8) return setErr("Please use at least 8 characters.");
    if (newPw !== newPw2) return setErr("The new passwords don't match.");
    const hadShortcuts = !!(qu?.enabled || qu?.pin_enabled);
    try {
      await backend.changePassword(oldPw, newPw);
      setOldPw("");
      setNewPw("");
      setNewPw2("");
      setPwReset((n) => n + 1);
      await reload();
      const parts = ["Password changed."];
      if (hadShortcuts) parts.push(`${deviceName} and PIN unlock were turned off on this device — turn them on again below.`);
      if (p.vault.has_sync) parts.push("Other devices will need the new password after their next sync.");
      setOk(parts.join(" "));
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const setQuick = (enabled: boolean) =>
    run(async () => {
      await backend.setQuickUnlock(enabled, enabled ? quPw : undefined);
      setQuPw("");
      setPwReset((n) => n + 1);
      await reload();
    }, enabled ? `${deviceName} unlock is on for this vault on this device.` : `${deviceName} unlock is off — the stored key was deleted.`);

  const setPin = (on: boolean) => {
    if (on) {
      setOk("");
      if (!/^\d{4,12}$/.test(newPin)) return setErr("The PIN must be 4–12 digits (6 or more is recommended).");
      if (newPin !== newPin2) return setErr("The two PINs don't match.");
    }
    return run(async () => {
      await backend.setUnlockPin(on ? quPw : null, on ? newPin : null);
      setQuPw("");
      setPwReset((n) => n + 1);
      setNewPin("");
      setNewPin2("");
      await reload();
    }, on ? "App PIN is set for this vault on this device." : "App PIN removed.");
  };

  const heading = mobileApp
    ? "Face ID & PIN"
    : macAuth && qu?.biometric !== "Mac Password"
      ? "Touch ID / Apple Watch & PIN"
      : "Quick Unlock & PIN";

  return (
    <div className="settings-pane">
      <h4>Change master password</h4>
      <PasswordInput placeholder="Current password" aria-label="Current password" value={oldPw} onChange={(e) => setOldPw(e.target.value)} autoComplete="current-password" resetKey={pwReset} />
      <PasswordInput placeholder="New password (8+ characters)" aria-label="New password" value={newPw} onChange={(e) => setNewPw(e.target.value)} autoComplete="new-password" resetKey={pwReset} />
      <PasswordInput placeholder="Repeat new password" aria-label="Repeat new password" value={newPw2} onChange={(e) => setNewPw2(e.target.value)} autoComplete="new-password" resetKey={pwReset} />
      <button onClick={() => void change()} disabled={!oldPw || !newPw}>
        Change Password
      </button>
      <h4>{heading}</h4>
      {qu && !qu.supported && <p className="muted">Not available on this system.</p>}
      {qu?.supported && (
        <>
          <p className="hint">
            {mobileApp
              ? `Open this vault without typing the master password. The vault key is kept in this iPhone's Keychain (this device only — never iCloud or backups) and is only released after ${deviceName}. Your master password still works and is needed again after a password change.`
              : macAuth
                ? `Open this vault without typing the master password. The vault key is kept in the macOS Keychain and is only released after ${deviceName === "Touch ID / Apple Watch" ? "Touch ID or your Apple Watch (double-click its side button)" : deviceName}, with your Mac login password as the fallback. Your master password still works and is needed again after a password change.`
                : "Keeps this vault's key in the system keychain so you can unlock without typing the password on this computer. Anyone who can log in to this computer account could open the vault — only turn this on for a device you alone use."}
          </p>
          {!(qu.enabled && qu.pin_enabled) && (
            <label>
              Master password (to turn unlock shortcuts on)
              <PasswordInput value={quPw} onChange={(e) => setQuPw(e.target.value)} autoComplete="current-password" resetKey={pwReset} />
            </label>
          )}
          <div className="security-sub">
            <strong>{mobileApp || macAuth ? `Unlock with ${deviceName}` : "Quick Unlock"}</strong> — {qu.enabled ? "On" : "Off"}
          </div>
          {qu.enabled ? (
            <button className="danger" onClick={() => void setQuick(false)}>
              Turn {deviceName} Unlock Off
            </button>
          ) : (
            <button onClick={() => void setQuick(true)} disabled={!quPw}>
              Turn {deviceName} Unlock On
            </button>
          )}
          <div className="security-sub">
            <strong>App PIN</strong> — {qu.pin_enabled ? "Set" : "Off"}
          </div>
          <p className="hint">An optional 4–12 digit PIN just for rVaultWiki on this device. Five wrong PINs turn it off and the master password is needed.</p>
          {qu.pin_enabled ? (
            <button onClick={() => void setPin(false)}>Remove App PIN</button>
          ) : (
            <>
              <span className="row">
                <input
                  type="password"
                  inputMode="numeric"
                  pattern="[0-9]*"
                  autoComplete="off"
                  maxLength={12}
                  placeholder="New PIN"
                  aria-label="New PIN"
                  className="pin-input"
                  value={newPin}
                  onChange={(e) => setNewPin(e.target.value.replace(/\D+/g, ""))}
                />
                <input
                  type="password"
                  inputMode="numeric"
                  pattern="[0-9]*"
                  autoComplete="off"
                  maxLength={12}
                  placeholder="Repeat PIN"
                  aria-label="Repeat PIN"
                  className="pin-input"
                  value={newPin2}
                  onChange={(e) => setNewPin2(e.target.value.replace(/\D+/g, ""))}
                />
              </span>
              <button onClick={() => void setPin(true)} disabled={!quPw || newPin.length < 4}>
                Set App PIN
              </button>
            </>
          )}
        </>
      )}
      <Msg ok={ok} err={err} />
      <UnlinkedSecrets />
    </div>
  );
}

function Backup(p: Props) {
  const mobileApp = useIsMobileApp();
  const [ok, setOk] = useState("");
  const [err, setErr] = useState("");
  const [src, setSrc] = useState("");
  const [report, setReport] = useState<InspectReport | null>(null);
  const [summary, setSummary] = useState<ImportSummary | null>(null);
  const [busy, setBusy] = useState(false);
  const [sheet, setSheet] = useState(false);

  const backup = async () => {
    setOk("");
    setErr("");
    const stamp = new Date().toISOString().slice(0, 10);
    const dest = await save({ defaultPath: `${p.vault.name.replace(/[^\w-]+/g, "_")}-${stamp}.vault`, filters: [{ name: "rVaultWiki vault", extensions: ["vault"] }] });
    if (!dest) return;
    try {
      await backend.exportVaultBackup(dest);
      setOk("Encrypted backup saved. It opens with the same master password.");
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const choose = async () => {
    setErr("");
    setSummary(null);
    const path = await pickVpdoc();
    if (!path) return;
    setSrc(path);
    try {
      setReport(await backend.inspectVpdoc(path));
    } catch (e) {
      setErr(errorText(e));
      setReport(null);
    }
  };

  const doImport = async () => {
    setBusy(true);
    setErr("");
    try {
      const out = await backend.importVpdocIntoOpen(src);
      setSummary(out.summary);
      p.onVault(out.vault);
      p.onImported(out.summary);
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const sheetView = sheet && <EmergencySheet vault={p.vault} onClose={() => setSheet(false)} />;
  const member = p.vault.sync_role === "member";

  if (member) {
    return (
      <div className="settings-pane">
        <h4>Backup &amp; recovery</h4>
        <p className="hint">{MEMBER_RESTRICTED_HINT}</p>
        <div className="row wrap">
          <button onClick={() => setSheet(true)}>🖨 Print Emergency Sheet</button>
        </div>
        {sheetView}
      </div>
    );
  }

  if (mobileApp) {
    return (
      <div className="settings-pane">
        <h4>Backup &amp; recovery</h4>
        <p className="hint">
          The emergency sheet holds everything needed to recover this vault except the master password, which you write by
          hand.
        </p>
        <div className="row wrap">
          <button onClick={() => setSheet(true)}>🖨 Print Emergency Sheet</button>
        </div>
        <p className="hint">
          Encrypted backups and VoodooPad import are in the desktop app. Changes made here reach your computer through sync, so back up
          from there.
        </p>
        {sheetView}
      </div>
    );
  }

  return (
    <div className="settings-pane">
      <h4>Backup &amp; recovery</h4>
      <p className="hint">
        The backup is a copy of the encrypted vault file — it opens with the same master password. Keep it on a USB stick
        or another computer. The emergency sheet holds everything except the password, which you write by hand.
      </p>
      <div className="row wrap">
        <button onClick={() => void backup()}>💾 Save Encrypted Backup…</button>
        <button onClick={() => setSheet(true)}>🖨 Print Emergency Sheet</button>
      </div>
      <h4>Import VoodooPad document into this vault</h4>
      <p className="hint">Pages whose names already exist are imported as “Name (2)”. The .vpdoc itself is never changed.</p>
      <button onClick={() => void choose()}>Choose .vpdoc…</button>
      {report && <InspectTable report={report} />}
      {report && !summary && (
        <button className="primary" onClick={() => void doImport()} disabled={busy}>
          {busy ? "Importing…" : `Import ${report.pages} pages`}
        </button>
      )}
      {summary && (
        <p className="ok">
          <ImportSummaryText s={summary} />
        </p>
      )}
      <Msg ok={ok} err={err} />
      {sheetView}
    </div>
  );
}

function About({ updater }: { updater: Updater }) {
  const mobileApp = useIsMobileApp();
  const [version, setVersion] = useState("");
  useEffect(() => {
    backend.appVersion().then(setVersion).catch(() => {});
  }, []);
  const check = updater.manualCheck;
  return (
    <div className="settings-pane">
      <p>
        <b>rVaultWiki</b> {version && "v" + version} — encrypted, syncing personal wiki.
      </p>
      <p className="muted small">MIT licensed · Copyright © 2026 Michael O'Connor</p>
      {mobileApp && <p className="hint">Updates for the iPhone app come through TestFlight / the App Store.</p>}
      <div className="row" hidden={mobileApp}>
        <button onClick={updater.checkNow} disabled={!!check?.busy || updater.installing}>
          {check?.busy ? "Checking…" : "Check for Updates"}
        </button>
      </div>
      {check && !check.busy && !updater.status?.available && <p className="muted">{check.text}</p>}
    </div>
  );
}


/** Vault-wide check: secrets that no page links to (easy to lose track of). */
function UnlinkedSecrets() {
  const [list, setList] = useState<UnlinkedSecret[] | null>(null);
  useEffect(() => {
    backend.listUnlinkedSecrets().then(setList).catch(() => setList(null));
  }, []);
  if (!list) return null;
  return (
    <>
      <h4>Secrets not linked in a page</h4>
      {list.length === 0 ? (
        <p className="hint">Every stored secret is linked from its page.</p>
      ) : (
        <>
          <p className="hint">
            These secrets are stored but no page text points to them. Open the page, then in its Secrets drawer press “Insert link”. A secret whose page was deleted on another device shows “page missing”.
          </p>
          <ul className="secret-list">
            {list.map((u) => (
              <li key={u.id}>
                <b>{u.label}</b> <span className="muted small">{u.page_title ? `on “${u.page_title}”` : "page missing"}</span>
              </li>
            ))}
          </ul>
        </>
      )}
    </>
  );
}
