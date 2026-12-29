# Installing rVaultWiki and downloads

All desktop installers and command-line tools are attached to the
[**latest release**](https://github.com/mjoconr/rVaultWiki/releases/latest). In the file names below, `x.y.z` is the version number.

## Desktop apps

| System | Download |
|---|---|
| **macOS** (Apple Silicon, M1 and later) | `rVaultWiki_x.y.z_aarch64.dmg` |
| **macOS** (Intel) | `rVaultWiki_x.y.z_x64.dmg` |
| **Windows** 10/11 (x64) | `rVaultWiki_x.y.z_x64-setup.exe` (installer, recommended) or `rVaultWiki_x.y.z_x64_en-US.msi` |
| **Linux** (x86_64) | `rVaultWiki_x.y.z_amd64.AppImage` (any distribution), `rVaultWiki_x.y.z_amd64.deb` (Debian/Ubuntu) or `rVaultWiki-x.y.z-1.x86_64.rpm` |

The release notes include a **Downloads** table with direct links. The macOS installers are signed and notarized by Apple. The Windows installers are currently unsigned, so Windows SmartScreen may say "unknown publisher". Choose **More info → Run anyway**.

On Linux, make the AppImage executable first (`chmod +x rVaultWiki_*.AppImage`). The Linux tray icon needs an AppIndicator library, for example `libayatana-appindicator3-1`.

## iPhone and iPad

The iPhone and iPad app is not attached to the GitHub Releases page. Updates for it come through the App Store or TestFlight, not the desktop updater. See the [iOS build notes](https://github.com/mjoconr/rVaultWiki/blob/main/docs/IOS_BUILD.md) if you build it yourself. To bring your vault onto the phone, use [QR pairing](sync.md#pairing-an-iphone-or-ipad).

## Command-line tools

| Tool | What it does | Files |
|---|---|---|
| `rvaultwiki-import` | Imports VoodooPad 5 `.vpdoc` documents into an encrypted vault | `rvaultwiki-import-linux-x86_64`, `rvaultwiki-import-macos-aarch64`, `rvaultwiki-import-macos-x86_64`, `rvaultwiki-import-windows-x86_64.exe`, or the archives `rvaultwiki-tools-vx.y.z-<platform>.tar.gz` / `.zip` (with README and LICENSE) |
| `rvaultwiki-cli` | Headless CLI for outline pages and the sealed secret drop-box, for agents and scripts | `rvaultwiki-cli-linux-x86_64`, `rvaultwiki-cli-macos-aarch64`, `rvaultwiki-cli-macos-x86_64`, `rvaultwiki-cli-windows-x86_64.exe`, or the archives `rvaultwiki-tools-vx.y.z-<platform>.tar.gz` / `.zip` (with README and LICENSE). You can also [build it from source](developers.md#building-rvaultwiki-cli). |

For step-by-step instructions, see [Installing the CLI](cli-install.md).

## Checking downloads

`SHA256SUMS.txt` on the release lists SHA-256 checksums for all standalone command-line binaries (`rvaultwiki-import` and `rvaultwiki-cli`) and the `rvaultwiki-tools-*` archives. Download it into the same folder as the files and check them:

```bash
# Linux
sha256sum -c SHA256SUMS.txt --ignore-missing
# macOS
shasum -a 256 -c SHA256SUMS.txt --ignore-missing
```

```powershell
# Windows: compare with the line for your file in SHA256SUMS.txt
Get-FileHash .\rvaultwiki-import-windows-x86_64.exe -Algorithm SHA256
```

Desktop installers carry a separate `.sig` signature file. The app checks that signature itself before it installs an update.

## Automatic updates (desktop)

On desktop, rVaultWiki checks GitHub Releases shortly after it starts, and the lock screen offers a newer release before you unlock. When a newer version exists, a notice appears with **Update & Restart**. You can also use **Settings → About → Check for Updates** at any time. Updates are checked against the release signing key before they are installed. If you are offline, the check does nothing.

## Closing and quitting (desktop)

Closing the rVaultWiki window hides it; the app keeps running in the background, so auto-lock and background sync continue. On Windows and Linux it stays in the system tray: open it again from the tray icon. On macOS it stays in the Dock (no menu-bar icon): click the Dock icon. To quit fully, use **File → Exit** (Windows / Linux), **Quit rVaultWiki** or **Cmd+Q** (macOS), or **Quit rVaultWiki** in the tray icon's menu.

## Where your vaults live

Each vault is a single `.vault` file:

| System | Vault folder |
|---|---|
| macOS | `~/Library/Application Support/io.github.mjoconr.rvaultwiki/vaults/` |
| Windows | `%APPDATA%\io.github.mjoconr.rvaultwiki\vaults\` |
| Linux | `~/.local/share/io.github.mjoconr.rvaultwiki/vaults/` |

Back this folder up like any other important file. Copies are safe to store anywhere because they are encrypted.
