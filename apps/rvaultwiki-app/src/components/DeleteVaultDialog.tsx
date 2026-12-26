import { useEffect, useRef, useState } from "react";
import { backend, errorText } from "../api";
import type { VaultInfo } from "../types";
import { Modal } from "./Modal";

type Step = 1 | 2 | 3;

/**
 * "Delete Vault from This Device" — three separate gates, no phrases to type:
 *  1. read the warning and tick "I understand…"
 *  2. type the master password (checked by the backend)
 *  3. "Are you really sure?" — Cancel has focus; the red button deletes.
 * The backend checks the master password again on the final click.
 */
export function DeleteVaultDialog(props: { vault: VaultInfo; onClose: () => void; onDeleted: (name: string) => void }) {
  const { vault } = props;
  const [step, setStep] = useState<Step>(1);
  const [understood, setUnderstood] = useState(false);
  const [password, setPassword] = useState("");
  const [show, setShow] = useState(false);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const cancelRef = useRef<HTMLButtonElement>(null);
  const pwRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (step === 2) pwRef.current?.focus();
    if (step === 3) cancelRef.current?.focus();
  }, [step]);

  const fileName = vault.path.split(/[\\/]/).pop() ?? vault.path;
  const pages = vault.stats.pages;
  const secrets = vault.stats.secrets;
  const counts = `${pages} page${pages === 1 ? "" : "s"} and ${secrets} secret${secrets === 1 ? "" : "s"}`;

  const verify = async () => {
    if (!password || busy) return;
    setBusy(true);
    setErr("");
    try {
      await backend.verifyVaultPassword(password);
      setStep(3);
    } catch (e) {
      setErr(errorText(e));
      pwRef.current?.focus();
      pwRef.current?.select();
    } finally {
      setBusy(false);
    }
  };

  const destroy = async () => {
    if (busy) return;
    setBusy(true);
    setErr("");
    try {
      await backend.deleteVault(password);
      setPassword("");
      props.onDeleted(vault.name);
    } catch (e) {
      setErr(errorText(e));
      setBusy(false);
    }
  };

  const close = () => {
    if (busy) return;
    setPassword("");
    props.onClose();
  };

  return (
    <Modal title={`Delete Vault from This Device — Step ${step} of 3`} onClose={close}>
      <div className="delete-vault">
        {step === 1 && (
          <>
            <dl className="delete-vault-facts">
              <dt>Vault name</dt>
              <dd>{vault.name}</dd>
              <dt>File name</dt>
              <dd>{vault.sync_role === "member" ? "Shared vault (member), kept in private app storage" : fileName}</dd>
              <dt>Pages</dt>
              <dd>{pages}</dd>
              <dt>Secrets</dt>
              <dd>{secrets}</dd>
              <dt>Sync</dt>
              <dd>{vault.has_sync ? "On" : "Off — not synced"}</dd>
            </dl>
            {vault.has_sync ? (
              <p className="delete-vault-callout">
                This only deletes the copy on this device (and its Face ID / Touch ID / PIN unlock). Your synced vault on
                the server and other devices will NOT be affected.
              </p>
            ) : (
              <p className="delete-vault-callout danger">
                This vault is not synced. Deleting it will permanently erase all {counts} on this device with no way to
                recover them. If you might need them later, make an encrypted backup first (Settings → Backup &amp; Import).
              </p>
            )}
            <label className="check delete-vault-check">
              <input type="checkbox" checked={understood} onChange={(e) => setUnderstood(e.target.checked)} />
              <span>I understand this permanently deletes this vault from this device</span>
            </label>
            <div className="row end">
              <button type="button" onClick={close}>
                Cancel
              </button>
              <button type="button" className="danger-outline" onClick={() => setStep(2)} disabled={!understood}>
                Continue
              </button>
            </div>
          </>
        )}

        {step === 2 && (
          <form
            onSubmit={(e) => {
              e.preventDefault();
              void verify();
            }}
          >
            <p>
              Type the <strong>master password</strong> for <strong>{vault.name}</strong> to continue.
            </p>
            <label>
              Master password
              <div className="pw-toggle-row">
                <input
                  ref={pwRef}
                  type={show ? "text" : "password"}
                  value={password}
                  autoComplete="current-password"
                  spellCheck={false}
                  autoCapitalize="off"
                  autoCorrect="off"
                  onChange={(e) => {
                    setPassword(e.target.value);
                    setErr("");
                  }}
                />
                <button
                  type="button"
                  className="pw-toggle"
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => setShow((s) => !s)}
                  aria-pressed={show}
                  aria-label={show ? "Hide password" : "Show password"}
                >
                  {show ? "Hide" : "Show"}
                </button>
              </div>
            </label>
            {err && (
              <p className="error" role="alert">
                {err}
              </p>
            )}
            <div className="row end">
              <button
                type="button"
                onClick={() => {
                  setErr("");
                  setShow(false);
                  setStep(1);
                }}
                disabled={busy}
              >
                Back
              </button>
              <button type="button" onClick={close} disabled={busy}>
                Cancel
              </button>
              <button type="submit" className="danger-outline" disabled={!password || busy}>
                {busy ? "Checking…" : "Verify & Continue"}
              </button>
            </div>
          </form>
        )}

        {step === 3 && (
          <>
            <p className="delete-vault-final" role="alert">
              Final check — permanently delete <strong>{vault.name}</strong> from this device? This cannot be undone.
            </p>
            <p className="hint">
              {vault.has_sync
                ? "Only this device's copy is deleted. The synced vault on the server and other devices stays as it is."
                : `This vault is not synced, so its ${counts} will be gone for good.`}
            </p>
            {err && (
              <p className="error" role="alert">
                {err}
              </p>
            )}
            <div className="row end">
              <button ref={cancelRef} type="button" className="confirm-cancel" onClick={close} disabled={busy}>
                Cancel
              </button>
              <button type="button" className="danger" onClick={destroy} disabled={busy}>
                {busy ? "Deleting…" : "Yes, Permanently Delete Vault"}
              </button>
            </div>
          </>
        )}
      </div>
    </Modal>
  );
}
