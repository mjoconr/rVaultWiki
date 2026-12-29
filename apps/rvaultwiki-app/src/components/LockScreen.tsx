import { useEffect, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { backend, errorText } from "../api";
import type { ImportSummary, InspectReport, KnownVaults, QuickUnlockStatus, VaultFile, VaultInfo } from "../types";
import { platformInfo, useIsMobileApp } from "../hooks";
import { Modal } from "./Modal";
import { PasswordInput } from "./PasswordInput";
import { JoinSharedVaultDialog } from "./SharedVaults";
import { InspectTable } from "./InspectTable";
import { ConnectVaultDialog } from "./Pairing";
import { AvailableVaultsSection, openExistingVault, useAvailableVaults, VaultManager } from "./Vaults";

type Dialog = "new" | "join" | "shared" | "import" | "connect" | "manage" | null;

/** Vault paths that already had their automatic Touch ID / Face ID prompt this app session. */
const autoPrompted = new Set<string>();

/** Let the lock screen offer Touch ID / Face ID automatically again for `path` (after an explicit vault switch). */
export function allowAutoPrompt(path: string) {
  autoPrompted.delete(path);
}

/**
 * Button text for the device unlock: "Unlock with Face ID / Passcode" on iPhone,
 * "Unlock with Touch ID / Apple Watch" (or Apple Watch / Mac Password) on a Mac,
 * and the generic "Quick Unlock" for the Windows / Linux keychain.
 */
export function deviceUnlockLabel(biometric: string | null, mobile: boolean): string {
  if (!biometric) return "⚡ Quick Unlock";
  if (!mobile) return biometric === "Touch ID" ? "🔐 Unlock with Touch ID / Apple Watch" : `🔐 Unlock with ${biometric}`;
  return biometric === "Passcode" ? "🔐 Unlock with Passcode" : `🔐 Unlock with ${biometric} / Passcode`;
}

/** Wording for the device prompt in Settings and the "next time" checkbox. */
export function deviceAuthName(biometric: string | null, mobile: boolean): string {
  if (!biometric) return "Quick Unlock";
  if (mobile) return biometric === "Passcode" ? "iPhone passcode" : `${biometric} / Passcode`;
  return biometric === "Touch ID" ? "Touch ID / Apple Watch" : biometric;
}

/** The lock screen only offers "Check for updates"; the update dialog itself lives in App. */
export interface LockScreenUpdate {
  installing: boolean;
  manualCheck: { busy: boolean; text: string } | null;
  onCheck: () => void;
}

export function LockScreen(props: {
  preselect: string | null;
  onUnlocked: (v: VaultInfo, imported?: ImportSummary) => void;
  update?: LockScreenUpdate;
}) {
  const [vaults, setVaults] = useState<VaultFile[]>([]);
  const [known, setKnown] = useState<KnownVaults | null>(null);
  const { available, reload: reloadAvailable } = useAvailableVaults();
  const [path, setPath] = useState("");
  const [pw, setPw] = useState("");
  const [pin, setPin] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const [dialog, setDialog] = useState<Dialog>(null);
  const mobileApp = useIsMobileApp();
  const [quick, setQuick] = useState<QuickUnlockStatus | null>(null);
  const [usePassword, setUsePassword] = useState(false);
  const [remember, setRemember] = useState(false);
  const busyRef = useRef(false);
  const [appVersion, setAppVersion] = useState("");
  // Desktop only: iPhone builds update through TestFlight / the App Store.
  const showUpdates = !mobileApp && !!props.update;
  const up = showUpdates ? props.update : undefined;

  useEffect(() => {
    if (!showUpdates) return;
    backend.appVersion().then(setAppVersion).catch(() => {});
  }, [showUpdates]);

  const quickEnabled = !!quick?.supported && quick.enabled;
  const pinEnabled = !!quick?.supported && quick.pin_enabled;
  // Mac: the desktop reports "Touch ID" / "Apple Watch" / "Mac Password" for its system prompt.
  const macAuth = !mobileApp && !!quick?.supported && !!quick.biometric;
  // iPhone: when a shortcut is set up, lead with it and tuck the master password away.
  const shortcutFirst = mobileApp && (quickEnabled || pinEnabled) && !usePassword;

  /** Reload the vault list; select `prefer` (or keep the current choice, else the last opened vault). */
  const loadVaults = async (prefer: string | null, first = false): Promise<KnownVaults | null> => {
    try {
      const k = await backend.knownVaults();
      const vs = k.vaults.filter((v) => !v.hidden);
      setKnown(k);
      setVaults(vs);
      setPath((cur) => {
        const ok = (p: string | null | undefined): p is string => !!p && vs.some((v) => v.path === p);
        return ok(prefer) ? prefer : !first && ok(cur) ? cur : ok(k.last_path) ? k.last_path : (vs[0]?.path ?? "");
      });
      // First run on a computer: start a vault. On iPhone, pairing is the usual first step.
      if (first && k.vaults.length === 0) void platformInfo().then((p) => !p.mobile && setDialog((d) => d ?? "new"));
      return k;
    } catch (e) {
      setErr(errorText(e));
      return null;
    }
  };

  useEffect(() => {
    // Start on the vault being switched to, else the last opened one.
    void loadVaults(props.preselect, true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [props.preselect]);

  const addExisting = async () => {
    setErr("");
    try {
      const added = await openExistingVault();
      if (added) await loadVaults(added.path);
    } catch (e) {
      setErr(errorText(e));
    }
  };

  useEffect(() => {
    setQuick(null);
    setUsePassword(false);
    setPin("");
    if (!path) return;
    let alive = true;
    backend
      .quickUnlockStatus(path)
      .then((s) => alive && setQuick(s))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [path]);

  const run = async (f: () => Promise<VaultInfo>, onFail?: (e: unknown) => string) => {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setErr("");
    try {
      props.onUnlocked(await f());
    } catch (e) {
      setErr(onFail ? onFail(e) : errorText(e));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  const quickUnlock = () =>
    run(
      () => backend.quickUnlockVault(path),
      (e) => `${errorText(e)} You can always unlock with the master password.`,
    );

  const pinUnlock = () =>
    run(async () => {
      try {
        return await backend.pinUnlockVault(path, pin);
      } finally {
        setPin("");
        // A wiped PIN (too many tries) changes what the screen should offer.
        backend.quickUnlockStatus(path).then(setQuick).catch(() => {});
      }
    });

  // Offer Face ID (iPhone) or Touch ID / Apple Watch (Mac) once, automatically,
  // when the lock screen opens. The password form stays usable underneath, and
  // a cancelled prompt just leaves the button to try again. A Mac without Touch
  // ID or a Watch (password-only prompt) is never auto-prompted.
  useEffect(() => {
    const auto = mobileApp || quick?.biometric === "Touch ID" || quick?.biometric === "Apple Watch";
    if (!auto || !quickEnabled || !quick?.biometric || autoPrompted.has(path)) return;
    autoPrompted.add(path);
    void quickUnlock();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [mobileApp, quickEnabled, quick, path]);

  const unlock = () => {
    if (!path || !pw) return;
    const typed = pw;
    const turnOnQuick = remember && !!quick?.supported && !quick.enabled;
    return run(async () => {
      const v = await backend.openVault(path, typed);
      setPw("");
      if (turnOnQuick) {
        // Best effort: a cancelled Touch ID / Face ID prompt just leaves it off (Settings can retry).
        await backend.setQuickUnlock(true, typed).catch(() => {});
      }
      return v;
    });
  };

  const pinField = (
    <div className="pin-unlock">
      <label>
        App PIN
        <input
          type="password"
          inputMode="numeric"
          pattern="[0-9]*"
          autoComplete="off"
          maxLength={12}
          className="pin-input"
          value={pin}
          onChange={(e) => setPin(e.target.value.replace(/\D+/g, ""))}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !shortcutFirst) {
              e.preventDefault();
              if (pin.length >= 4) void pinUnlock();
            }
          }}
        />
      </label>
      <button
        className={`big quick-unlock${shortcutFirst && !quickEnabled ? " primary" : ""}`}
        type="button"
        onClick={() => void pinUnlock()}
        disabled={busy || pin.length < 4}
      >
        🔢 Unlock with PIN
      </button>
    </div>
  );

  return (
    <div className="lock-screen safe-area">
      <div className="lock-card">
        <div className="lock-brand">
          <span className="lock-logo">🔐</span>
          <div>
            <h1>rVaultWiki</h1>
            <p className="muted">Encrypted personal wiki</p>
          </div>
        </div>
        {vaults.length > 0 ? (
          <form
            onSubmit={(e) => {
              e.preventDefault();
              if (shortcutFirst) {
                if (pinEnabled && pin.length >= 4) void pinUnlock();
              } else {
                void unlock();
              }
            }}
          >
            <label>
              Vault
              <select className="vault-select" value={path} onChange={(e) => setPath(e.target.value)}>
                {vaults.map((v) => (
                  <option key={v.path} value={v.path}>
                    {v.label}
                  </option>
                ))}
              </select>
            </label>
            {shortcutFirst && quickEnabled && (
              <button className="primary big quick-unlock" type="button" onClick={() => void quickUnlock()} disabled={busy}>
                {busy ? "Unlocking…" : deviceUnlockLabel(quick?.biometric ?? null, mobileApp)}
              </button>
            )}
            {pinEnabled && (shortcutFirst || !mobileApp) && pinField}
            {shortcutFirst ? (
              <>
                {err && <p className="error">{err}</p>}
                <p className="lock-link">
                  <button type="button" className="subtle" onClick={() => setUsePassword(true)}>
                    Use Master Password
                  </button>
                </p>
              </>
            ) : (
              <>
                <label>
                  Master password
                  <PasswordInput
                    autoFocus={!mobileApp}
                    value={pw}
                    onChange={(e) => setPw(e.target.value)}
                    autoComplete="current-password"
                    resetKey={path}
                  />
                </label>
                {(mobileApp || macAuth) && quick?.supported && !quick.enabled && (
                  <label className="check remember-quick">
                    <input type="checkbox" checked={remember} onChange={(e) => setRemember(e.target.checked)} />
                    Unlock with {deviceAuthName(quick.biometric, mobileApp)} next time
                  </label>
                )}
                {err && <p className="error">{err}</p>}
                <div className="lock-buttons">
                  <button className="primary big" type="submit" disabled={busy || !pw}>
                    {busy ? "Unlocking…" : "🔓 Unlock"}
                  </button>
                  {quickEnabled && (
                    <button className="big quick-unlock" type="button" onClick={() => void quickUnlock()} disabled={busy}>
                      {deviceUnlockLabel(quick?.biometric ?? null, mobileApp)}
                    </button>
                  )}
                </div>
              </>
            )}
          </form>
        ) : (
          <p className="muted">
            {mobileApp
              ? "No vaults on this iPhone yet. Tap Connect to Existing Vault and scan the QR code from your computer, or start a new vault."
              : "No vaults yet. Start a new vault, connect to an existing synced vault, or import a VoodooPad document."}
          </p>
        )}
        <AvailableVaultsSection
          available={available}
          onReload={async () => {
            await loadVaults(null);
            await reloadAvailable();
          }}
          onAdded={props.onUnlocked}
          compact
        />
        <div className="lock-actions">
          <button className="primary" onClick={() => setDialog("new")}>
            ＋ New Vault
          </button>
          <button className="primary" onClick={() => setDialog("connect")}>
            Connect to Existing Vault (QR / Setup Code)
          </button>
        </div>
        <p className="import-link">
          <button type="button" className="link-btn" onClick={() => setDialog("join")}>
            Add a synced vault by typing the details…
          </button>
          {" · "}
          <button type="button" className="link-btn" onClick={() => setDialog("shared")}>
            Join a shared vault with an invite…
          </button>
        </p>
        {(vaults.length > 0 || !mobileApp) && (
          <p className="import-link">
            {!mobileApp && (
              <>
                <button type="button" className="link-btn" onClick={() => void addExisting()}>
                  Open an existing vault file…
                </button>
                {known && known.vaults.length > 0 && " · "}
              </>
            )}
            {known && known.vaults.length > 0 && (
              <button type="button" className="link-btn" onClick={() => setDialog("manage")}>
                Manage vaults…
              </button>
            )}
          </p>
        )}
        {!mobileApp && (
          <p className="import-link">
            Migrating from VoodooPad?{" "}
            <button type="button" className="link-btn" onClick={() => setDialog("import")}>
              Import a .vpdoc document…
            </button>
          </p>
        )}
        {up && (
          <p className="lock-version">
            {appVersion ? `rVaultWiki v${appVersion}` : "rVaultWiki"}
            {" · "}
            <button type="button" className="link-btn" onClick={up.onCheck} disabled={!!up.manualCheck?.busy || up.installing}>
              {up.manualCheck?.busy ? "Checking…" : "Check for updates"}
            </button>
            {up.manualCheck && !up.manualCheck.busy && <span> — {up.manualCheck.text}</span>}
          </p>
        )}
      </div>
      {dialog === "new" && (
        <NewVaultDialog onClose={() => setDialog(null)} onDone={props.onUnlocked} defaultName={vaults.length ? "" : "My Wiki"} />
      )}
      {dialog === "manage" && (
        <Modal title="Manage Vaults" onClose={() => setDialog(null)} wide>
          <VaultManager
            known={known}
            reload={() => loadVaults(null)}
            openPath={null}
            selectedPath={path}
            onSwitch={(p) => {
              setPath(p);
              setDialog(null);
            }}
            onNew={() => setDialog("new")}
            onOpenExisting={mobileApp ? undefined : () => void addExisting()}
          />
        </Modal>
      )}
      {dialog === "shared" && (
        <JoinSharedVaultDialog onClose={() => setDialog(null)} onDone={props.onUnlocked} />
      )}
      {dialog === "join" && <JoinDialog onClose={() => setDialog(null)} onDone={props.onUnlocked} />}
      {dialog === "import" && <ImportDialog onClose={() => setDialog(null)} onDone={props.onUnlocked} />}
      {dialog === "connect" && (
        <ConnectVaultDialog
          mode="new-device"
          onClose={() => setDialog(null)}
          onJoined={(v) => props.onUnlocked(v)}
          onManual={() => setDialog("join")}
        />
      )}
    </div>
  );
}

function PasswordPair(props: { pw: string; pw2: string; setPw: (s: string) => void; setPw2: (s: string) => void }) {
  return (
    <>
      <label>
        Master password (8+ characters)
        <PasswordInput value={props.pw} onChange={(e) => props.setPw(e.target.value)} autoComplete="new-password" />
      </label>
      <label>
        Repeat password
        <PasswordInput value={props.pw2} onChange={(e) => props.setPw2(e.target.value)} autoComplete="new-password" />
      </label>
      <p className="hint">There is no password recovery — if you forget it, the vault cannot be opened.</p>
    </>
  );
}

function pwProblem(pw: string, pw2: string): string | null {
  if (pw.length < 8) return "Please use at least 8 characters.";
  if (pw !== pw2) return "The passwords don't match.";
  return null;
}

export function NewVaultDialog(props: { onClose: () => void; onDone: (v: VaultInfo) => void; defaultName?: string }) {
  const [name, setName] = useState(props.defaultName ?? "My Wiki");
  const [pw, setPw] = useState("");
  const [pw2, setPw2] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const submit = async () => {
    const p = pwProblem(pw, pw2);
    if (p) return setErr(p);
    setBusy(true);
    setErr("");
    try {
      props.onDone(await backend.createVault(name, pw));
    } catch (e) {
      setErr(errorText(e));
      setBusy(false);
    }
  };
  return (
    <Modal title="New Vault" onClose={props.onClose}>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        <p className="hint">A separate encrypted vault with its own master password. Your other vaults are not changed.</p>
        <label>
          Name
          <input value={name} onChange={(e) => setName(e.target.value)} autoFocus placeholder="e.g. Work Wiki" />
        </label>
        <PasswordPair pw={pw} pw2={pw2} setPw={setPw} setPw2={setPw2} />
        {err && <p className="error">{err}</p>}
        <div className="row end">
          <button type="button" onClick={props.onClose}>
            Cancel
          </button>
          <button className="primary" type="submit" disabled={busy || !name.trim()}>
            {busy ? "Creating…" : "Create Vault"}
          </button>
        </div>
      </form>
    </Modal>
  );
}

function JoinDialog(props: { onClose: () => void; onDone: (v: VaultInfo) => void }) {
  const [url, setUrl] = useState("https://");
  const [token, setToken] = useState("");
  const [vaultId, setVaultId] = useState("");
  const [pw, setPw] = useState("");
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const submit = async () => {
    setBusy(true);
    setErr("");
    try {
      props.onDone(await backend.joinVault(url, token, vaultId, pw, name));
    } catch (e) {
      setErr(errorText(e));
      setBusy(false);
    }
  };
  return (
    <Modal title="Add Synced Vault" onClose={props.onClose}>
      <p className="hint">Copy these from Settings → Sync on a computer that already has the vault.</p>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        <label>
          Sync server URL
          <input value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://sync.example.com" />
        </label>
        <label>
          Vault ID
          <input value={vaultId} onChange={(e) => setVaultId(e.target.value)} className="mono" />
        </label>
        <label>
          Sync token
          <input type="password" value={token} onChange={(e) => setToken(e.target.value)} className="mono" autoComplete="off" />
        </label>
        <label>
          Master password
          <PasswordInput value={pw} onChange={(e) => setPw(e.target.value)} autoComplete="current-password" />
        </label>
        <label>
          Name on this computer
          <input value={name} onChange={(e) => setName(e.target.value)} placeholder="Synced Vault" />
        </label>
        {err && <p className="error">{err}</p>}
        <div className="row end">
          <button type="button" onClick={props.onClose}>
            Cancel
          </button>
          <button className="primary" type="submit" disabled={busy || !token || !vaultId || !pw}>
            {busy ? "Downloading…" : "Add Vault"}
          </button>
        </div>
      </form>
    </Modal>
  );
}

/** Pick a `.vpdoc` package (a folder; on macOS it looks like a file). */
export async function pickVpdoc(): Promise<string | null> {
  const os = (await platformInfo()).os;
  const picked =
    os === "macos"
      ? await open({ multiple: false, directory: false, filters: [{ name: "VoodooPad document", extensions: ["vpdoc"] }] })
      : await open({ multiple: false, directory: true, title: "Choose a .vpdoc folder" });
  return typeof picked === "string" ? picked : null;
}

function ImportDialog(props: { onClose: () => void; onDone: (v: VaultInfo, s?: ImportSummary) => void }) {
  const [src, setSrc] = useState("");
  const [report, setReport] = useState<InspectReport | null>(null);
  const [name, setName] = useState("");
  const [pw, setPw] = useState("");
  const [pw2, setPw2] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");

  const choose = async () => {
    setErr("");
    const p = await pickVpdoc();
    if (!p) return;
    setSrc(p);
    setReport(null);
    setBusy(true);
    try {
      setReport(await backend.inspectVpdoc(p));
      const base = p.split(/[\\/]/).pop() ?? "";
      setName(base.replace(/\.vpdoc$/i, "").replace(/_/g, " "));
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const submit = async () => {
    const p = pwProblem(pw, pw2);
    if (p) return setErr(p);
    setBusy(true);
    setErr("");
    try {
      const out = await backend.importVpdoc(src, name, pw);
      props.onDone(out.vault, out.summary);
    } catch (e) {
      setErr(errorText(e));
      setBusy(false);
    }
  };

  return (
    <Modal title="Import VoodooPad document" onClose={props.onClose} wide>
      <p className="hint">
        The .vpdoc is only read, never changed. Pages are converted in memory and written straight into a new encrypted
        vault — no plaintext copy is written to disk.
      </p>
      <div className="row">
        <button onClick={() => void choose()} disabled={busy}>
          Choose .vpdoc…
        </button>
        <span className="muted ellipsis">{src ? src.split(/[\\/]/).pop() : "nothing chosen"}</span>
      </div>
      {report && <InspectTable report={report} />}
      {report && (
        <form
          onSubmit={(e) => {
            e.preventDefault();
            void submit();
          }}
        >
          <label>
            New vault name
            <input value={name} onChange={(e) => setName(e.target.value)} />
          </label>
          <PasswordPair pw={pw} pw2={pw2} setPw={setPw} setPw2={setPw2} />
          <div className="row end">
            <button type="button" onClick={props.onClose}>
              Cancel
            </button>
            <button className="primary" type="submit" disabled={busy || !name.trim()}>
              {busy ? "Importing…" : `Import ${report.pages} pages`}
            </button>
          </div>
        </form>
      )}
      {err && <p className="error">{err}</p>}
    </Modal>
  );
}
