import { useEffect, useMemo, useRef, useState } from "react";
import { save } from "@tauri-apps/plugin-dialog";
import { backend, errorText } from "../api";
import type { AttachmentInfo, SecretCandidate, SecretKind, SecretMeta, SecretView, SelectionSuggestion } from "../types";
import type { EditorSelection } from "./Editor";
import { SECRET_KINDS } from "../types";
import { formatBytes } from "../hooks";
import { withSecretAuth } from "../secretAuth";
import { confirmDialog } from "./PromptDialog";

/** A request to open the review form for one detected secret. */
export interface CandidateReview {
  fingerprint: string;
  start_utf16: number;
  nonce: number;
}

/**
 * The "Add Secret" form's fields. Held by the app (per page, in memory only —
 * never written to disk) so what you have typed survives closing the drawer,
 * switching tabs or clicking into the note to copy details.
 */
export interface NewSecretDraft {
  open: boolean;
  label: string;
  kind: SecretKind;
  username: string;
  url: string;
  value: string;
  notes: string;
}

export const EMPTY_SECRET_DRAFT: NewSecretDraft = {
  open: false,
  label: "",
  kind: "Password",
  username: "",
  url: "",
  value: "",
  notes: "",
};

/** How long a revealed value stays visible. */
const REVEAL_MS = 30_000;

interface Props {
  pageId: string;
  /** Mounted vault that owns the page; undefined for the primary vault. */
  vaultId?: string;
  /** The drawer stays mounted while closed so half-filled forms survive; hidden when false. */
  open: boolean;
  /** This page's "Add Secret" draft (kept by the app), if any. */
  newDraft?: NewSecretDraft;
  /** Update the draft; `null` discards it (after Save or Cancel). */
  onNewDraftChange: (d: NewSecretDraft | null) => void;
  secrets: SecretView[];
  candidates: SecretCandidate[];
  attachments: AttachmentInfo[];
  highlight: string | null;
  busy: boolean;
  /** The page text the candidates' offsets refer to. */
  body: string;
  /** Non-zero when the banner's "Review…" was pressed. */
  review: number;
  onReviewHandled: () => void;
  /** A candidate to open in the review form (right-click → "Move to Secrets…"); a new `nonce` re-runs it. */
  reviewCandidate?: CandidateReview | null;
  onReviewCandidateHandled?: () => void;
  /** Text highlighted in the editor to move to Secrets. */
  selection: EditorSelection | null;
  onSelectionHandled: () => void;
  onExtractAll: () => void;
  onExtractOne: (c: SecretCandidate, meta?: SecretMeta) => Promise<void>;
  onDismiss: (c: SecretCandidate) => void;
  onPickSelection: () => void;
  onReplaceInEditor: (start: number, end: number, expected: string, placeholder: string) => void;
  onOpenUrl: (url: string) => void;
  onChanged: () => void;
  /** A secret was saved under a new label: refresh, then update its references in the page. */
  onRenamed: (id: string, label: string) => void;
  onInsert: (text: string) => void;
  onAttach: () => void;
  toast: (msg: string) => void;
  onClose: () => void;
  /** Scroll the editor to `[from, to)` (UTF-16 offsets) and flash it. */
  onJump: (from: number, to: number) => void;
}

/**
 * The same span in JavaScript (UTF-16) indices, computed from the Rust UTF-8
 * byte offsets if the UTF-16 fields are ever missing.
 */
function utf16Range(body: string, c: SecretCandidate): { from: number; to: number } {
  if (typeof c.start_utf16 === "number" && typeof c.end_utf16 === "number") return { from: c.start_utf16, to: c.end_utf16 };
  const enc = new TextEncoder();
  const dec = new TextDecoder();
  const bytes = enc.encode(body);
  return { from: dec.decode(bytes.slice(0, c.start)).length, to: dec.decode(bytes.slice(0, c.end)).length };
}

/** Where an attachment link `[name](attachment:<id>)` / `![name](attachment:<id>)` sits in the page (UTF-16 indices), if anywhere. */
function attachmentRange(body: string, id: string): { from: number; to: number } | null {
  const re = /!?\[[^\]\n]*\]\(<?attachment:([0-9a-fA-F-]{36})>?\)/g;
  for (const m of body.matchAll(re)) {
    if (m[1].toLowerCase() === id.toLowerCase()) {
      const from = m.index ?? 0;
      return { from, to: from + m[0].length };
    }
  }
  return null;
}

