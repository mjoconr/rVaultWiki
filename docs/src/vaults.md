# Vaults: creating, unlocking and the Emergency Sheet

A **vault** is one encrypted wiki, stored as a single `.vault` file. You can have several, for example Personal and Work, and each has its own master password.

## Creating a vault

1. On the lock screen press **＋ New Vault**.
2. Give the vault a name, for example "Work Wiki".
3. Choose a master password of at least 8 characters and type it again. A phrase you will remember works well, for example several random words.
4. Press **Create Vault**.

You can also create a vault by importing a VoodooPad 5 document with **Import a .vpdoc document…** on the lock screen (desktop).

## Unlocking

Type the master password and press **Enter** or the unlock button. If you turned on **Quick Unlock** for this vault on this device, you can unlock with Touch ID, a nearby Apple Watch, Face ID, the device passcode or an app PIN instead.

rVaultWiki remembers the vault you opened last and selects it on the lock screen.

## The master password

The master password unlocks the vault's data key. It is never sent anywhere, including to a sync server.

> **There is no password recovery.** If you forget the master password, the vault cannot be opened by anyone.

## The Emergency Sheet

The Emergency Sheet is a printable page that holds everything needed to recover a vault on another computer **except** the master password, which you write on it by hand. Print it from **Settings → Backup & Import → 🖨 Print Emergency Sheet**, fill in the password, and keep it somewhere safe, separate from the computer.

## Locking

The vault unlocks once per app launch and locks on a new local calendar day. You can choose an idle timeout (1–240 minutes) instead. Showing, copying or editing a secret asks again for Touch ID, Face ID, the app PIN or the master password. Locking wipes decrypted data and keys from memory.

Changing the master password turns Quick Unlock and the app PIN off for that vault; set them up again afterwards.
