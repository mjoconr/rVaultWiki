import { useCallback, useEffect, useState } from "react";
import { backend, errorText } from "../api";
import type { SealedSecretItem, UnsealedSecretView } from "../types";
import { PasswordInput } from "./PasswordInput";
import { confirmDialog } from "./PromptDialog";

interface Props {
  vaultId?: string;
  nodeId?: string | null;
  highlightSecretId?: string | null;
  phone?: boolean;
  /** Vault owner on this device; only the owner may delete sealed secrets. */
  isOwner?: boolean;
  onClose: () => void;
  onChanged?: () => void;
  onOpenPrimaryPage?: (pageId: string) => void;
  onToast?: (msg: string) => void;
}

function formatLocalDateTime(ms: number): string {
  try {
    return new Intl.DateTimeFormat(undefined, {
      year: "numeric",
      month: "short",
      day: "numeric",
      hour: "2-digit",
      minute: "2-digit",
      timeZoneName: "short",
    }).format(new Date(ms));
  } catch {
    return new Date(ms).toLocaleString();
  }
}

export function SealedSecretsPanel(p: Props) {
  const [items, setItems] = useState<SealedSecretItem[]>([]);
  const [loading, setLoading] = useState(true);
  const [err, setErr] = useState<string | null>(null);
  const [revealed, setRevealed] = useState<Record<string, UnsealedSecretView>>({});
  const [movingId, setMovingId] = useState<string | null>(null);
  const [targetPage, setTargetPage] = useState("Collected secrets");
  const [busyId, setBusyId] = useState<string | null>(null);
  const [deletingId, setDeletingId] = useState<string | null>(null);

  // Inline passphrase prompt when the owner's X25519 private key hasn't been unwrapped yet.
  const [pendingAction, setPendingAction] = useState<{
    kind: "reveal" | "copy" | "move";
    item: SealedSecretItem;
  } | null>(null);
  const [passphrase, setPassphrase] = useState("");
  const [passErr, setPassErr] = useState<string | null>(null);

  const load = useCallback(async () => {
    setLoading(true);
    setErr(null);
    try {
      const list = await backend.listSealedSecrets(p.vaultId, p.nodeId ?? undefined);
      setItems(list);
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setLoading(false);
    }
  }, [p.vaultId, p.nodeId]);

  useEffect(() => {
    load();
  }, [load]);

  const runAction = async (
    kind: "reveal" | "copy" | "move",
    item: SealedSecretItem,
    pw?: string
  ) => {
    setBusyId(item.id);
    setErr(null);
    setPassErr(null);
    try {
      if (kind === "reveal") {
        const res = await backend.revealSealedSecret(item.id, item.vault_id, pw);
        setRevealed((prev) => ({ ...prev, [item.id]: res }));
      } else if (kind === "copy") {
        await backend.copySealedSecret(item.id, item.vault_id, pw, 30);
        p.onToast?.("Copied sealed secret — clipboard clears in 30s");
      } else if (kind === "move") {
        const res = await backend.moveSealedSecretToPrimary({
          secretId: item.id,
          vaultId: item.vault_id,
          targetPageName: targetPage.trim() || "Collected secrets",
          passphrase: pw,
        });
        setRevealed((prev) => {
          const next = { ...prev };
          delete next[item.id];
          return next;
        });
        setMovingId(null);
        p.onToast?.(
          res.already_moved
            ? `Already collected into "${res.target_page_name}"`
            : `Moved to "${res.target_page_name}" in your primary vault`
        );
        await load();
        p.onChanged?.();
        if (p.onOpenPrimaryPage && !res.already_moved) {
          // Keep panel open so user can collect remaining secrets, or navigate via button.
        }
      }
      setPendingAction(null);
      setPassphrase("");
    } catch (e) {
      const msg = errorText(e);
      if (msg.includes("SEALED_KEY_LOCKED") || msg.includes("SECRET_AUTH_REQUIRED")) {
        setPendingAction({ kind, item });
        if (pw) {
          setPassErr("Incorrect passphrase — please try again.");
        }
      } else {
        if (pw) setPassErr(msg);
        else setErr(msg);
      }
    } finally {
      setBusyId(null);
    }
  };

  const deleteItem = async (item: SealedSecretItem) => {
    const ok = await confirmDialog({
      title: "Delete sealed secret",
      message: "Delete the sealed secret \u201c" + item.label + "\u201d? It will be removed from this vault and from your other devices when they sync. This cannot be undone.",
      okLabel: "Delete",
      destructive: true,
    });
    if (!ok) return;
    setDeletingId(item.id);
    setErr(null);
    try {
      await backend.deleteSealedSecret(item.id, item.vault_id);
      setRevealed((prev) => {
        const next = { ...prev };
        delete next[item.id];
        return next;
      });
      if (movingId === item.id) setMovingId(null);
      p.onToast?.("Deleted sealed secret \u201c" + item.label + "\u201d");
      await load();
      p.onChanged?.();
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setDeletingId(null);
    }
  };

  const handlePassSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    if (!pendingAction || !passphrase) return;
    runAction(pendingAction.kind, pendingAction.item, passphrase);
  };

  return (
    <aside className={`outline-drawer ${p.phone ? "outline-sheet safe-area" : ""}`} aria-label="Sealed secrets">
      <div className="drawer-head">
        <h3>{p.nodeId ? "Node Sealed Secrets" : "Pending Sealed Secrets"}</h3>
        <button className="icon-btn" onClick={p.onClose} aria-label="Close sealed secrets">
          {p.phone ? "Done" : "×"}
        </button>
      </div>

      <p className="muted small outline-drawer-hint">
        Deposited using your public key. Agents cannot read these back. Kept until you move or delete them.
      </p>

      {pendingAction && (
        <form className="sealed-unlock-box" onSubmit={handlePassSubmit}>
          <div className="small">
            <strong>Unlock sealed secret key</strong> to {pendingAction.kind}{" "}
            <em>{pendingAction.item.label}</em>:
          </div>
          <PasswordInput
            value={passphrase}
            onChange={(e) => setPassphrase(e.target.value)}
            placeholder="Sealed key passphrase"
            autoFocus
          />
          {passErr && <div className="error small">{passErr}</div>}
          <div className="row gap-sm">
            <button type="submit" className="primary small" disabled={!passphrase || busyId !== null}>
              Unlock &amp; Continue
            </button>
            <button
              type="button"
              className="small"
              onClick={() => {
                setPendingAction(null);
                setPassphrase("");
                setPassErr(null);
              }}
            >
              Cancel
            </button>
          </div>
        </form>
      )}

      {err && <div className="error small">{err}</div>}
      {loading && <div className="muted small">Loading sealed secrets…</div>}
      {!loading && items.length === 0 && (
        <div className="muted small">No pending sealed secrets.</div>
      )}

      <div className="sealed-list">
        {items.map((item) => {
          const shown = revealed[item.id];
          const isHighlighted = p.highlightSecretId === item.id;
          const isBusy = busyId === item.id;
          return (
            <div
              key={item.id}
              className={`sealed-card ${isHighlighted ? "highlight" : ""}`}
            >
              <div className="sealed-card-head">
                <strong className="sealed-label">🔒 {item.label}</strong>
                <span className="muted small">{item.author}</span>
              </div>
              <div className="muted tiny">
                {formatLocalDateTime(item.created_at)}
                {!p.vaultId && ` · ${item.vault_name}`}
              </div>
              {item.node_text && (
                <div className="sealed-node-ref small muted">
                  Node: {item.node_text.replace(/\[\[secret:[^\]]+\]\]/g, "").trim() || item.node_id}
                </div>
              )}

              {shown && (
                <div className="sealed-revealed">
                  {shown.username && (
                    <div className="small">
                      <span className="muted">User:</span> <code>{shown.username}</code>
                    </div>
                  )}
                  {shown.url && (
                    <div className="small">
                      <span className="muted">URL:</span> <code>{shown.url}</code>
                    </div>
                  )}
                  <pre className="sealed-value">{shown.value}</pre>
                  {shown.notes && <div className="small muted">{shown.notes}</div>}
                </div>
              )}

              <div className="sealed-actions">
                {shown ? (
                  <button
                    className="small"
                    onClick={() =>
                      setRevealed((prev) => {
                        const next = { ...prev };
                        delete next[item.id];
                        return next;
                      })
                    }
                  >
                    Hide
                  </button>
                ) : (
                  <button
                    className="small"
                    disabled={isBusy}
                    onClick={() => runAction("reveal", item)}
                  >
                    Show
                  </button>
                )}
                <button
                  className="small"
                  disabled={isBusy}
                  onClick={() => runAction("copy", item)}
                >
                  Copy
                </button>
                <button
                  className="small primary"
                  disabled={isBusy}
                  onClick={() => setMovingId(movingId === item.id ? null : item.id)}
                >
                  Move to Primary
                </button>
                {p.isOwner && (
                  <button
                    className="small danger sealed-delete"
                    disabled={isBusy || deletingId !== null}
                    onClick={() => deleteItem(item)}
                  >
                    {deletingId === item.id ? "Deleting\u2026" : "Delete"}
                  </button>
                )}
              </div>

              {movingId === item.id && (
                <div className="sealed-move-box">
                  <label className="small">
                    Target page in primary vault:
                    <input
                      type="text"
                      value={targetPage}
                      onChange={(e) => setTargetPage(e.target.value)}
                      placeholder="Collected secrets"
                    />
                  </label>
                  <div className="row gap-sm">
                    <button
                      className="small primary"
                      disabled={isBusy}
                      onClick={() => runAction("move", item)}
                    >
                      Confirm Move
                    </button>
                    <button className="small" onClick={() => setMovingId(null)}>
                      Cancel
                    </button>
                  </div>
                </div>
              )}
            </div>
          );
        })}
      </div>
    </aside>
  );
}
