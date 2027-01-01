import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { backend, errorText } from "../api";
import type { MountedVaultView, SealedKeyStatus } from "../types";
import { PasswordInput } from "./PasswordInput";

interface Props {
  isMemberVault: boolean;
  onMountsChanged: () => void;
  onToast?: (msg: string) => void;
}

const MEMBER_INVITE_PREFIX = "rvault-join:v1:";

export function MountedVaultsSettings(p: Props) {
  const [mounts, setMounts] = useState<MountedVaultView[]>([]);
  const [keyStatus, setKeyStatus] = useState<SealedKeyStatus | null>(null);
  const [loading, setLoading] = useState(true);
  const [err, setErr] = useState<string | null>(null);
  const [syncingId, setSyncingId] = useState<string | null>(null);

  // Mount form state
  const [mode, setMode] = useState<"local" | "invite">("local");
  const [localPath, setLocalPath] = useState("");
  const [inviteCode, setInviteCode] = useState("");
  const [serverUrl, setServerUrl] = useState("");
  const [displayName, setDisplayName] = useState("");
  const [linkPrefix, setLinkPrefix] = useState("");
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);

  // Sealed keypair init form
  const [keyPassphrase, setKeyPassphrase] = useState("");
  const [keyBusy, setKeyBusy] = useState(false);

  const isMemberInvite = inviteCode.trim().startsWith(MEMBER_INVITE_PREFIX);

  const load = useCallback(async () => {
    setLoading(true);
    setErr(null);
    try {
      const [m, ks] = await Promise.all([
        backend.listMountedVaults(),
        backend.sealedSecretKeyStatus(),
      ]);
      setMounts(m);
      setKeyStatus(ks);
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  useEffect(() => {
    let alive = true;
    let unlisten: (() => void) | undefined;
    listen("mounts-reconciled", () => {
      if (alive) void load();
    })
      .then((fn) => {
        if (alive) unlisten = fn;
        else fn();
      })
      .catch(() => {});
    return () => {
      alive = false;
      unlisten?.();
    };
  }, [load]);

  if (p.isMemberVault) {
    return (
      <div className="muted small">
        Mounted shared vaults are managed from your primary personal vault.
      </div>
    );
  }

  const pickLocalVault = async () => {
    const picked = await open({
      multiple: false,
      filters: [{ name: "rVaultWiki Vault", extensions: ["vault"] }],
    });
    if (typeof picked === "string") {
      setLocalPath(picked);
    }
  };

  const handleMount = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setErr(null);
    try {
      await backend.mountSharedVault({
        display_name: displayName.trim() || undefined,
        link_prefix: linkPrefix.trim(),
        local_path: mode === "local" ? localPath.trim() : undefined,
        invite_code: mode === "invite" ? inviteCode.trim() : undefined,
        server_url: mode === "invite" && isMemberInvite ? serverUrl.trim() : undefined,
        password,
      });
      setLocalPath("");
      setInviteCode("");
      setServerUrl("");
      setDisplayName("");
      setLinkPrefix("");
      setPassword("");
      await load();
      p.onMountsChanged();
      p.onToast?.("Mounted shared vault");
    } catch (e2) {
      setErr(errorText(e2));
    } finally {
      setBusy(false);
    }
  };

  const handleUnmount = async (m: MountedVaultView) => {
    setErr(null);
    try {
      await backend.unmountSharedVault(m.id);
      await load();
      p.onMountsChanged();
      p.onToast?.(`Unmounted "${m.display_name}"`);
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const handleSyncMount = async (m: MountedVaultView) => {
    setErr(null);
    setSyncingId(m.shared_vault_id);
    try {
      const r = await backend.syncNow(m.shared_vault_id);
      await load();
      p.onMountsChanged();
      p.onToast?.(`Synced "${m.display_name}": pulled ${r.pulled}, pushed ${r.pushed}.`);
    } catch (e) {
      const msg = errorText(e);
      setErr(msg);
      await load();
      p.onMountsChanged();
    } finally {
      setSyncingId(null);
    }
  };

  const handleInitKey = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!keyPassphrase) return;
    setKeyBusy(true);
    setErr(null);
    try {
      const ks = await backend.initSealedSecretKey(keyPassphrase);
      setKeyStatus(ks);
      setKeyPassphrase("");
      p.onToast?.("Sealed secret keypair saved in your primary vault");
    } catch (e2) {
      setErr(errorText(e2));
    } finally {
      setKeyBusy(false);
    }
  };

  const handlePublishKey = async (targetVaultId: string, name: string) => {
    setErr(null);
    try {
      await backend.publishSealedSecretKey(targetVaultId);
      await load();
      p.onMountsChanged();
      p.onToast?.(`Published sealed-secret public key to "${name}"`);
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const copyFingerprint = async () => {
    if (!keyStatus?.key_id) return;
    try {
      await navigator.clipboard.writeText(keyStatus.key_id);
      p.onToast?.("Copied key_id fingerprint");
    } catch {
      // ignore
    }
  };

  return (
    <div className="stack gap-md">
      <section className="settings-section">
        <h4>Mounted Shared Vaults</h4>
        <p className="muted small">
          Mount separate encrypted shared vaults to open their outlines from the sidebar and their pages in tabs
          alongside your primary vault — without switching vaults or giving agents access
          to your personal vault.
        </p>

        {err && <div className="error small">{err}</div>}
        {loading && <div className="muted small">Loading mounts…</div>}

        {mounts.length === 0 && !loading && (
          <div className="muted small">No shared vaults mounted yet.</div>
        )}

        <div className="stack gap-sm">
          {mounts.map((m) => (
            <div key={m.id} className="mount-card">
              <div className="mount-card-head">
                <div>
                  <strong>{m.display_name}</strong>{" "}
                  <span className="shared-badge">[[{m.link_prefix}:…]]</span>
                </div>
                <div className="row gap-sm">
                  <span className={`tiny ${!m.open || m.sync_error ? "warn-text" : "ok-text"}`}>
                    {!m.open
                      ? "⚠ Error"
                      : m.sync_error
                        ? "⚠ Sync error"
                        : m.has_sync
                          ? "● Synced"
                          : "● Local"}
                  </span>
                  {m.open && m.has_sync && (
                    <button
                      type="button"
                      className="small"
                      disabled={syncingId === m.shared_vault_id}
                      onClick={() => handleSyncMount(m)}
                    >
                      {syncingId === m.shared_vault_id ? "Syncing…" : "Sync"}
                    </button>
                  )}
                  <button
                    type="button"
                    className="small danger"
                    onClick={() => handleUnmount(m)}
                  >
                    Unmount
                  </button>
                </div>
              </div>
              {m.error && <div className="error tiny">{m.error}</div>}
              {m.sync_error && <div className="error tiny">Sync: {m.sync_error}</div>}
              <div className="row gap-sm wrap tiny muted">
                <span>
                  {m.outlines.length} outline(s) · {m.pages.length} page(s)
                </span>
                {m.sync_role && <span>· {m.sync_role}</span>}
                {m.pending_sealed_secrets > 0 && (
                  <span>· 🔒 {m.pending_sealed_secrets} pending secret(s)</span>
                )}
                {keyStatus?.has_private_key && m.open && (
                  <span>
                    {m.sealed_key_id === keyStatus.key_id ? (
                      "· ✓ Drop-box key published"
                    ) : (
                      <button
                        type="button"
                        className="link-btn tiny"
                        onClick={() => handlePublishKey(m.shared_vault_id, m.display_name)}
                      >
                        Publish drop-box public key
                      </button>
                    )}
                  </span>
                )}
              </div>
            </div>
          ))}
        </div>

        <form className="mount-form stack gap-sm" onSubmit={handleMount}>
          <h5>Mount a Shared Vault</h5>
          <div className="seg">
            <button
              type="button"
              className={mode === "local" ? "active" : ""}
              onClick={() => setMode("local")}
            >
              Existing Local File
            </button>
            <button
              type="button"
              className={mode === "invite" ? "active" : ""}
              onClick={() => setMode("invite")}
            >
              Sync Invite Code
            </button>
          </div>

          {mode === "local" ? (
            <div className="row gap-sm">
              <input
                type="text"
                value={localPath}
                onChange={(e) => setLocalPath(e.target.value)}
                placeholder="/path/to/shared.vault"
              />
              <button type="button" className="small" onClick={pickLocalVault}>
                Browse…
              </button>
            </div>
          ) : (
            <>
              <input
                type="text"
                value={inviteCode}
                onChange={(e) => setInviteCode(e.target.value)}
                placeholder="rvault-invite:v1:… or rvault-join:v1:…"
              />
              {isMemberInvite && (
                <input
                  type="url"
                  value={serverUrl}
                  onChange={(e) => setServerUrl(e.target.value)}
                  placeholder="Sync server URL (https://sync.example.com)"
                  required
                />
              )}
            </>
          )}

          <div className="row gap-sm">
            <input
              type="text"
              value={displayName}
              onChange={(e) => setDisplayName(e.target.value)}
              placeholder="Display name (optional)"
            />
            <input
              type="text"
              value={linkPrefix}
              onChange={(e) => setLinkPrefix(e.target.value)}
              placeholder="Link prefix (e.g. Ops)"
              required
            />
          </div>

          <PasswordInput
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            placeholder="Shared vault password"
          />

          <button
            type="submit"
            className="primary small"
            disabled={
              busy ||
              !linkPrefix.trim() ||
              !password ||
              (mode === "local"
                ? !localPath.trim()
                : !inviteCode.trim() || (isMemberInvite && !serverUrl.trim()))
            }
          >
            {busy ? "Mounting…" : "Mount Shared Vault"}
          </button>
        </form>
      </section>

      <section className="settings-section">
        <h4>Sealed Secret Drop-Box Keypair</h4>
        <p className="muted small">
          Agents encrypt deposited passwords to your X25519 public key. Your private key is
          stored passphrase-wrapped inside this primary vault so it syncs encrypted to your
          other devices.
        </p>

        {keyStatus?.has_private_key ? (
          <div className="stack gap-sm">
            <div className="small">
              <strong>Key fingerprint (pin this on agents):</strong>
            </div>
            <div className="row gap-sm">
              <code className="fingerprint-code">{keyStatus.key_id}</code>
              <button type="button" className="small" onClick={copyFingerprint}>
                Copy
              </button>
            </div>
            {(() => {
              const unpublished = mounts.filter((m) => m.open && m.sealed_key_id !== keyStatus.key_id);
              if (unpublished.length === 0) return null;
              return (
                <div className="dropbox-publish-hint stack gap-sm">
                  <div className="small">
                    <strong>Publish to your mounted shared vaults:</strong> agents need this public key published in each mounted vault before they can drop sealed secrets.
                  </div>
                  <div className="row gap-sm wrap">
                    {unpublished.map((m) => (
                      <button
                        key={m.id}
                        type="button"
                        className="primary small"
                        onClick={() => handlePublishKey(m.shared_vault_id, m.display_name)}
                      >
                        Publish key to {m.display_name}
                      </button>
                    ))}
                  </div>
                </div>
              );
            })()}
          </div>
        ) : (
          <form className="stack gap-sm" onSubmit={handleInitKey}>
            <PasswordInput
              value={keyPassphrase}
              onChange={(e) => setKeyPassphrase(e.target.value)}
              placeholder="Passphrase to protect your sealed-secret private key"
            />
            <button
              type="submit"
              className="primary small"
              disabled={keyBusy || !keyPassphrase}
            >
              {keyBusy ? "Generating…" : "Initialize Sealed Secret Keypair"}
            </button>
          </form>
        )}
      </section>
    </div>
  );
}
