import { useEffect, useRef, useState } from "react";
import { backend, errorText } from "../api";
import type { SecretKind, SecretView } from "../types";
import { SECRET_KINDS } from "../types";
import { modKey } from "../hooks";
import { Modal } from "./Modal";

/** A "Paste as Secret" request: what to pre-fill and where the chip goes. */
export interface QuickSecretRequest {
  pageId: string;
  vaultId?: string;
  /** Page-text range (UTF-16) replaced by the secret reference on save. */
  start: number;
  end: number;
  /** What that range read when the dialog opened. */
  expected: string;
  value: string;
  label: string;
  username: string;
  /** Where the value came from. */
  source: "selection" | "clipboard" | "none";
}

/** Labels live inside `[[secret:…|label]]`, so drop brackets, pipes and newlines. */
function cleanLabel(s: string): string {
  return s.replace(/[[\]|\r\n\t]+/g, " ").replace(/\s+/g, " ").trim().slice(0, 60);
}

/**
 * Small, focused "Paste as Secret" dialog: the value (masked) comes from the
 * selection or the clipboard, label and username are guessed from the note.
 * Enter saves the secret to the page and links it at the cursor.
 */
export function QuickSecretDialog(props: { req: QuickSecretRequest; onCancel: () => void; onSaved: (created: SecretView) => void }) {
  const { req } = props;
  const [value, setValue] = useState(req.value);
  const [label, setLabel] = useState(req.label);
  const [username, setUsername] = useState(req.username);
  const [kind, setKind] = useState<SecretKind>("Password");
  const [show, setShow] = useState(false);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const valueRef = useRef<HTMLInputElement & HTMLTextAreaElement>(null);
  const labelRef = useRef<HTMLInputElement>(null);
  // A single-line input would silently drop line breaks, so multi-line values get a textarea.
  const multiline = value.includes("\n");

  useEffect(() => {
    // Nothing to paste yet: wait in the value field; otherwise confirm the label.
    const el = req.value ? labelRef.current : valueRef.current;
    el?.focus();
    if (req.value) el?.select();
  }, [req]);

  const submit = async () => {
    const l = cleanLabel(label);
    if (!value) {
      setErr("Paste or type the secret value.");
      valueRef.current?.focus();
      return;
    }
    if (!l) {
      setErr("Please give the secret a label.");
      labelRef.current?.focus();
      return;
    }
    setBusy(true);
    setErr("");
    try {
      const created = await backend.addSecret(req.pageId, l, kind, value, "", username.trim(), "", req.vaultId);
      props.onSaved(created);
    } catch (e) {
      setErr(errorText(e));
      setBusy(false);
    }
  };

  const hint =
    req.source === "selection"
      ? "From the selected text — it is replaced by a 🔒 chip."
      : req.source === "clipboard"
        ? "From your clipboard."
        : `Paste the value here (${modKey}V).`;

  return (
    <Modal title="Paste as Secret" onClose={props.onCancel}>
      <form
        className="quick-secret"
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.preventDefault();
            props.onCancel();
          }
        }}
      >
        <label>
          Value
          <span className="quick-secret-value">
            {multiline ? (
              <textarea
                ref={valueRef}
                className={show ? "" : "masked"}
                rows={4}
                value={value}
                onChange={(e) => setValue(e.target.value)}
                autoComplete="off"
                autoCapitalize="off"
                autoCorrect="off"
                spellCheck={false}
                placeholder="Paste secret value here"
              />
            ) : (
              <input
                ref={valueRef}
                type={show ? "text" : "password"}
                value={value}
                onChange={(e) => setValue(e.target.value)}
                autoComplete="off"
                autoCapitalize="off"
                autoCorrect="off"
                spellCheck={false}
                placeholder="Paste secret value here"
              />
            )}
            <button type="button" onClick={() => setShow((s) => !s)} aria-pressed={show}>
              {show ? "Hide" : "Show"}
            </button>
          </span>
          <span className="muted small">{hint}</span>
        </label>
        <label>
          Label
          <input ref={labelRef} value={label} onChange={(e) => setLabel(e.target.value)} placeholder="e.g. Test Router" />
        </label>
        <label>
          Username <span className="muted small">(optional)</span>
          <input value={username} onChange={(e) => setUsername(e.target.value)} autoCapitalize="off" autoCorrect="off" spellCheck={false} />
        </label>
        <label>
          Kind
          <select value={kind} onChange={(e) => setKind(e.target.value as SecretKind)}>
            {SECRET_KINDS.map((k) => (
              <option key={k.value} value={k.value}>
                {k.label}
              </option>
            ))}
          </select>
        </label>
        {err && <div className="error">{err}</div>}
        <div className="row end">
          <button type="button" onClick={props.onCancel}>
            Cancel
          </button>
          <button type="submit" className="primary" disabled={busy}>
            Save &amp; Link
          </button>
        </div>
      </form>
    </Modal>
  );
}

