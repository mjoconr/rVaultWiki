# rVaultWiki

An encrypted, syncing, VoodooPad-style personal wiki for **macOS and Linux**,
written in Rust (Tauri 2 + React). Page names turn into links automatically,
secrets such as API keys and passwords live in a separate encrypted drawer
instead of in page text, and an importer brings VoodooPad 5 `.vpdoc`
documents across without ever writing plaintext to disk.

MIT licensed · Copyright (c) 2026 Michael O'Connor

📖 **Manual and downloads:** <https://mjoconr.github.io/rVaultWiki/>

## Features

- **Wiki pages in Markdown.** You get a monospace editor with Edit, Split and View modes.
  Tables, fenced code and collapsible `<details>` blocks all render.
- **Automatic links.** Any page name or alias in the text becomes a link. Longest
  names match first, and matching respects word boundaries, so `Pop!_OS`,
  `CamelCase` and `ALLCAPS` names all work. Links are never added inside
  code, URLs or existing links. Write `[[New Page]]` to create a page when you
  click the link. Cmd/Ctrl-click follows a link in the editor.
- **Find and replace in the current view (Cmd+F on Mac, Ctrl+F elsewhere).** The top-bar search finds every page and outline by title or contents. The separate find row under the tabs searches only the current page or outline, highlights matches and can replace one or all of them.
- **Backlinks, full-text search and a quick switcher (Cmd/Ctrl+K).** Search
  never indexes secret values. Any secret still sitting in page text shows as `••••••`.
- **Tabs** are for wiki pages and are remembered per computer. Wiki tabs are
  stored in the encrypted vault and are not synced. Open outlines from the
  **Pages** list on the left; one outline opens at a time and is highlighted there.
  The button at the right end of the tab row switches between the wiki and the outline.
- **Secrets drawer.** Typed secrets (API key, token, password, private key,
  connection string, generic). The page keeps only a `[[secret:<id>|Label]]`
  reference. Each secret has **Show/Hide**, **Copy** (done in Rust, and the clipboard
  clears after 30 s and again on lock), **Edit** and **Delete**.
- **Secret detection.** Provider API keys (OpenAI, Anthropic, AWS, GitHub,
  Slack, Stripe), JWTs, Bearer tokens, PEM private keys, connection
  strings with passwords, and `password = …` style assignments are found.
  Placeholders such as `xxxx` and `<your-key>` are ignored. A banner reads
  *"Detected N secret(s) — Move to Secrets"*, and one click moves them out of the page.
- **Paste.** Pasting gives plain text by default. **Cmd/Ctrl+Shift+V** converts copied
  HTML to Markdown, including headings, lists, links, code and tables. Pasted images
  become encrypted attachments.
- **Insert Table** and **Insert Log / Text Dump**. The second inserts a collapsible
  `<details><summary>Log / Text Dump</summary>` code block.
