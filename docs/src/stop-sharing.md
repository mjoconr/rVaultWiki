# Stop sharing / remove a member

At the end the person can no longer sync the shared vault.

1. Open the shared vault itself, press **⚙**, and open **Sync**.
2. Under **Members**, press **Revoke** next to the person.

![Shared vault members with Revoke marked next to Alex](images/stop-sharing-1-mac.png)

To cancel an invite nobody has used yet, press **Revoke** under **Unused invites**.

## Done

The person is shown as **Revoked**.

![Alex shown as Revoked under Members](images/stop-sharing-done-mac.png)

## If it goes wrong

- **The person still sees the vault.** Their copy is deleted the next time their app reaches the server.
- **They knew secrets in the vault.** Change those secrets.

<details>
<summary>More detail</summary>

Revoking stops the member's sync token. A confirmed member's copy of the vault is deleted from their device when their app or the CLI next reaches the server, including copies used by agents. Your own copy, as owner, is kept.

Revoking does not change the vault's master password or encryption key. Someone who kept an earlier copy could still read that copy.

</details>
