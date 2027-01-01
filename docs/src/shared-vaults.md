# Shared vaults and mounted shared vaults

A **shared vault** is a vault that more than one person, or an agent, can open.

- [Share a vault with someone](share-vault.md)
- [Stop sharing / remove a member](stop-sharing.md)

<details>
<summary>More detail</summary>

A **shared vault** is a normal encrypted vault that more than one person, or an agent, can open. It is synced through your [rVaultSync](https://github.com/mjoconr/rVaultSync) server, and each member gets their own member token.

Create a separate vault for what you want to share, for example "Team Wiki", and keep your personal notes in your **primary vault**. You can then [mount](#mounted-shared-vaults) the shared vault inside your primary vault, so both are available in tabs at the same time. Members of the shared vault never get access to your primary vault.

| You want to… | Do this |
|---|---|
| Share a vault you own with a person or an agent | [Create and connect the vault](#creating-a-shared-vault), then [create a member invite](#creating-member-invites) |
| Open a vault someone shared with you | [Join from the lock screen](#joining-a-shared-vault) |
| Use your own shared vault beside your personal notes | [Mount it in Settings → Shared Mounts](#mounted-shared-vaults) |
| Let an AI agent work on a shared to-do outline | Read [sharing a to-do outline with an agent](agent-workflow.md) |
| Stop someone's access | [Revoke the member](#revoking-access) |

## Roles and permissions

The person who creates the shared vault is its **owner**. People or agents who join with a member invite are **members**. Members can read and edit the vault, but cannot save backups or export from it. There is no read-only member role.

| Action | Owner | Member |
|---|---|---|
| Read and edit pages and [outline pages](outlines.md) | Yes | Yes |
| Sync with the server | Yes | Yes |
| Invite and revoke members | Yes | No |
| Save backups or export from the vault in the app | Yes | No |
| Prune outline history | Yes | No |
| Set up or publish the [sealed secret drop-box](sealed-secrets.md) key | Yes | No |
| Mount other shared vaults inside this vault | Yes | No |

Everyone who joins uses the same master password for the shared vault. The invite itself does not contain that password or the vault's encryption key.

## Creating a shared vault

Shared vaults need a self-hosted **[rVaultSync](https://github.com/mjoconr/rVaultSync)** server that every member can reach. Install it yourself or ask your server administrator; see the [rVaultSync manual](https://mjoconr.github.io/rVaultSync/). Use an HTTPS address such as `https://sync.example.com`. Plain HTTP is accepted only for localhost, local network and Tailscale addresses.

1. On the lock screen press **＋ New Vault** and [create a vault](create-vault.md) named, for example, "Team Wiki". Choose a master password different from your primary vault's password. If a vault is already open, choose **＋ New Vault…** from the vault switcher instead.
2. Connect the new vault to your sync server in **Settings → Sync**, using one of these methods:
   - **Server invite code.** Ask the server administrator for an `rvault-invite:v1:` code (`rvault-sync-server invite create --app rVaultWiki`). Paste it under **Use an Invite Code** and type the vault's master password, as described in [invite codes](sync.md#invite-codes).
   - **Server URL and token.** Copy the **Vault ID (needed to add this vault on another device)** shown under **Server settings**. On the server, create an owner token for that vault:

     ~~~bash
     sudo -u rvault-sync rvault-sync-server token create <vault-id> --app rVaultWiki --label "Laptop"
     ~~~

     Enter the **Sync server address** and **Sync token** and press **Save Sync Settings**. The server shows the token only once.
3. Press **Sync Now** to upload the encrypted vault. Check that the sync finished before inviting anyone.
4. Add the pages or outline pages you want to share.
5. Optionally, [mount](#mounted-shared-vaults) this vault in your primary vault so you can use it without switching vaults.

The whole vault is shared: members can read every page, attachment, outline item and its history, and the vault's normal secrets. If you later want other people to see only part of an existing vault, copy that part into a new vault instead of inviting them to the original one.

## Two kinds of invite codes

| Code | Created by | Used for |
|---|---|---|
| `rvault-join:v1:` | The vault owner, in **Settings → Sync → Shared vault members** | Adding a person or agent as a member. It works once and expires. The member also needs the server address. |
| `rvault-invite:v1:` | The sync server administrator | Connecting a vault to the server, or mounting a vault from the server in **Settings → Shared Mounts**. It contains the server address, vault ID and a sync token. |

Administrator codes are owner tokens by default. Use **Create Member Invite** to invite other people or agents. Neither kind contains the master password, but both are credentials: send them only over a private channel.

## Creating member invites

1. Open the shared vault itself (for example "Team Wiki") with the vault switcher, and make sure it is synced (**Settings → Sync**). Members are managed by opening the shared vault directly, not from your primary vault's mount.
2. In **Settings → Sync**, under **Shared vault members**, type a label (for example "Alex" or "Agent A").
3. Press **Create Member Invite**.
4. Press **Copy** to copy the invite (it starts with `rvault-join:v1:`), then **Done**. Copy it before closing: the app does not show the code again in its lists.
5. Send the invite, the sync server address and the vault's master password to the member over a private channel. Preferably send the password separately from the invite.

The invite works once and expires at the time shown, by default after 7 days. Create a separate invite for each person, device or agent, so you can revoke each one individually.

Unused invites are listed under **Unused invites**, and joined members under **Members**. **Revoke** cancels an unused invite or removes a member.

If **Shared vault members** is not shown, the vault may not have sync set up, you may be a member rather than the owner, or the server may not support shared vaults. An owner token is required: static server tokens set through environment variables can sync but cannot manage members.

## Joining a shared vault

1. Lock any open vault with the **Lock** button in the toolbar, or start from the lock screen.
2. On the lock screen choose **Join a shared vault with an invite…**.
3. In **Join a Shared Vault**, enter:
   - **Sync server URL**, for example `https://sync.example.com`;
   - **Shared-vault invite**, the code starting with `rvault-join:v1:`;
   - **Master password of the shared vault**;
   - optionally, **Name on this device** (the default is "Shared Vault").
4. Press **Join Vault**.

The app downloads the vault and opens it. It keeps the vault in the app's private storage, and it appears in your vault list. Later, select it on the lock screen and unlock it with the shared vault's master password. To move between this vault and your others, use the vault switcher; switching locks the current vault and asks you to unlock the other one.

An agent joins from the command line with [`rvaultwiki-cli join`](cli.md#join).

Check the details before pressing **Join Vault**, especially the password. The invite is redeemed before the vault is downloaded, so if the download fails, ask the owner for a new invite. The app also asks for a new invite if the old one expired, was already used or was revoked. If it says there were too many attempts, wait a little and try again.

## Mounted shared vaults

Switching vaults to read a shared outline is inconvenient. Instead, **mount** the shared vault inside your primary vault:

1. Unlock your primary vault and open **Settings → Shared Mounts**.
2. Under **Mount a Shared Vault**, choose one source:
   - **Existing Local File**: press **Browse…** and choose the shared vault's `.vault` file, or type its path. The desktop app stores vaults in the folders listed under [where your vaults live](install.md#where-your-vaults-live). If the file is somewhere else and is not yet in your vault list, add it first with **Open Existing Vault…**.
   - **Sync Invite Code**: paste either an admin `rvault-invite:v1:` code or a member `rvault-join:v1:` invite. When you paste a `rvault-join:v1:` member invite, a **Sync server URL** field appears so the app can redeem the invite and mount the vault directly inside your primary vault.
3. Optionally enter a **Display name (optional)**, for example "Team Wiki". If you leave it empty, the vault's own name is used.
4. Enter a **link prefix**, for example `Team`. This is the name used in cross-vault links. Each mount needs a different prefix (upper and lower case count as the same), and a prefix cannot contain `:`, `[` or `]`.
5. Enter the **Shared vault password** and press **Mount Shared Vault**.

Connect the shared vault to your sync server **before** you mount a local file. Mounting copies the file into the app's private mount folder, together with its current sync settings. The mounted copy and the original file then exchange changes only through the sync server. If you mount a local-only vault, changes made in the mounted copy stay in that copy.

What you get:

- Unlocking your primary vault opens its mounted vaults automatically, and mounts added, updated, or unmounted on another device appear, refresh, or close as soon as your primary vault syncs (via live push or manual/background sync) — no lock and unlock needed. Locking the primary vault closes them too.
- The sidebar shows a **Shared · …** section for each mount, listing its outline pages and normal pages, with **+ Outline** and **+ Page** buttons. If you are viewing backlinks, switch the sidebar back to **Pages**.
- Shared pages open in ordinary tabs, marked with a **Shared · …** badge. Shared outlines open from the sidebar, one outline at a time. There is no vault switching. If a page is already open, the app selects its existing tab.
- Each mount in **Settings → Shared Mounts** shows **● Synced**, **● Local**, or **⚠ Sync error** (with the error message and a **Sync** button to retry), the number of outlines and pages, and how many sealed secrets are waiting. If a mount cannot be opened, its card shows **⚠ Error** and the reason; your primary vault and other mounts still open.
- **Unmount** removes the mount from your primary vault. It does not delete the shared vault, and it does not revoke anyone's access.

Mounted shared vaults are managed from your primary personal vault. The shared vault keeps its own key and sync stream, so members of the shared vault never get access to your primary vault. A primary vault needs sync of its own only if you want its mounts to appear on your other devices automatically. A local-only mount is available only on the device where you mounted it.

Both directly opened vaults and mounted shared vaults sync automatically a few seconds after each local change (including outline edits, page edits, and publishing a drop-box public key), on manual **Sync**, periodically, and when the app returns to the foreground. While your primary vault is unlocked, mounted vaults also listen to the sync server for live updates from other devices.

## One-way cross-vault links

From a page in your primary vault, write `[[Prefix:Title]]`, for example `[[Team:Team Todo]]`. Clicking it opens that outline or page from the mounted vault in a new tab, and your primary page stays open in its own tab. The `[[` autocomplete in primary pages suggests mounted outlines and pages as `Prefix:Title`.

Example content for a primary page:

~~~markdown
# Weekly notes

- Today's tasks are in [[Team:Team Todo]].
- See also [[Team:Meeting Notes]].
~~~

- Use the mount's **link prefix**, not necessarily its display name. The prefix and title are not case-sensitive.
- The target can be an outline page or a normal Markdown page. If an outline and a page have the same title, the outline opens.
- In the editor, **Cmd/Ctrl-click** follows a link.
- Clicking a link to a title that does not exist yet creates a new page with that title in the mounted vault, as ordinary wiki links do.
- If you unmount the vault, the link remains in your page but can no longer open that shared item through the mount.

The links are **one-way**: pages inside a mounted shared vault only link to, and only suggest, items in that same shared vault. They never reveal titles from your primary vault. Inside a shared vault, write `[[Meeting Notes]]` without the prefix.

This only affects links. Anything you copy or type into a shared page yourself is visible to the shared vault's members.

## Revoking access

To remove a member:

1. Open the shared vault directly and go to **Settings → Sync → Shared vault members**.
2. Under **Members**, press **Revoke** next to that member. For an invite that has not been used, press **Revoke** under **Unused invites**.

The revoked member's sync token stops working immediately. Other members and the owner keep syncing.

The server administrator can also wipe the whole shared vault from the server with `rvault-sync-server vault wipe <vault-id>`, which deletes the server's copy and revokes every token and unused invite. Wiping is not the same as unmounting, turning off sync, or deleting your own local copy.

The app checks an open vault's access when you unlock it, when the server sends a live notification, and every 5 minutes. What happens to the local copy:

| This device's role | Local copy |
|---|---|
| **Member** (opened directly, mounted in a primary vault, or synced with the CLI) | Deleted when the app or CLI learns that the member was revoked or the vault was wiped. For directly opened vaults, Quick Unlock data is cleared; for mounted vaults, the mount entry is also removed from the primary vault and its tabs close. |
| **Owner** | Kept, both when a member is revoked and when the shared vault is wiped from the server. The owner can still open it with the master password and decide what to do with it. |
| **Unknown** | Kept. The app does not delete a vault unless it has confirmed that this device holds it as a member. Older vaults learn their role from the server on a successful check-in while access is still active. |

Only an explicit revocation or wipe signal deletes a member copy. Being offline, a timeout, or an ordinary authentication or server error does not delete it. A revoked member who is offline can keep using the local copy until the app next reaches the server.

Mounted vaults and CLI copies follow the same rules as directly opened vaults: a confirmed member copy is deleted when the server reports `token_revoked` or `vault_wiped`, while an owner copy or a copy whose role is unknown is kept (sync stops and the error is shown).

Revoking a member stops that member's sync token. It does not change the vault's master password or data key, so treat revocation as removing access through the server, and change any secrets the member could read if that matters. A revoked member who kept an earlier copy could still read that copy.

</details>