const DETAIL_LINE = /^[ \t]*(?:[-*+>][ \t]+)?[^\s:=]{1,40}(?:[ \t]+[-–—][ \t]+|[ \t]*[:=][ \t]*)\S/;
const GENERIC_HEADINGS = new Set(["password", "passwords", "username", "user", "login", "email", "notes", "note", "secret", "secrets", "account", "credentials", "details"]);

/** A short heading-like line (`# Router`, `**Router**:`), cleaned; else null. */
function cleanHeading(line: string): string | null {
  let s = line.trim().replace(/^[#>]+/, "").trim().replace(/^[-*+]\s+/, "");
  s = s.replace(/^[*_`<>\s]+|[*_`<>\s]+$/g, "").replace(/:+$/, "").replace(/^[*_`\s]+|[*_`\s]+$/g, "");
  if (!s || s.length > 60 || s.split(/\s+/).length > 8 || /:\/\/|@|:|=|\[\[/.test(s) || /[.,;?!]$/.test(s) || !/[\p{L}\p{N}]/u.test(s)) return null;
  if (GENERIC_HEADINGS.has(s.toLowerCase())) return null;
  return s;
}

/**
 * The heading a secret at `pos` belongs to: the nearest heading-like line
 * above it in the same block, looking past `user - password`, `key: value`,
 * secret-reference, URL and e-mail lines.
 */
export function headingAbove(body: string, pos: number): string | null {
  const lineStart = body.lastIndexOf("\n", pos - 1) + 1;
  const lines = body.slice(0, lineStart).split("\n");
  lines.pop(); // the empty piece after the last newline
  for (let i = lines.length - 1, seen = 0; i >= 0 && seen < 6; i -= 1, seen += 1) {
    const line = lines[i];
    if (!line.trim()) return null;
    const bare = line.trim().replace(/^[-*+]\s+/, "");
    if (line.includes("[[secret:") || DETAIL_LINE.test(line) || /^https?:\/\/\S+$/i.test(bare) || /^[^@\s]+@[^@\s]+\.[A-Za-z]{2,}$/.test(bare)) continue;
    return cleanHeading(line);
  }
  return null;
}

const NOT_A_USER = /^(?:password|passwd|pass|pwd|passphrase|secret|token|pin|key|api[_-]?key|username|user ?name|login|email|e-mail|account|note|notes|url|link)$/i;

/** `admin` when the text before `pos` on its line reads `admin - ` / `admin: `. */
export function userBefore(body: string, pos: number): string {
  const lineStart = body.lastIndexOf("\n", pos - 1) + 1;
  const m = /^[ \t]*(?:[-*+>][ \t]+)?([A-Za-z0-9_.@+/-]{1,64}?)(?:[ \t]+[-–—][ \t]*|[ \t]*[:=][ \t]*)$/.exec(body.slice(lineStart, pos));
  if (!m || NOT_A_USER.test(m[1])) return "";
  return m[1].includes("/") && !m[1].includes("@") ? (m[1].split("/").pop() ?? "") : m[1];
}
