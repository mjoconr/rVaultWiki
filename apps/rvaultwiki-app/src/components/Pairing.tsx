// Pair an iPhone (or another computer) with a synced vault via a QR code /
// setup code. The code holds the sync server address, vault ID and sync token —
// never the master password.
import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { backend, errorText } from "../api";
import type { PairingPreview, PairingView, VaultInfo } from "../types";
import { useIsMobileApp } from "../hooks";
import { Modal } from "./Modal";

/** Shown next to every QR code / setup code. */
export const PAIRING_SECURITY_NOTE =
  "Contains your sync server address, vault ID and access token — never your master password. Only scan it with your own device.";

/** Desktop: Settings → Sync → "Pair iPhone / Device (QR)". */
export function PairDeviceDialog(props: { onClose: () => void; notify: (msg: string) => void }) {
  const [view, setView] = useState<PairingView | null>(null);
  const [err, setErr] = useState("");
  useEffect(() => {
    let alive = true;
    backend
      .pairingInfo()
      .then((v) => alive && setView(v))
      .catch((e) => alive && setErr(errorText(e)));
    return () => {
      alive = false;
    };
  }, []);
  const copy = async () => {
    try {
      await backend.copyPairingCode();
      props.notify("Setup code copied — it is wiped from the clipboard after a minute.");
    } catch (e) {
      setErr(errorText(e));
    }
  };
  return (
    <Modal title="Pair iPhone / Device (QR)" onClose={props.onClose}>
      <p className="hint">
        On the iPhone: open rVaultWiki, tap <strong>Pair from Computer (QR / Setup Code)</strong>, then <strong>Scan Setup QR</strong> and point
        the camera here. You type your master password once, on the iPhone.
      </p>
      {err && <p className="error">{err}</p>}
      {view && (
        <>
          <div className="qr-box">
            <img src={view.qr} alt="Sync setup QR code" width={280} height={280} />
          </div>
          <dl className="pair-summary">
            <dt>Vault</dt>
            <dd>{view.vault_name}</dd>
            <dt>Sync server</dt>
            <dd>{view.server_url}</dd>
            <dt>Access token</dt>
            <dd>••••••••••••</dd>
          </dl>
          <p className="pair-note">🔒 {PAIRING_SECURITY_NOTE} Close this window when you are done.</p>
          <p className="hint">
            No camera? <strong>Copy Setup Code</strong>, send it to yourself (AirDrop / Messages) and paste it on the other device.
          </p>
        </>
      )}
      <div className="row end">
        <button onClick={() => void copy()} disabled={!view}>
          📋 Copy Setup Code
        </button>
        <button className="primary" onClick={props.onClose}>
          Done
        </button>
      </div>
    </Modal>
  );
}

/** Full-screen camera view: the web view is made see-through (see `html.scanning` in styles.css). */
function ScanOverlay(props: { onCancel: () => void }) {
  useEffect(() => {
    document.documentElement.classList.add("scanning");
    return () => document.documentElement.classList.remove("scanning");
  }, []);
  return createPortal(
    <div className="scan-overlay" role="dialog" aria-label="Scan setup QR code">
      <div className="scan-top">
        <p>Point the camera at the QR code shown on your computer.</p>
        <p className="scan-sub">Settings → Sync → Pair iPhone / Device (QR)</p>
      </div>
      <div className="scan-frame" aria-hidden="true" />
      <div className="scan-bottom">
        <button className="big" onClick={props.onCancel}>
          Cancel
        </button>
      </div>
    </div>,
    document.body,
  );
}

/**
 * Scan (iPhone) or paste a setup code, then either download the vault to this
 * device (`new-device`, asks for the master password) or update the sync
 * settings of the open vault (`existing`).
 */
