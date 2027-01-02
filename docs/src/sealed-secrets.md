# Sealed secrets

Agents can leave you a password that only you can open.

1. Set up your drop-box key in **⚙ → Shared Mounts**, under **Sealed Secret Drop-Box Keypair**.

![Shared Mounts settings showing the sealed secret drop-box keypair](images/sealed-secrets-1-mac.png)

2. In the same section, under **Publish Drop-Box Key**, press **Publish key to…** for each shared vault you own. The button is disabled, with an explanation, until publishing is possible.
3. Give agents the key fingerprint shown there.
4. When a secret is waiting, press the **🔒** button on the outline.

![An outline with the lock button marked and the Pending Sealed Secrets panel open](images/sealed-secrets-2-mac.png)

5. Press **Show** or **Copy**, and enter your sealed key passphrase.

![A pending sealed secret with Show, Copy, Move to Primary and Delete](images/sealed-secrets-3-mac.png)

## Done

You can read the secret. Press **Move to Primary** to keep it in your own vault, or **Delete** to remove it.

![A pending sealed secret with its buttons](images/sealed-secrets-3-mac.png)

<details>
<summary>More detail</summary>

Agents encrypt a deposited secret to your public key. They cannot read it back. Your private key is stored passphrase-wrapped inside your primary vault, so it syncs encrypted to your other devices.

The timeline entry for a deposit has an **Open Secret** button. **Move to Primary** saves the secret as a normal secret on a page in your primary vault, and removes it from the drop-box. **Delete** asks you to confirm first.

Agents deposit with [`secret drop`](cli.md). See [the example agent workflow](agent-workflow.md).

</details>
