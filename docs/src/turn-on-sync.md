# Turn on sync (optional)

At the end your vault syncs with your sync server, so your other devices can use it too.

You need an **invite code** from your sync server admin. To set up a server, see the [rVaultSync manual](https://mjoconr.github.io/rVaultSync/).

1. Press the **⚙** button, then **Sync**.

![Settings and Sync open on the Sync tab, with the settings button shown zoomed](images/turn-on-sync-1-mac.png)

2. Paste the invite code into **Invite code**.
3. Type your **master password**.
4. Press **Connect & Sync**.

![The Use an Invite Code box, with the invite code, master password and Connect and Sync numbered](images/turn-on-sync-2-mac.png)

## Done

The Sync tab says **Syncing with https://sync.example.com**.

![The Sync tab showing the vault is syncing with sync.example.com](images/turn-on-sync-done-mac.png)

## If it goes wrong

- **The code is rejected.** Ask the admin for a new invite code.
- **Wrong password.** Use this vault's master password.
- **Can't reach the server.** Check the server address and your internet connection.

Next: [Add this vault to another device](add-device.md).

<details>
<summary>More detail</summary>

Everything is encrypted on your device before it is sent. The server only stores scrambled data. The invite code starts with `rvault-invite:v1:`. It never contains your password, but treat it as a credential and send it only over a private channel.

Instead of an invite code, you can enter the server address and a sync token under **Server settings**.

More about sync: [Syncing between devices](sync.md).

</details>
