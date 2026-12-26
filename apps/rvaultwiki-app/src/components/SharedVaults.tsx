// Shared member vaults (rVaultSync shared-vault provisioning and remote wipe).
//
// * `JoinSharedVaultDialog`: join a vault someone shared with you, using a
//   `rvault-join:v1:` invite from the vault owner plus the server address and
//   the vault's master password. The copy is kept in private app storage.
// * `SharedMembersPanel` (Settings → Sync, owners only): mint member invites,
//   see members and revoke them.
import { useCallback, useEffect, useState } from "react";
import { backend, errorText } from "../api";
import type { MemberInvite, SharedMembers, VaultInfo } from "../types";
import { Modal } from "./Modal";
import { PasswordInput } from "./PasswordInput";

export const MEMBER_RESTRICTED_HINT =
  "This is a shared vault you joined as a member. Saving backups and exporting are turned off for member vaults.";

export function JoinSharedVaultDialog(props: { onClose: () => void; onDone: (v: VaultInfo) => void }) {
  const [url, setUrl] = useState("https://");
  const [code, setCode] = useState("");
  const [pw, setPw] = useState("");
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const submit = async () => {
    setBusy(true);
    setErr("");
    try {
      props.onDone(await backend.joinMemberInvite(url, code.trim(), pw, name));
    } catch (e) {
      setErr(errorText(e));
      setBusy(false);
    }
  };
  return (
    <Modal title="Join a Shared Vault" onClose={props.onClose}>
      <p className="hint">
        Paste the <code>rvault-join:v1:…</code> invite from the vault owner, and the sync server address they gave you. You
        also need the shared vault's master password, which the owner shares separately. The vault is kept in this app's
        private storage. If the owner later removes your access, it is deleted from this device.
      </p>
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
          Shared-vault invite
          <input
            value={code}
            onChange={(e) => setCode(e.target.value)}
            className="mono"
            placeholder="rvault-join:v1:..."
            autoComplete="off"
            spellCheck={false}
          />
        </label>
        <label>
          Master password of the shared vault
          <PasswordInput value={pw} onChange={(e) => setPw(e.target.value)} autoComplete="current-password" />
        </label>
        <label>
          Name on this device
          <input value={name} onChange={(e) => setName(e.target.value)} placeholder="Shared Vault" />
        </label>
        {err && <p className="error">{err}</p>}
        <div className="row end">
          <button type="button" onClick={props.onClose}>
            Cancel
          </button>
          <button className="primary" type="submit" disabled={busy || !code.trim() || !pw}>
            {busy ? "Joining…" : "Join Vault"}
          </button>
        </div>
      </form>
    </Modal>
  );
}

const when = (ms: number | null) => (ms ? new Date(ms).toLocaleString() : "");

export function SharedMembersPanel() {
  const [data, setData] = useState<SharedMembers | null>(null);
  const [label, setLabel] = useState("");
  const [invite, setInvite] = useState<MemberInvite | null>(null);
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);
  const [unsupported, setUnsupported] = useState(false);
  const reload = useCallback(async () => {
    try {
      setData(await backend.listSharedMembers());
      setErr("");
    } catch (e) {
      setUnsupported(true);
      setErr(errorText(e));
    }
  }, []);
  useEffect(() => {
    void reload();
  }, [reload]);

  const act = async (f: () => Promise<void>) => {
    setBusy(true);
    try {
      await f();
      await reload();
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  if (unsupported) return null;

  const members = data?.tokens.filter((t) => t.role === "member") ?? [];
  const openInvites =
    data?.invites.filter((i) => !i.redeemed_at && !i.revoked_at && i.expires_at > Date.now()) ?? [];

  return (
    <div className="shared-members">
      <h4>Shared vault members</h4>
      <p className="hint">
        Invite someone to this vault as a member. Members can read and edit it, but cannot save backups or export from it.
        Revoking a member deletes their copy of this vault from their device.
      </p>
      <div className="row wrap">
        <input value={label} onChange={(e) => setLabel(e.target.value)} placeholder="Label (e.g. who it is for)" />
        <button
          disabled={busy}
          onClick={() =>
            void act(async () => {
              setInvite(await backend.createMemberInvite(label.trim() || null));
              setLabel("");
            })
          }
        >
          Create Member Invite
        </button>
      </div>
      {invite && (
        <div className="banner">
          <p>
            Send this invite, the sync server address and the vault's master password to the member. The invite works once
            and expires {when(invite.expires_at)}.
          </p>
          <div className="row wrap">
            <input className="mono" readOnly value={invite.code} onFocus={(e) => e.target.select()} />
            <button onClick={() => void navigator.clipboard?.writeText(invite.code)}>Copy</button>
            <button onClick={() => setInvite(null)}>Done</button>
          </div>
        </div>
      )}
      {err && <p className="error">{err}</p>}
      {openInvites.length > 0 && (
        <>
          <h5>Unused invites</h5>
          <ul className="vault-list">
            {openInvites.map((i) => (
              <li key={i.id} className="vault-row">
                <div className="vault-main">
                  <span>{i.label || "Invite"}</span>
                  <div className="small muted">Expires {when(i.expires_at)}</div>
                </div>
                <button className="danger" disabled={busy} onClick={() => void act(() => backend.revokeMemberInvite(i.id))}>
                  Revoke
                </button>
              </li>
            ))}
          </ul>
        </>
      )}
      {members.length > 0 && (
        <>
          <h5>Members</h5>
          <ul className="vault-list">
            {members.map((t) => (
              <li key={t.id} className="vault-row">
                <div className="vault-main">
                  <span>{t.label || "Member"}</span>
                  <div className="small muted">
                    {t.revoked_at ? `Revoked ${when(t.revoked_at)}` : `Added ${when(t.created_at)}`}
                  </div>
                </div>
                {!t.revoked_at && (
                  <button className="danger" disabled={busy} onClick={() => void act(() => backend.revokeMemberToken(t.id))}>
                    Revoke
                  </button>
                )}
              </li>
            ))}
          </ul>
        </>
      )}
    </div>
  );
}
