# Building rVaultWiki for iPhone (iOS)

The iPhone app is built on a **Mac with Xcode**; the iOS build can't be produced on
Linux or Windows.

The Rust side is ready for iOS: the app library builds as `staticlib`/`cdylib`/`rlib`,
`run()` is marked `#[cfg_attr(mobile, tauri::mobile_entry_point)]`, desktop-only crates
(`tauri-plugin-updater`, `tauri-plugin-process`, `keyring`, the macOS menu and
LocalAuthentication code) are excluded from iOS builds, and `tauri-plugin-biometric`
(Face ID / passcode) and `tauri-plugin-barcode-scanner` (QR pairing) are mobile-only.

## 1. Prerequisites (once per Mac)

```bash
sudo xcode-select -s /Applications/Xcode.app/Contents/Developer
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
node --version          # 20+
```

## 2. Generate the Xcode project

```bash
cd apps/rvaultwiki-app
npm ci
npm run tauri ios init   # creates src-tauri/gen/apple (git-ignored)
```

`src-tauri/tauri.conf.json` already sets `bundle.iOS.developmentTeam` and
`minimumSystemVersion` (15.0). The bundle identifier is `io.github.mjoconr.rvaultwiki`.

`src-tauri/Info.ios.plist` holds the two privacy strings iOS requires
(`NSFaceIDUsageDescription`, `NSCameraUsageDescription`); the Tauri CLI merges it into
the generated `Info.plist`. If a Face ID or camera prompt fails, check the keys made it
into `src-tauri/gen/apple/<app>_iOS/Info.plist`.

## 3. Run on a connected iPhone

```bash
npm run tauri ios dev -- --host      # iPhone on USB, unlocked, "Trust this computer"
npm run tauri ios build              # signed build / archive under src-tauri/gen/apple/build/
```

First run: on the iPhone, *Settings → General → VPN & Device Management* → trust the
developer certificate.

## 4. Pair the iPhone with your vault (QR)

1. Desktop (vault unlocked, sync server + token saved): **⚙ Settings → Sync →
   📱 Pair iPhone (QR Code)**.
2. iPhone lock screen: **Connect to Existing Vault (QR / Setup Code) → 📷 Scan Setup QR**.
3. Type the master password once → **Connect & Unlock**.

The code holds only the sync server address, vault ID/name and sync token — never the
master password. **Copy Setup Code** / paste is the fallback (and the way to test in the
Simulator, which has no camera).

## 5. Face ID & PIN

After unlocking with the master password, tick *Unlock with Face ID / Passcode next time*
on the lock screen or use **⚙ Settings → Security → Face ID & PIN**. The vault key goes
into the iPhone Keychain as a this-device-only item (`WhenUnlockedThisDeviceOnly`, never
iCloud or backups) and is released only after Face ID or the passcode. An optional 4–12
digit app PIN can be set there too; five wrong PINs delete it.

## What differs on iPhone

| Feature | iPhone |
|---|---|
| Pages, links, secrets drawer, attachments, search, sync | Yes |
| QR / setup-code pairing, Add Synced Vault | Yes |
| Face ID / passcode unlock, app PIN | Yes |
| VoodooPad import, encrypted backup file | Desktop only (hidden on iPhone) |
| Auto-update | Desktop only — iPhone updates come through TestFlight / the App Store |
| Voice | Not in this version |