export function ConnectVaultDialog(props: {
  mode: "new-device" | "existing";
  onClose: () => void;
  onJoined?: (v: VaultInfo) => void;
  onApplied?: () => void;
  onManual?: () => void;
}) {
  const mobileApp = useIsMobileApp();
  const [code, setCode] = useState("");
  const [preview, setPreview] = useState<PairingPreview | null>(null);
  const [name, setName] = useState("");
  const [pw, setPw] = useState("");
  const [busy, setBusy] = useState(false);
  const [scanning, setScanning] = useState(false);
  const cancelled = useRef(false);
  const [err, setErr] = useState("");

  const useCode = async (text: string) => {
    setErr("");
    try {
      const p = await backend.previewPairingCode(text);
      setCode(text);
      setPreview(p);
      setName(p.vault_name);
    } catch (e) {
      setPreview(null);
      setErr(errorText(e));
    }
  };

  const scan = async () => {
    setErr("");
    cancelled.current = false;
    setScanning(true);
    try {
      const text = await backend.scanSetupQr();
      setScanning(false);
      await useCode(text);
    } catch (e) {
      if (!cancelled.current) setErr(errorText(e));
    } finally {
      setScanning(false);
    }
  };
  const cancelScan = () => {
    cancelled.current = true;
    setScanning(false);
    backend.cancelScan().catch(() => {});
  };

  const connect = async () => {
    setBusy(true);
    setErr("");
    try {
      if (props.mode === "existing") {
        await backend.applyPairingCode(code);
        props.onApplied?.();
      } else {
        const v = await backend.joinVaultFromCode(code, pw, name.trim());
        setPw("");
        setCode("");
        props.onJoined?.(v);
      }
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const title = props.mode === "existing" ? "Sync settings from a setup code" : "Pair from Computer";
  return (
    <>
      <Modal title={title} onClose={props.onClose}>
        {!preview ? (
          <>
            <p className="hint">
              {props.mode === "new-device"
                ? "On your computer open Settings → Sync → Pair iPhone / Device (QR), then scan it here. The vault is downloaded still encrypted and opened with your master password."
                : "On the other device open Settings → Sync → Pair iPhone / Device (QR) and scan or paste its setup code."}
            </p>
            {mobileApp && (
              <button className="primary big wide-btn" onClick={() => void scan()} disabled={scanning}>
                📷 Scan Setup QR
              </button>
            )}
            <label>
              {mobileApp ? "Or paste setup code" : "Paste setup code"}
              <textarea
                value={code}
                rows={3}
                className="mono"
                placeholder="rvaultwiki://pair?…"
                autoComplete="off"
                autoCapitalize="off"
                autoCorrect="off"
                spellCheck={false}
                onChange={(e) => setCode(e.target.value)}
              />
            </label>
            {err && <p className="error">{err}</p>}
            <div className="row end wrap">
              {props.onManual && (
                <button className="subtle" onClick={props.onManual}>
                  Enter details manually
                </button>
              )}
              <button onClick={props.onClose}>Cancel</button>
              <button className="primary" disabled={!code.trim()} onClick={() => void useCode(code)}>
                Continue
              </button>
            </div>
          </>
        ) : (
          <>
            <dl className="pair-summary">
              <dt>Vault</dt>
              <dd>{preview.vault_name}</dd>
              <dt>Sync server</dt>
              <dd>{preview.server_url}</dd>
              <dt>Access token</dt>
              <dd>received ✓</dd>
            </dl>
            {props.mode === "new-device" ? (
              <form
                onSubmit={(e) => {
                  e.preventDefault();
                  if (pw && !busy) void connect();
                }}
              >
                <label>
                  Name on this device
                  <input value={name} onChange={(e) => setName(e.target.value)} />
                </label>
                <label>
                  Master password
                  <input type="password" value={pw} onChange={(e) => setPw(e.target.value)} autoComplete="current-password" autoFocus />
                </label>
                <p className="hint">The master password is never in the QR code — type it once here. It decrypts the vault on this device only.</p>
                {err && <p className="error">{err}</p>}
                <div className="row end">
                  <button type="button" onClick={() => setPreview(null)}>
                    Back
                  </button>
                  <button className="primary" type="submit" disabled={busy || !pw}>
                    {busy ? "Downloading…" : "Connect & Unlock"}
                  </button>
                </div>
              </form>
            ) : (
              <>
                <p className="hint">This replaces the sync server address and token of the open vault. It only works for the same vault.</p>
                {err && <p className="error">{err}</p>}
                <div className="row end">
                  <button onClick={() => setPreview(null)}>Back</button>
                  <button className="primary" disabled={busy} onClick={() => void connect()}>
                    {busy ? "Saving…" : "Use These Sync Settings"}
                  </button>
                </div>
              </>
            )}
          </>
        )}
      </Modal>
      {scanning && <ScanOverlay onCancel={cancelScan} />}
    </>
  );
}
