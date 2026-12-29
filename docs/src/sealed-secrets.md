# The write-only sealed secret drop-box

When an agent creates a new account or machine, it generates a password. The **sealed secret drop-box** lets the agent attach that password to an outline item so you can copy it later, without the agent (or anyone else who can open the shared vault) being able to read it back.

It works like a drop box with a slot: agents encrypt to your **public key**, and only your **private key** can open what they deposit.

## Setting up your keypair

1. Unlock your primary vault and open **Settings → Shared Mounts**.
2. Under **Sealed Secret Drop-Box Keypair**, choose a passphrase to protect your sealed-secret private key and press **Initialize Sealed Secret Keypair**.
3. The private key is stored, wrapped with that passphrase, inside your primary vault, so it syncs encrypted to your other devices. Agents never receive it.
4. On each mounted vault card, press **Publish drop-box public key** so agents in that shared vault can encrypt to it. The card then shows **✓ Drop-box key published**.

The owner can also create the keypair with [`rvaultwiki-cli secret init-key`](cli.md#secret-init-key).

## Pinning the fingerprint on agents

**Settings → Shared Mounts** shows **Key fingerprint (pin this on agents):** followed by a 64-character `key_id` and a **Copy** button. Give this fingerprint to each agent through a trusted channel, and have the agent pass it as `--pin-key-id` or set `RVAULTWIKI_PIN_KEY_ID`.

Every deposit must include the pinned fingerprint. If the public key published in the shared vault does not match it, the deposit is refused. This stops someone who can write to the shared vault from swapping in their own public key.

## How agents deposit secrets

See [the example agent workflow](agent-workflow.md#4-hand-over-a-new-password-if-needed) for a deposit within a complete agent session.

Agents deposit with [`secret drop`](cli.md#secret-drop), or attach a secret while adding or editing an item with `--attach-secret`. The secret value is read from standard input only, never from a command-line argument. The deposit is saved together with the item and a timeline entry.

## Collecting deposited secrets

- Open the outline and press **🔒 Secrets**. The button shows how many secrets are waiting. The panel lists **Pending Sealed Secrets**, or **Node Sealed Secrets** when opened for one item.
- The timeline entry for a deposit has an **Open Secret** button.
- Press **Show** to reveal the value, username, URL and notes, or **Copy** to copy it. The first time, you are asked to **Unlock sealed secret key** with your sealed key passphrase. A copied secret is cleared from the clipboard after 30 seconds, and when the vault locks.

## Moving a secret to your primary vault

1. Press **Move to Primary**.
2. Enter the **Target page in primary vault** (the default is "Collected secrets").
3. Press **Confirm Move**.

The secret is saved as a normal secret on that page in your primary vault, and removed from the drop-box.

Deposited secrets are kept until you move or delete them. There are no reminders.
