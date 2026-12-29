import { isPromptDialogOpen } from "./PromptDialog";
import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { backend } from "../api";
import { platformInfo } from "../hooks";
import type { SyncConfigView, VaultInfo } from "../types";

/**
 * Printable emergency sheet, modelled on rContact's. It holds how to recover
 * the vault, but never the master password, the sync token or any vault
 * contents (pages, secrets, attachments) — there are blank lines to write the
 * password by hand.
 */
export function EmergencySheet(props: { vault: VaultInfo; onClose: () => void }) {
  // null until the platform is known, so the desktop-only vault path never flashes on a phone.
  const [mobileApp, setMobileApp] = useState<boolean | null>(null);
  useEffect(() => {
    let alive = true;
    platformInfo().then((p) => alive && setMobileApp(p.mobile));
    return () => {
      alive = false;
    };
  }, []);
  // undefined = still loading, null = sync not configured (or could not be read)
  const [sync, setSync] = useState<SyncConfigView | null | undefined>(undefined);
  useEffect(() => {
    backend
      .getSyncConfig()
      .then((c) => setSync(c ?? null))
      .catch(() => setSync(null));
  }, []);
  useEffect(() => {
    document.body.classList.add("printing-sheet");
    const onKey = (e: KeyboardEvent) => {
      if (isPromptDialogOpen()) return;
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        props.onClose();
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => {
      document.body.classList.remove("printing-sheet");
      window.removeEventListener("keydown", onKey, true);
    };
  }, [props.onClose]);

  const syncServer =
    sync === undefined
      ? "…"
      : sync
        ? sync.server_url
        : props.vault.has_sync
          ? "Configured, but the address could not be read — see Settings → Sync"
          : "Not configured (vault lives only on this device and its backups)";

  return createPortal(
    <div className="sheet-overlay safe-area" role="dialog" aria-label="Emergency Sheet">
      <div className="sheet-toolbar no-print">
        <button className="primary" onClick={() => window.print()}>
          🖨 Print
        </button>
        <button onClick={props.onClose}>Close</button>
        {mobileApp === true && (
          <span className="sheet-hint">
            If no print dialog appears, take a screenshot of this sheet, or print it from the desktop app.
          </span>
        )}
      </div>
      <article className="emergency-sheet">
        <h1>rVaultWiki — Emergency Sheet</h1>
        <p className="sheet-sub">Keep this page somewhere safe, such as a home safe or with your will.</p>
        <table>
          <tbody>
            <tr>
              <th>Vault name</th>
              <td>{props.vault.name}</td>
            </tr>
            <tr>
              <th>Vault ID</th>
              <td className="mono">{props.vault.vault_id}</td>
            </tr>
            {mobileApp === false && props.vault.path && props.vault.sync_role !== "member" && (
              <tr>
                <th>Vault file</th>
                <td className="mono">{props.vault.path}</td>
              </tr>
            )}
            <tr>
              <th>Sync server</th>
              <td className="mono">{syncServer}</td>
            </tr>
            <tr>
              <th>Printed</th>
              <td>{new Date().toLocaleDateString()}</td>
            </tr>
          </tbody>
        </table>
        <h2>Master password (write by hand)</h2>
        <div className="write-lines">
          <span />
          <span />
          <span />
        </div>
        <h2>How to get back in</h2>
        <ol>
          <li>
            Install rVaultWiki from github.com/mjoconr/rVaultWiki/releases on a computer, or from the App Store on an
            iPhone or iPad.
          </li>
          <li>
            If you have a backup file (<em>.vault</em>): on a computer, copy it into rVaultWiki's vault folder (macOS:{" "}
            <span className="mono">~/Library/Application Support/io.github.mjoconr.rvaultwiki/vaults/</span>, Linux:{" "}
            <span className="mono">~/.local/share/io.github.mjoconr.rvaultwiki/vaults/</span>, Windows:{" "}
            <span className="mono">%APPDATA%\io.github.mjoconr.rvaultwiki\vaults\</span>) or choose{" "}
            <strong>Open Existing Vault…</strong>, then unlock it with the master password above.
          </li>
          <li>
            If the vault is synced: choose <strong>Connect to Existing Vault</strong> and scan or paste a setup code from
            another device that has the vault, or choose <strong>Add a synced vault by typing the details…</strong> and
            enter the sync server address above, the sync token from whoever runs the server, the Vault ID above, and the
            master password.
          </li>
          <li>
            There is <strong>no password reset</strong>. Without the master password nobody — including the author — can
            open this vault.
          </li>
        </ol>
        <h2>Notes</h2>
        <div className="write-lines">
          <span />
          <span />
        </div>
      </article>
    </div>,
    document.body,
  );
}