/** Where `[[secret:<id>|…]]` / `[[secret:<id>]]` sits in the page (UTF-16 indices), if anywhere. */
function chipRange(body: string, id: string): { from: number; to: number } | null {
  const re = /\[\[secret:([^|\]\n]+)(?:\|[^\]\n]*)?\]\]/g;
  for (const m of body.matchAll(re)) {
    if (m[1].trim() === id) {
      const from = m.index ?? 0;
      return { from, to: from + m[0].length };
    }
  }
  return null;
}

export function SecretsDrawer(props: Props) {
  const [revealed, setRevealed] = useState<Record<string, string>>({});
  const [editing, setEditing] = useState<SecretView | null>(null);
  const [moving, setMoving] = useState<MoveTarget | null>(null);
  const addDraft = props.newDraft ?? EMPTY_SECRET_DRAFT;
  const editorRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLUListElement>(null);

  // A clicked 🔒 / 📎 chip in the note: bring that secret's (or attachment's) card into view.
  useEffect(() => {
    if (!props.open || !props.highlight) return;
    const id = props.highlight;
    const t = window.setTimeout(() => {
      const card = Array.from(listRef.current?.querySelectorAll<HTMLElement>("li[data-item-id]") ?? []).find((el) => el.dataset.itemId === id);
      card?.scrollIntoView({ block: "nearest", behavior: "smooth" });
    }, 0);
    return () => window.clearTimeout(t);
  }, [props.open, props.highlight, props.secrets, props.attachments]);

  // Revealed values never stay visible behind a closed drawer.
  useEffect(() => {
    if (!props.open) setRevealed({});
  }, [props.open]);

  const startNew = () => {
    props.onNewDraftChange({ ...addDraft, open: true });
    setEditing(null);
    window.setTimeout(() => {
      editorRef.current?.scrollIntoView({ block: "nearest" });
      editorRef.current?.querySelector("input")?.focus();
    }, 0);
  };
  const startEdit = (sec: SecretView) => {
    setEditing(sec);
    window.setTimeout(() => {
      editorRef.current?.scrollIntoView({ block: "nearest" });
      editorRef.current?.querySelector("input")?.focus();
    }, 0);
  };

  // Forget revealed values (and any half-filled Move form) when the page changes.
  useEffect(() => {
    setRevealed({});
    setMoving(null);
    setEditing(null);
  }, [props.pageId]);

  const jumpCandidate = (c: SecretCandidate) => {
    const { from, to } = utf16Range(props.body, c);
    props.onJump(from, to);
  };

  // Open the review form for a detection and show it in the note alongside.
  const startCandidate = (c: SecretCandidate) => {
    const { from, to } = utf16Range(props.body, c);
    setMoving({ kind: "candidate", c, value: props.body.slice(from, to) });
    props.onJump(from, to);
  };

  const chips = useMemo(() => {
    const out: Record<string, { from: number; to: number }> = {};
    for (const s of props.secrets) {
      const r = chipRange(props.body, s.id);
      if (r) out[s.id] = r;
    }
    return out;
  }, [props.body, props.secrets]);

  const attachChips = useMemo(() => {
    const out: Record<string, { from: number; to: number }> = {};
    for (const a of props.attachments) {
      const r = attachmentRange(props.body, a.id);
      if (r) out[a.id] = r;
    }
    return out;
  }, [props.body, props.attachments]);

  // "Review…" on the page banner: open the form for the first detection.
  useEffect(() => {
    if (props.review === 0) return;
    props.onReviewHandled();
    if (props.candidates[0]) startCandidate(props.candidates[0]);
  }, [props.review]);

  // Right-click → "Move to Secrets…" in the editor: review that detection.
  useEffect(() => {
    const req = props.reviewCandidate;
    if (!req || req.nonce === 0) return;
    props.onReviewCandidateHandled?.();
    const c =
      props.candidates.find((x) => x.fingerprint === req.fingerprint && x.start_utf16 === req.start_utf16) ??
      props.candidates.find((x) => x.fingerprint === req.fingerprint);
    if (c) startCandidate(c);
  }, [props.reviewCandidate?.nonce]);

  // "Move Selection to Secret…": ask Rust what in the selection is the secret.
  useEffect(() => {
    const sel = props.selection;
    if (!sel) return;
    props.onSelectionHandled();
    backend
      .suggestSecretFromSelection(sel.text)
      .then((suggestion) => setMoving({ kind: "selection", sel, suggestion }))
      .catch((e) => props.toast(errorText(e)));
  }, [props.selection]);

  const copyText = async (what: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      props.toast(`Copied ${what}.`);
    } catch (e) {
      props.toast(errorText(e));
    }
  };

  const toggle = async (s: SecretView) => {
    if (revealed[s.id] !== undefined) {
      setRevealed(({ [s.id]: _gone, ...rest }) => rest);
      return;
    }
    try {
      const v = await withSecretAuth(s.id, "show", () => backend.revealSecret(s.id, props.vaultId));
      if (v === null) return;
      setRevealed((r) => ({ ...r, [s.id]: v }));
      window.setTimeout(() => setRevealed(({ [s.id]: _gone, ...rest }) => rest), REVEAL_MS);
    } catch (e) {
      props.toast(errorText(e));
    }
  };

  const copy = async (s: SecretView) => {
    try {
      const done = await withSecretAuth(s.id, "copy", () => backend.copySecret(s.id, 30, props.vaultId));
      if (done === null) return;
      props.toast(`Copied “${s.label}” — the clipboard clears in 30 s.`);
    } catch (e) {
      props.toast(errorText(e));
    }
  };

  const remove = async (s: SecretView) => {
    const vaultId = props.vaultId;
    if (!(await confirmDialog({
      title: "Delete secret",
      message: `Delete the secret “${s.label}”? The placeholder in the page will stay until you remove it.`,
      okLabel: "Delete",
      destructive: true,
    }))) return;
    try {
      await backend.deleteSecret(s.id, vaultId);
      props.onChanged();
    } catch (e) {
      props.toast(errorText(e));
    }
  };

  const saveAttachment = async (a: AttachmentInfo) => {
    const dest = await save({ defaultPath: a.filename });
    if (!dest) return;
    try {
      await backend.exportAttachment(a.id, dest);
      props.toast(`Saved ${a.filename}.`);
    } catch (e) {
      props.toast(errorText(e));
    }
  };

  const removeAttachment = async (a: AttachmentInfo) => {
    const vaultId = props.vaultId;
    if (!(await confirmDialog({
      title: "Delete attachment",
      message: `Delete the attachment “${a.filename}”?`,
      okLabel: "Delete",
      destructive: true,
    }))) return;
    try {
      await backend.deleteAttachment(a.id, vaultId);
      props.onChanged();
    } catch (e) {
      props.toast(errorText(e));
    }
  };

  const n = props.candidates.length;

  return (
    <aside className="drawer safe-area" hidden={!props.open} aria-hidden={!props.open}>
      <div className="drawer-head">
        <h3>🔑 Secrets</h3>
        <button className="icon-btn" onClick={props.onClose} aria-label="Close secrets">
          ✕
        </button>
      </div>
      {n > 0 && (
        <div className="banner warn">
          <div>
            Detected {n} secret{n === 1 ? "" : "s"} in this page
          </div>
          <button className="primary" onClick={props.onExtractAll} disabled={props.busy}>
            Move to Secrets
          </button>
          <ul className="candidates">
            {props.candidates.map((c) => (
              <li key={`${c.start_utf16}-${c.kind}`}>
                <button type="button" className="cand-info jump-link" onClick={() => jumpCandidate(c)} title="Jump to this secret in the note">
                  <span>
                    <b>{c.suggested_label}</b> <code>{c.masked_preview}</code> <span className="jump-ind" aria-hidden="true">↗</span>
                  </span>
                  {c.suggested_username && <span className="muted small cand-user">{c.suggested_username}</span>}
                </button>
                <span className="row">
                  <button onClick={() => startCandidate(c)} disabled={props.busy} title="Jump to this secret in the note and review the details before moving it">
                    Show
                  </button>
                  <button type="button" className="small not-secret-btn" onClick={() => props.onDismiss(c)} title="Mark as not a secret on this page">
                    Not a secret
                  </button>
                </span>
              </li>
            ))}
          </ul>
        </div>
      )}
      {moving && (
        <MoveForm
          key={moving.kind === "candidate" ? `c-${moving.c.fingerprint}` : "sel"}
          target={moving}
          busy={props.busy}
          pageId={props.pageId}
          vaultId={props.vaultId}
          onCancel={() => setMoving(null)}
          onDismiss={(c) => {
            setMoving(null);
            props.onDismiss(c);
          }}
          onDone={() => {
            setMoving(null);
            setRevealed({});
            props.onChanged();
          }}
          onExtractOne={props.onExtractOne}
          onReplaceInEditor={props.onReplaceInEditor}
        />
      )}
      <div ref={editorRef}>
        {(editing || addDraft.open) && (
          <SecretEditor
            key={editing ? editing.id : "new"}
            pageId={props.pageId}
            vaultId={props.vaultId}
            secret={editing}
            draft={addDraft}
            onDraft={props.onNewDraftChange}
            onClose={() => (editing ? setEditing(null) : props.onNewDraftChange(null))}
            onSaved={(placeholder, renamed) => {
              if (editing) setEditing(null);
              else props.onNewDraftChange(null);
              setRevealed({});
              if (renamed) props.onRenamed(renamed.id, renamed.label);
              else props.onChanged();
              if (placeholder) props.onInsert(placeholder);
            }}
          />
        )}
      </div>
      <ul className="secret-list" ref={listRef}>
        {props.secrets.length === 0 && <li className="muted">No secrets on this page.</li>}
        {props.secrets.map((s) => (
          <li key={s.id} data-item-id={s.id} className={props.highlight === s.id ? "highlight" : ""}>
            <div className="secret-top">
              {chips[s.id] ? (
                <button
                  type="button"
                  className="jump-link secret-jump"
                  title="Jump to chip in note"
                  onClick={() => {
                    const r = chipRange(props.body, s.id);
                    if (r) props.onJump(r.from, r.to);
                  }}
                >
                  <b>{s.label}</b> <span className="jump-ind" aria-hidden="true">↗</span>
                </button>
              ) : (
                <b>{s.label}</b>
              )}
              <span className="tag">{s.kind_label}</span>
              {!chips[s.id] && (
                <span className="tag warn" title="No reference to this secret in the note, so it is easy to lose track of">
                  not in note
                </span>
              )}
            </div>
            {s.username && (
              <div className="secret-meta">
                <span className="muted small">User</span> <span className="ellipsis" title={s.username}>{s.username}</span>
                <button onClick={() => void copyText("the username", s.username ?? "")} title="Copy the username / account">
                  Copy
                </button>
              </div>
            )}
            {s.url && (
              <div className="secret-meta">
                <span className="muted small">URL</span>{" "}
                {/^https?:\/\//i.test(s.url) ? (
                  <a href={s.url} className="ellipsis" title={s.url} onClick={(e) => { e.preventDefault(); props.onOpenUrl(s.url ?? ""); }}>
                    {s.url}
                  </a>
                ) : (
                  <span className="ellipsis" title={s.url}>{s.url}</span>
                )}
                <button onClick={() => void copyText("the URL", s.url ?? "")} title="Copy the URL / host">
                  Copy
                </button>
              </div>
            )}
            <code className="secret-value">{revealed[s.id] ?? s.masked}</code>
            {s.notes && <div className="muted small">{s.notes}</div>}
            <div className="row wrap">
              <button onClick={() => void toggle(s)}>{revealed[s.id] !== undefined ? "Hide" : "Show"}</button>
              <button onClick={() => void copy(s)}>Copy</button>
              <button onClick={() => startEdit(s)}>Edit</button>
              {!chips[s.id] && (
                <button onClick={() => props.onInsert(`[[secret:${s.id}|${s.label}]]`)} title="Add a reference to this secret at the cursor (or the end of the note)">
                  Insert link
                </button>
              )}
              <button className="danger" onClick={() => void remove(s)}>
                Delete
              </button>
            </div>
          </li>
        ))}
      </ul>
      <div className="row wrap">
        <button onClick={startNew} disabled={addDraft.open}>＋ Add Secret</button>
        <button onClick={props.onPickSelection} title="Highlight text in the page first">
          Move Selection…
        </button>
      </div>

      <div className="drawer-head">
        <h3>📎 Attachments</h3>
      </div>
      <ul className="secret-list">
        {props.attachments.length === 0 && <li className="muted">No attachments.</li>}
        {props.attachments.map((a) => (
          <li key={a.id} data-item-id={a.id} className={props.highlight === a.id ? "highlight" : ""}>
            <div className="secret-top">
              {attachChips[a.id] ? (
                <button
                  type="button"
                  className="jump-link secret-jump"
                  title="Jump to the link in the note"
                  onClick={() => {
                    const r = attachChips[a.id];
                    if (r) props.onJump(r.from, r.to);
                  }}
                >
                  <b className="ellipsis">{a.filename}</b> <span className="jump-ind" aria-hidden="true">↗</span>
                </button>
              ) : (
                <b className="ellipsis">{a.filename}</b>
              )}
              <span className="tag">{formatBytes(a.size)}</span>
            </div>
            <div className="row wrap">
              <button
                onClick={() =>
                  props.onInsert(a.mime_type.startsWith("image/") ? `![${a.filename}](attachment:${a.id})` : `[${a.filename}](attachment:${a.id})`)
                }
              >
                Insert
              </button>
              <button onClick={() => void saveAttachment(a)}>Save As…</button>
              <button className="danger" onClick={() => void removeAttachment(a)}>
                Delete
              </button>
            </div>
          </li>
        ))}
      </ul>
      <button onClick={props.onAttach}>＋ Attach File…</button>

    </aside>
  );
}

