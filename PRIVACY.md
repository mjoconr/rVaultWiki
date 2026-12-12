# Privacy Policy

_Last updated: 2026-12-13_

rVaultWiki is a **local-first** personal wiki. All of your pages, attachments
and secrets are stored in encrypted vault files on your own device.

## What rVaultWiki does not do

rVaultWiki does **not** collect, transmit, sell or share any personal data, usage
analytics, crash reports or telemetry. There are no accounts, no advertising and
no third-party trackers.

## Permissions and device features

rVaultWiki asks for access to device features only when you use them, and only
for features that run on your device:

- **Face ID / Touch ID / device passcode.** Used only to unlock your vault, or
  to reveal or copy a secret, when you turn on quick unlock. Biometric data is
  handled by the operating system and never leaves your device; rVaultWiki never
  sees it.
- **Camera.** Used only while you scan a sync setup or invite QR code shown by
  your computer or sync server admin. Nothing is recorded or stored.
- **Files.** Files you choose to attach, and attachments you save, stay in your
  encrypted vault or wherever you choose to save them.

## Optional network connections

The only network connections rVaultWiki makes are started or configured by you:

- **Self-hosted sync.** Only if you configure your own rVaultSync server, encrypted
  ciphertext and minimal sync metadata (record IDs, timestamps and sizes) are
  sent to *your own* server. Your master password and decryption keys never
  leave your device. A pairing QR code, setup code or invite code contains the
  sync server URL, vault ID, vault name and sync token, never your master
  password. The operator of that server is responsible for its own privacy
  practices.
- **External links.** If you tap a web link in a page, it opens in your browser,
  which is governed by its own privacy policy.
- **Desktop update checks.** Only on desktop, when the app checks for updates, it
  fetches `latest.json` (and, if you choose to install, the signed update) from
  GitHub Releases at `github.com/mjoconr/rVaultWiki`. GitHub may log standard
  request information under its own privacy policy. The iPhone and iPad app does
  not check for updates; updates come through the App Store.

## Your data

Because everything is stored locally (and on a server you control, if you enable
sync), you are in control of your data: back it up, move it or delete it by
managing your vault files.

## Contact

Questions or concerns: <https://github.com/mjoconr/rVaultWiki/issues>
