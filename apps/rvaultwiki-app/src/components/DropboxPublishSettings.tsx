import type { MountedVaultView, SealedKeyStatus } from "../types";

interface Props {
  mounts: MountedVaultView[];
  keyStatus: SealedKeyStatus | null;
  loading?: boolean;
  isMemberVault?: boolean;
  onPublish: (targetVaultId: string, name: string) => void;
}

function unavailableReason(m: MountedVaultView, keyStatus: SealedKeyStatus | null): string | null {
  if (m.sync_role === "member") return "Only the owner of this shared vault can publish a drop-box key to it.";
  if (!keyStatus?.has_private_key) return "Set up a drop-box keypair first.";
  if (!m.open) return "This shared vault is not open. Fix the vault error shown under Mounted Shared Vaults, then try again.";
  return null;
}

export function DropboxPublishSettings(p: Props) {
  let hint: string | null = null;
  if (p.isMemberVault) {
    hint = "Open your primary personal vault to publish a key to a shared vault you own.";
  } else if (p.loading && p.mounts.length === 0) {
    hint = "Loading shared vaults…";
  } else if (p.mounts.length === 0) {
    hint = p.keyStatus?.has_private_key
      ? "Mount a shared vault you own on this page to publish your key to it."
      : "Set up a drop-box keypair, then mount a shared vault you own on this page.";
  }

  return (
    <div className="dropbox-publish-hint stack gap-sm" role="group" aria-label="Publish drop-box key">
      <h5>Publish Drop-Box Key</h5>
      <p className="muted small">
        Publish your public key to a shared vault you own so agents can leave passwords for you there.
        Only the public key is published; your private key stays encrypted in your primary vault.
      </p>
      {hint !== null ? (
        <div className="stack gap-sm">
          <button type="button" className="small" disabled>Publish drop-box public key</button>
          <div className="muted small">{hint}</div>
        </div>
      ) : (
        p.mounts.map((m) => {
          const reason = unavailableReason(m, p.keyStatus);
          const published = reason === null && m.sealed_key_id === p.keyStatus?.key_id;
          return (
            <div key={m.id} className="row gap-sm wrap">
              <strong className="small">{m.display_name}</strong>
              {published ? (
                <span className="small ok-text">✓ Drop-box key published</span>
              ) : (
                <>
                  <button
                    type="button"
                    className="primary small"
                    disabled={reason !== null}
                    aria-describedby={reason ? "dropbox-publish-" + m.id : undefined}
                    onClick={() => {
                      if (reason === null) p.onPublish(m.shared_vault_id, m.display_name);
                    }}
                  >
                    Publish key to {m.display_name}
                  </button>
                  {reason && <span id={"dropbox-publish-" + m.id} className="muted small">{reason}</span>}
                </>
              )}
            </div>
          );
        })
      )}
    </div>
  );
}