/**
 * Add / edit a secret, docked inside the drawer (no backdrop, nothing that
 * closes on an outside click) so the note stays selectable beside it. A *new*
 * secret's fields live in the app-held draft; editing keeps local state.
 */
function SecretEditor(props: {
  pageId: string;
  vaultId?: string;
  secret: SecretView | null;
  draft: NewSecretDraft;
  onDraft: (d: NewSecretDraft | null) => void;
  onClose: () => void;
  onSaved: (placeholder?: string, renamed?: { id: string; label: string }) => void;
}) {
  const s = props.secret;
  const [local, setLocal] = useState<NewSecretDraft>({
    ...EMPTY_SECRET_DRAFT,
    open: true,
    label: s?.label ?? "",
    kind: s?.kind ?? "Password",
    notes: s?.notes ?? "",
    username: s?.username ?? "",
    url: s?.url ?? "",
  });
  const f = s ? local : props.draft;
  const patch = (p: Partial<NewSecretDraft>) => (s ? setLocal((d) => ({ ...d, ...p })) : props.onDraft({ ...props.draft, ...p }));
  const { label, kind, value, notes, username, url } = f;
  const setLabel = (v: string) => patch({ label: v });
  const setKind = (v: SecretKind) => patch({ kind: v });
  const setValue = (v: string) => patch({ value: v });
  const setNotes = (v: string) => patch({ notes: v });
  const setUsername = (v: string) => patch({ username: v });
  const setUrl = (v: string) => patch({ url: v });
  const [changeValue, setChangeValue] = useState(!s);
  const [show, setShow] = useState(false);
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);

  const loadCurrent = async () => {
    if (!s) return;
    try {
      const v = await withSecretAuth(s.id, "edit", () => backend.revealSecret(s.id, props.vaultId));
      if (v === null) return;
      setValue(v);
      setChangeValue(true);
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const submit = async () => {
    if (!label.trim()) return setErr("Please give the secret a label.");
    if (changeValue && !value) return setErr("Please enter the value.");
    setBusy(true);
    try {
      if (s) {
        const updated = await backend.updateSecret(s.id, label.trim(), kind, changeValue ? value : null, notes, username, url, props.vaultId);
        // A new label also has to reach the `[[secret:…|label]]` references in the page.
        props.onSaved(undefined, updated.label !== s.label ? { id: s.id, label: updated.label } : undefined);
      } else {
        const created = await backend.addSecret(props.pageId, label, kind, value, notes, username, url, props.vaultId);
        // Always link it from the page, so a secret can't be left without a reference.
        props.onSaved(`[[secret:${created.id}|${created.label}]]`);
      }
    } catch (e) {
      setErr(errorText(e));
      setBusy(false);
    }
  };

  return (
    <div className="secret-editor">
      <form
        className="move-form"
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        <div className="secret-top">
          <b>{s ? "Edit Secret" : "New Secret"}</b>
          {!s && <span className="muted small">Draft kept until you Save or Cancel</span>}
        </div>
        <label>
          Label
          <input value={label} onChange={(e) => setLabel(e.target.value)} />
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
        <label>
          Username / Account
          <input value={username} onChange={(e) => setUsername(e.target.value)} autoComplete="off" placeholder="user@example.com" />
        </label>
        <label>
          URL / Host
          <input value={url} onChange={(e) => setUrl(e.target.value)} autoComplete="off" placeholder="https://example.com" />
        </label>
        {changeValue ? (
          <label>
            Value
            {kind === "PrivateKey" || kind === "ConnectionString" ? (
              <textarea className={`mono ${show ? "" : "masked"}`} rows={5} value={value} onChange={(e) => setValue(e.target.value)} spellCheck={false} />
            ) : (
              <input
                className="mono"
                type={show ? "text" : "password"}
                value={value}
                onChange={(e) => setValue(e.target.value)}
                autoComplete="off"
                autoCapitalize="off"
                autoCorrect="off"
                spellCheck={false}
              />
            )}
            <span className="row">
              <button type="button" onClick={() => setShow(!show)}>
                {show ? "Hide" : "Show"}
              </button>
            </span>
          </label>
        ) : (
          <div className="row">
            <span className="muted">Value unchanged.</span>
            <button type="button" onClick={() => void loadCurrent()}>
              Change value…
            </button>
          </div>
        )}
        <label>
          Notes (not secret)
          <input value={notes} onChange={(e) => setNotes(e.target.value)} />
        </label>
        {!s && <p className="hint">A reference to this secret is added to the page at the cursor (or the end of the page).</p>}
        {err && <p className="error">{err}</p>}
        <div className="row end">
          <button type="button" onClick={props.onClose} title={s ? "Discard changes" : "Discard this draft"}>
            Cancel
          </button>
          <button className="primary" type="submit" disabled={busy}>
            Save
          </button>
        </div>
      </form>
    </div>
  );
}

type MoveTarget =
  | { kind: "candidate"; c: SecretCandidate; value: string }
  | { kind: "selection"; sel: EditorSelection; suggestion: SelectionSuggestion };

type ReplaceMode = "value" | "all";

/** Inline "Move to Secrets" form, pre-filled from the text around the secret. */
function MoveForm(props: {
  target: MoveTarget;
  busy: boolean;
  pageId: string;
  vaultId?: string;
  onCancel: () => void;
  onDismiss: (c: SecretCandidate) => void;
  onDone: () => void;
  onExtractOne: (c: SecretCandidate, meta?: SecretMeta) => Promise<void>;
  onReplaceInEditor: (start: number, end: number, expected: string, placeholder: string) => void;
}) {
  const t = props.target;
  const init =
    t.kind === "candidate"
      ? { label: t.c.suggested_label, username: t.c.suggested_username ?? "", url: t.c.suggested_url ?? "", value: t.value, kind: t.c.kind }
      : { label: t.suggestion.label, username: t.suggestion.username ?? "", url: t.suggestion.url ?? "", value: t.suggestion.value, kind: t.suggestion.kind };
  const [label, setLabel] = useState(init.label);
  const [username, setUsername] = useState(init.username);
  const [url, setUrl] = useState(init.url);
  const [notes, setNotes] = useState("");
  const [value, setValue] = useState(init.value);
  const [show, setShow] = useState(false);
  const [mode, setMode] = useState<ReplaceMode>(
    t.kind === "selection" && t.suggestion.value_start_utf16 === 0 && t.suggestion.value_end_utf16 === t.sel.text.length ? "all" : "value",
  );
  const [err, setErr] = useState("");
  const [saving, setSaving] = useState(false);
  const multiline = init.kind === "PrivateKey" || init.kind === "ConnectionString" || value.includes("\n");

  const submit = async () => {
    if (!label.trim()) return setErr("Please give the secret a label.");
    if (!value) return setErr("Please enter the secret value.");
    setSaving(true);
    setErr("");
    try {
      if (t.kind === "candidate") {
        await props.onExtractOne(t.c, {
          label,
          kind: init.kind,
          username,
          url,
          notes,
          value: value !== init.value ? value : undefined,
        });
      } else {
        const created = await backend.addSecret(props.pageId, label, init.kind, value, notes, username, url, props.vaultId);
        const placeholder = `[[secret:${created.id}|${created.label}]]`;
        const { sel, suggestion } = t;
        if (mode === "value") {
          props.onReplaceInEditor(
            sel.start + suggestion.value_start_utf16,
            sel.start + suggestion.value_end_utf16,
            sel.text.slice(suggestion.value_start_utf16, suggestion.value_end_utf16),
            placeholder,
          );
        } else if (mode === "all") {
          props.onReplaceInEditor(sel.start, sel.end, sel.text, placeholder);
        }
      }
      props.onDone();
    } catch (e) {
      setErr(errorText(e));
      setSaving(false);
    }
  };

  return (
    <form
      className="move-form"
      onSubmit={(e) => {
        e.preventDefault();
        void submit();
      }}
    >
      <div className="secret-top">
        <b>{t.kind === "candidate" ? "Move to Secrets" : "Move selection to Secrets"}</b>
      </div>
      <label>
        Label
        <input value={label} onChange={(e) => setLabel(e.target.value)} autoFocus />
      </label>
      <label>
        Username / Account
        <input value={username} onChange={(e) => setUsername(e.target.value)} autoComplete="off" />
      </label>
      <label>
        URL / Host
        <input value={url} onChange={(e) => setUrl(e.target.value)} autoComplete="off" />
      </label>
      <label>
        Notes
        <input value={notes} onChange={(e) => setNotes(e.target.value)} />
      </label>
      <label>
        Secret value
        {multiline ? (
          <textarea className={`mono ${show ? "" : "masked"}`} rows={4} value={value} onChange={(e) => setValue(e.target.value)} spellCheck={false} />
        ) : (
          <input
            className="mono"
            type={show ? "text" : "password"}
            value={value}
            onChange={(e) => setValue(e.target.value)}
            autoComplete="off"
            autoCapitalize="off"
            autoCorrect="off"
            spellCheck={false}
          />
        )}
      </label>
      <div className="row">
        <button type="button" onClick={() => setShow(!show)}>
          {show ? "Hide" : "Show"}
        </button>
      </div>
      {t.kind === "selection" && (
        <fieldset className="replace-mode">
          <legend className="muted small">In the page</legend>
          {t.suggestion.value_start_utf16 !== 0 || t.suggestion.value_end_utf16 !== t.sel.text.length ? (
            <label className="check">
              <input type="radio" checked={mode === "value"} onChange={() => setMode("value")} /> Replace only the secret value
            </label>
          ) : null}
          <label className="check">
            <input type="radio" checked={mode === "all"} onChange={() => setMode("all")} /> Replace the whole selection
          </label>
        </fieldset>
      )}
      <p className="hint">
        {t.kind === "candidate"
          ? "Only the secret value is replaced with a placeholder — the service name, username and other lines stay in your note."
          : "The value is saved encrypted in this page's Secrets."}
      </p>
      {err && <p className="error">{err}</p>}
      <div className="row wrap">
        <button className="primary" type="submit" disabled={saving || props.busy}>
          Save & Replace in Note
        </button>
        {t.kind === "candidate" && (
          <button type="button" onClick={() => props.onDismiss(t.c)} title="Mark as not a secret on this page">
            Not a secret
          </button>
        )}
        <button type="button" onClick={props.onCancel}>
          Cancel
        </button>
      </div>
    </form>
  );
}
