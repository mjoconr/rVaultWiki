# Unlocking, locking and the Emergency Sheet

To make a vault, see [Create a new vault](create-vault.md).

## Unlock

1. Pick the vault on the lock screen.
2. Type the master password and press **Unlock**.

![The lock screen with the master password box](images/add-device-5-iphone.png)

If you turned on quick unlock, you can use Touch ID, Face ID, Apple Watch, the device passcode or an app PIN instead.

## Lock

Press the **🔒** lock button in the toolbar. The vault also locks on a new day, or after an idle timeout if you set one.

## The Emergency Sheet

1. Open **⚙ → Backup & Import**.
2. Press **🖨 Print Emergency Sheet**.
3. Write the master password on it by hand and keep it somewhere safe.

> **There is no password recovery.**

<details>
<summary>More detail</summary>

The Emergency Sheet holds everything needed to recover a vault on another computer **except** the master password.

The master password unlocks the vault's data key. It is never sent anywhere, including to a sync server.

The vault unlocks once per app launch and locks on a new local calendar day. You can choose an idle timeout (1–240 minutes) instead. Showing, copying or editing a secret asks again for Touch ID, Face ID, the app PIN or the master password. Locking wipes decrypted data and keys from memory.

Changing the master password turns quick unlock and the app PIN off for that vault; set them up again afterwards.

rVaultWiki remembers the vault you opened last and selects it on the lock screen.

</details>
