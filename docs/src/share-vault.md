# Share a vault with someone

At the end the other person can open and edit the shared vault as a **member**.

Share a separate vault, not your personal one. The shared vault must be [syncing](turn-on-sync.md).

1. Lock the app, pick the vault to share, and unlock it.

![The lock screen with the vault picker set to Team Wiki, marked](images/share-vault-1-mac.png)

2. Press **⚙**, open **Sync**, and scroll to **Shared vault members**.
3. Type a label, such as the person's name, and press **Create Member Invite**.

![Shared vault members with the label box and Create Member Invite numbered](images/share-vault-2-mac.png)

4. Press **Copy** to copy the invite.

![The new member invite with the Copy button marked](images/share-vault-3-mac.png)

5. Send the invite, the sync server address and the shared vault's master password privately.

## The other person joins

On their lock screen they choose **Join a shared vault with an invite…**, fill in the details, and press **Join Vault**.

![The Join a Shared Vault form](images/share-vault-4-mac.png)

## Done

The person appears under **Members** in **Shared vault members**.

![Shared vault members listing Alex and Agent A under Members](images/stop-sharing-1-mac.png)

## If it goes wrong

- **Shared vault members is missing.** The vault isn't syncing, or you are a member, not the owner.
- **The invite expired or was used.** Create a new invite.

<details>
<summary>More detail</summary>

Members can read and edit the vault, but cannot save backups or export from it. Everyone who joins uses the same master password for the shared vault. The invite starts with `rvault-join:v1:`, works once, and expires, by default after 7 days. Make one invite per person or agent.

To see a shared vault beside your own notes, [mount it](shared-vaults.md#mounted-shared-vaults) in your primary vault.

</details>