- **Attachments.** Images show inline. Other files have Save As…. Every attachment is encrypted.
- **Zero-knowledge sync** through your own [rVaultSync](https://github.com/mjoconr/rVaultSync) server (`rvault-sync-server`). When two
  computers edit the same page, the newest edit wins and the other version is kept
  as `<Page Name> (Conflict YYYY-MM-DD HH:MM:SS)`. Nothing is silently lost.
- **Quick Unlock** keeps the vault key in the macOS Keychain or the Linux Secret Service, and only after you opt in.
  On a Mac it is released only after **Touch ID or a nearby Apple Watch** (Mac login password as the fallback);
  on iPhone only after **Face ID / the device passcode** (this-device-only Keychain item). An optional
  **4–12 digit app PIN** (Argon2id-wrapped key, wiped after 5 wrong tries) works on every platform with a
  credential store. Changing the master password turns both off.
- **iPhone app** (Tauri 2 iOS) with a phone layout and **QR pairing**: Settings → Sync → *Pair iPhone (QR Code)*
  on the computer, *Connect to Existing Vault → Scan Setup QR* on the iPhone. The code holds the sync server address,
  vault ID and sync token — never the master password. See [docs/IOS_BUILD.md](docs/IOS_BUILD.md).
- **Updates before login:** the desktop lock screen offers a newer signed release (*Update & Restart*).
- **Two-tier locking:** the vault unlocks once per app launch and locks on a new local calendar day
  (or after an idle timeout of 1–240 min, if you prefer; both with a backend backstop). Showing, copying
  or editing a secret asks for Face ID / Touch ID / the app PIN every time, or — on devices without
  those — the master password, which then lasts for a configurable window (30 min by default).
  Enforced in Rust, so the web view can't skip it.
  Other features: password change, encrypted backups and a signed auto-updater.
- **Keeps running when the window is closed:** on Windows, Linux and macOS, closing the window only hides it and
  rVaultWiki keeps running. On Windows and Linux it stays in the system tray: open it again from the tray icon
  (left-click, or **Show rVaultWiki** in its menu). On macOS it stays in the Dock (no menu-bar icon): click the Dock
  icon to open it again. Opening rVaultWiki again also brings back the running window. To quit fully, use
  **File → Exit** (Windows / Linux), **Quit rVaultWiki** / ⌘Q (macOS), or **Quit rVaultWiki** in the tray icon's
  menu. On Linux the tray icon needs `libayatana-appindicator3-1`.

## Repository layout

```
crates/rvaultwiki-core         vault, crypto, models, wiki links, search, secret detection, sync client
crates/rvaultwiki-import       VoodooPad 5 .vpdoc reader + RTF/RTFD → Markdown, CLI `rvaultwiki-import`
crates/rvaultwiki-cli          headless CLI for outlines, pages and the sealed secret drop-box
crates/rvaultwiki-mcp          OAuth-protected MCP server over Streamable HTTP
apps/rvaultwiki-app            Tauri 2 desktop + iPhone app (React + TypeScript UI)
```

## Security model

| Layer | Detail |
|---|---|
| Key derivation | Argon2id, 64 MiB, 3 passes, 1 lane, 128-bit random salt. Parameters read from a file are capped (≤ 1 GiB) |
| Data key | A random 256-bit key, wrapped with the password-derived key (XChaCha20-Poly1305) |
| Records | Each page, secret, attachment and metadata record is encrypted with XChaCha20-Poly1305. The AAD binds it to `vault_id` + `record_id`, so records can't be swapped between vaults or ids |
| Deletes | Authenticated tombstones (encrypted, bound the same way) |
| Memory | Keys and secret values are zeroized on lock and drop. Secret `Debug` output is redacted |
| Files | Vault files are created `0600`. Backups use SQLite `VACUUM INTO`, so they stay encrypted |
| Sync server | Sees only ciphertext, record ids and timestamps. Per-vault tokens are stored as SHA-256 hashes and compared in constant time. Tokens can be revoked or rotated live |
| UI | Secret values reach the web view only on **Show** or **Edit**. **Copy** never sends them there. Strict CSP. Rendered Markdown is sanitised (DOMPurify) and only `http(s)`/`mailto` links open externally |

There is **no password recovery**. Keep the master password somewhere safe.

## Building

Prerequisites: Rust ≥ 1.89, Node 22. On Linux, also the Tauri system packages
(`libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev libsoup-3.0-dev libssl-dev`).

```bash
# pure-Rust crates (default members)
cargo test
# everything, including the desktop app
(cd apps/rvaultwiki-app && npm install && npm run build)
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
# run the app in dev mode
cd apps/rvaultwiki-app && npm run tauri dev
# build installers
cd apps/rvaultwiki-app && npm run tauri build
```

## Importing from VoodooPad 5

The importer opens the `.vpdoc` package **read-only** and converts everything
in memory. Supported content:

- `storeinfo.plist`, `properties.plist` (the default page) and `tags.plist`.
- `pages/<0-f>/<uuid>.plist` metadata (name, aliases, categories, dates) with its data file.
- Rich text in all three forms VoodooPad uses: a flat serialized RTFD (`rtfd\0\0\0\0…`),
  a plain `{\rtf` file, and an `.rtfd` directory bundle. These are converted to Markdown
  by a pure-Rust RTF converter that handles bold, italic, headings, lists, links, tables
  and embedded images.
- Plain text and Markdown pages. PDF and other binary pages are kept as attachments.
- `com.fm.file-alias` pages, which become a note showing the original path.
  VoodooPad-encrypted pages become placeholders.

Possible secrets are **counted, not moved**. After importing, open those pages and
use *Move to Secrets*.

In the app: **Import VoodooPad (.vpdoc)** on the lock screen creates a new vault,
and **Settings → Backup & Import** imports into the open vault.

From the command line:

```bash
# counts only — no page names or content are printed
rvaultwiki-import --vpdoc ~/Documents/Notes.vpdoc --inspect

# create a new encrypted vault (prompts for the password twice, or uses the env var)
RVAULTWIKI_VAULT_PASSWORD='…' rvaultwiki-import --vpdoc ~/Documents/Notes.vpdoc \
    --vault Notes.vault --name "Notes"
```

To use a vault made with the CLI in the app, copy it into the app's vault folder:
`~/Library/Application Support/io.github.mjoconr.rvaultwiki/vaults/` on macOS, or
`~/.local/share/io.github.mjoconr.rvaultwiki/vaults/` on Linux.

> Note: the flat serialized RTFD layout is undocumented. The reader handles
> the known variants and falls back to finding the embedded `{\rtf` stream.
> `--inspect` reports how each page was read under *rich-text (RTFD) storage*.
> A non-zero `recovered` count means the fallback was used.

## Sync server

rVaultWiki syncs through **[rVaultSync](https://github.com/mjoconr/rVaultSync)**
(`rvault-sync-server`), the shared, app-agnostic zero-knowledge sync server used
by rContact, rVaultWiki and future apps. It is a small, self-contained binary
that keeps encrypted records in SQLite and only ever sees ciphertext, record ids
and timestamps. One instance can serve several apps (tag each vault with its
app in the admin TUI), or you can run a separate instance per domain.

Installation, systemd units, the Caddy HTTPS setup, per-vault tokens, the SSH
admin TUI and automatic updates are documented in the
[rVaultSync README](https://github.com/mjoconr/rVaultSync#readme). To issue a
token for a vault (vault id: app → Settings → Sync):

```bash
sudo -u rvault-sync rvault-sync-server token create <vault-id> --label Laptop
```

If you already run `rcontact-sync-server` (e.g. `sync.example.com`), rVaultSync
upgrades it in place with the same wire protocol and database, so existing
vaults keep working.

Connecting computers:

1. On the first computer, open **Settings → Sync**, enter the server URL and token, then press **Sync Now**.
2. On the next computer, choose **Add a synced vault by typing the details…** on the lock screen and enter the URL, vault ID, token and master password.

**One-step invite code.** If the server admin gives you a code that starts with
`rvault-invite:v1:` (made with `rvault-sync-server invite create --app rVaultWiki`),
unlock the vault you want to sync, open **Settings → Sync → Use an Invite Code**,
paste it and type your master password. The vault takes the invite's vault ID, stores the
server address and token, and uploads everything (still encrypted). The invite never
contains a password or key; its token is a credential, so send it over a private channel.
An invite made for another app (for example `--app rcontact`) is rejected. Touch ID / Face ID / PIN
shortcuts are turned off for that vault (the vault ID is part of the encryption) and can be set up
again under Security.

**Live updates.** With rVaultSync v0.2.0 or newer the app keeps one server-sent-events connection
(`GET /v1/vaults/{vault_id}/events`) open while a synced vault is unlocked. The stream only carries
sequence numbers, never data; when another device pushes, this one syncs in the background and the
open page, sidebar and secrets refresh within a second or two. It reconnects with backoff, stops when
the vault locks, and is silently skipped on older servers (the normal 2-minute sync still runs).

## Releases and auto-update signing key

Push a tag `vX.Y.Z` after bumping the version in `Cargo.toml`,
`apps/rvaultwiki-app/package.json` and `src-tauri/tauri.conf.json`.
`.github/workflows/release.yml` then builds installers for macOS (Apple Silicon and Intel),
Linux and Windows, the `rvaultwiki-import` CLI binaries, `SHA256SUMS.txt`, and the
updater's `latest.json`.

Signed updates need the `TAURI_SIGNING_PRIVATE_KEY` (and
`..._PASSWORD`) repository secrets. The matching public key goes in
`plugins.updater.pubkey` in `tauri.conf.json`. Without the secret, the release still
builds plain installers. macOS signing and notarization use the `APPLE_*`
secrets when they are present.

## Licence

MIT. See [LICENSE](LICENSE).
