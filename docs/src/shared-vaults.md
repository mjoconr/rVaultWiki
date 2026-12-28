# Shared vaults and mounted shared vaults

A **shared vault** is a normal encrypted vault that more than one person, or an agent, can open. It is synced through your rVaultSync server, and each member gets their own member token.

## Owner and members

The person who creates the shared vault is its **owner**. People or agents who join with a member invite are **members**. Members can read and edit the vault, but cannot save backups or export from it.

## Creating member invites

1. Open the vault you want to share and make sure it is synced (**Settings → Sync**).
2. In **Settings → Sync**, under **Shared vault members**, type a label (for example "Agent A") and press **Create Member Invite**.
3. Send the invite (it starts with `rvault-join:v1:`), the sync server address and the vault's master password to the member over a private channel. The invite works once and expires at the time shown.

Unused invites are listed under **Unused invites**, and joined members under **Members**. **Revoke** cancels an unused invite or removes a member. When a member is revoked, or the owner wipes the shared vault on the server, that member's device deletes its local copy of the shared vault the next time it checks in.

Revoking a member stops that member's sync token. It does not change the vault's master password or data key, so treat revocation as removing access through the server, and change any secrets the member could read if that matters.

## Joining a shared vault

On the lock screen choose **Join a shared vault with an invite…**, then enter the server URL, the invite code and the shared vault's master password. An agent joins from the command line with [`rvaultwiki-cli join`](cli.md#join).

## Mounted shared vaults

Switching vaults to read a shared outline is inconvenient. Instead, **mount** the shared vault inside your primary vault:

1. Unlock your primary vault and open **Settings → Shared Mounts**.
2. Under **Mount a Shared Vault**, choose **Existing Local File** (a `.vault` file on this computer) or **Sync Invite Code**.
3. Enter a **link prefix**, for example `Ops`. This is the name used in cross-vault links. A display name is optional.
4. Enter the shared vault's password and press **Mount Shared Vault**.

What you get:

- Unlocking your primary vault opens its mounted vaults automatically, including on your other devices once the mount has synced.
- The sidebar shows a **Shared · …** section for each mount, listing its outline pages and normal pages, with a **+ Outline** button.
- Shared pages and outlines open in ordinary tabs, marked with a **Shared · …** badge. There is no vault switching.
- Each mount shows **● Synced** or **● Local**, the number of outlines and pages, and how many sealed secrets are waiting.
- **Unmount** removes the mount from your primary vault. It does not delete the shared vault.

Mounted shared vaults are managed from your primary personal vault. The shared vault keeps its own key and sync stream, so members of the shared vault never get access to your primary vault.

## One-way cross-vault links

From a page in your primary vault, write `[[Prefix:Title]]`, for example `[[Ops:Release Plan]]`. Clicking it opens that outline or page from the mounted vault in a new tab. The `[[` autocomplete in primary pages suggests mounted outlines and pages as `Prefix:Title`.

The links are **one-way**: pages inside a mounted shared vault only link to, and only suggest, items in that same shared vault. They never reveal titles from your primary vault.
