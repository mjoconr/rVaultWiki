# Syncing between devices

Sync is optional. Start with these:

- [Turn on sync (optional)](turn-on-sync.md)
- [Add this vault to another device](add-device.md)

Server setup is in the [rVaultSync manual](https://mjoconr.github.io/rVaultSync/).

<details>
<summary>More detail</summary>

rVaultWiki can sync vaults through **[rVaultSync](https://github.com/mjoconr/rVaultSync)** (`rvault-sync-server`), a small self-hosted, zero-knowledge sync server. It only ever stores encrypted records, record IDs and timestamps. Sync is optional; without it, each vault stays on one device.

Installing the server, HTTPS setup, per-vault tokens and admin tools are described in the [rVaultSync manual](https://mjoconr.github.io/rVaultSync/).

## Connecting computers

1. On the first computer, open **Settings → Sync**, enter the server URL (for example `https://sync.example.com`) and token, then press **Sync Now**.
2. On the next computer, choose **Add a synced vault by typing the details…** on the lock screen and enter the URL, vault ID, token and master password.

## Invite codes

If the server admin gives you a code that starts with `rvault-invite:v1:`, unlock the vault you want to sync, open **Settings → Sync → Use an Invite Code**, paste it and type your master password. The invite never contains a password or key, but its token is a credential, so send it over a private channel.

To invite other people or agents to a synced vault, see [Shared vaults and mounted shared vaults](shared-vaults.md).

## Pairing an iPhone or iPad

1. On the computer, with the vault unlocked and sync set up: **Settings → Sync → Pair iPhone (QR Code)**.
2. On the phone's lock screen: **Connect to Existing Vault (QR / Setup Code) → Scan Setup QR**.
3. Type the master password once and press **Connect & Unlock**.

The QR code or setup code holds the sync server address, vault ID, vault name and sync token, never the master password.

## Live updates

With rVaultSync v0.2.0 or newer, the app keeps one event connection open while a synced vault is unlocked. The stream only carries sequence numbers, never data. When another device pushes a change, this one syncs in the background and the open page, sidebar and secrets refresh within a second or two. On older servers the normal sync every 2 minutes still runs.

## Conflicts

When two computers edit the same page, the newest edit wins and the other version is kept as `<Page Name> (Conflict YYYY-MM-DD HH:MM:SS)`. Nothing is silently lost. Outline pages handle conflicts differently: see [conflicts in outlines](outlines.md#conflicts).

</details>
