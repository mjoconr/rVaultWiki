import { useEffect, useRef, useState } from "react";
import { backend, errorText } from "./api";
import { Modal } from "./components/Modal";
import { PasswordInput } from "./components/PasswordInput";
import type { SecretAuthStatus, Uuid } from "./types";

/** What the user is doing with a secret (used for prompt wording). */
export type SecretAction = "show" | "copy" | "edit";

/** Error text the backend returns from `reveal_secret` / `copy_secret` until access is confirmed. */
const AUTH_REQUIRED = "SECRET_AUTH_REQUIRED";

export function isSecretAuthRequired(e: unknown): boolean {
  return errorText(e).includes(AUTH_REQUIRED);
}

interface PromptRequest {
  id: Uuid;
  action: SecretAction;
  mode: "pin" | "password";
  minutes: number;
  /** Shown above the field (e.g. why Face ID didn't work). */
  note: string;
  resolve: (ok: boolean) => void;
}

/** Set by the mounted <SecretAuthPrompt />. */
let openPrompt: ((r: PromptRequest) => void) | null = null;

const VERB: Record<SecretAction, string> = { show: "show", copy: "copy", edit: "edit" };

/**
 * Run a secret Show / Copy / Edit. If Rust says the access must be confirmed
 * first, confirm it (Face ID / Touch ID prompt, or the PIN / master password
 * dialog) and run it once more. Resolves `null` when the user cancels.
 */
export async function withSecretAuth<T>(id: Uuid, action: SecretAction, run: () => Promise<T>): Promise<T | null> {
  try {
    return await run();
  } catch (e) {
    if (!isSecretAuthRequired(e)) throw e;
  }
  if (!(await confirmSecretAccess(id, action))) return null;
  return await run();
}

async function confirmSecretAccess(id: Uuid, action: SecretAction): Promise<boolean> {
  const st: SecretAuthStatus = await backend.getSecretAuthStatus();
  let note = "";
  if (st.mode === "biometric") {
    try {
      await backend.authorizeSecretAccess(id, action);
      return true;
    } catch (e) {
      const msg = errorText(e);
      if (/cancel/i.test(msg)) return false;
      note = `${msg} You can use your master password instead.`;
    }
  }
  const mode = st.mode === "pin" ? "pin" : "password";
  const show = openPrompt;
  if (!show) throw new Error("Please unlock the vault first.");
  return new Promise<boolean>((resolve) => show({ id, action, mode, minutes: st.secret_unlock_minutes, note, resolve }));
}

/** The PIN / master-password dialog for secret access. Mount once while the vault is unlocked. */
export function SecretAuthPrompt() {
  const [req, setReq] = useState<PromptRequest | null>(null);
  const reqRef = useRef<PromptRequest | null>(null);
  const [value, setValue] = useState("");
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);

  const setRequest = (r: PromptRequest | null) => {
    reqRef.current = r;
    setReq(r);
  };

  useEffect(() => {
    openPrompt = (r) => {
      reqRef.current?.resolve(false);
      setRequest(r);
      setValue("");
      setErr(r.note);
    };
    return () => {
      openPrompt = null;
      // Locked or unmounted while asking: the pending action is cancelled.
      reqRef.current?.resolve(false);
      reqRef.current = null;
    };
  }, []);

  useEffect(() => {
    if (req) window.setTimeout(() => inputRef.current?.focus(), 0);
  }, [req?.mode, req?.id, req?.action]);

  if (!req) return null;

  const close = (ok: boolean) => {
    req.resolve(ok);
    setRequest(null);
    setValue("");
    setErr("");
  };

  const submit = async () => {
    if (!value || busy) return;
    setBusy(true);
    setErr("");
    try {
      await backend.authorizeSecretAccess(
        req.id,
        req.action,
        req.mode === "password" ? value : undefined,
        req.mode === "pin" ? value : undefined,
      );
      close(true);
    } catch (e) {
      const msg = errorText(e);
      setValue("");
      // Too many wrong PINs turn the PIN off: switch to the master password.
      if (req.mode === "pin" && /turned off/i.test(msg)) setRequest({ ...req, mode: "password" });
      setErr(msg);
      inputRef.current?.focus();
    } finally {
      setBusy(false);
    }
  };

  const verb = VERB[req.action];
  const pin = req.mode === "pin";
  return (
    <Modal title={pin ? `Enter PIN to ${verb} secret` : `Master password to ${verb} secret`} onClose={() => close(false)}>
      <form
        className="secret-auth"
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        <p className="muted small">
          {pin
            ? `Enter this vault's app PIN to ${verb} this secret.`
            : `Enter your master password to ${verb} secrets. They stay available for ${req.minutes} minute${req.minutes === 1 ? "" : "s"}.`}
        </p>
        {pin ? (
        <input
          ref={inputRef}
          type="password"
          inputMode="numeric"
          pattern="[0-9]*"
          maxLength={12}
          autoComplete="off"
          placeholder="PIN"
          aria-label="PIN"
          value={value}
          onChange={(e) => setValue(e.target.value)}
          disabled={busy}
        />
        ) : (
          <PasswordInput
            ref={inputRef}
            autoComplete="current-password"
            placeholder="Master password"
            aria-label="Master password"
            value={value}
            onChange={(e) => setValue(e.target.value)}
            disabled={busy}
          />
        )}
        {err && <p className="error">{err}</p>}
        <span className="row">
          <button type="submit" className="primary" disabled={!value || busy}>
            {busy ? "Checking…" : "Continue"}
          </button>
          <button type="button" onClick={() => close(false)} disabled={busy}>
            Cancel
          </button>
          {pin && (
            <button type="button" className="small" onClick={() => setRequest({ ...req, mode: "password" })} disabled={busy}>
              Use master password
            </button>
          )}
        </span>
      </form>
    </Modal>
  );
}
