# Installing the CLI

The command-line tool runs on Linux (x86_64), macOS (Apple Silicon and Intel) and Windows (x64). Download it from the [**latest release**](https://github.com/mjoconr/rVaultWiki/releases/latest). There is no command-line download for iPhone or iPad.

| Download | Contents |
|---|---|
| `rvaultwiki-cli-linux-x86_64`, `rvaultwiki-cli-macos-aarch64`, `rvaultwiki-cli-macos-x86_64`, `rvaultwiki-cli-windows-x86_64.exe` | The CLI only. Rename it to `rvaultwiki-cli` (or `rvaultwiki-cli.exe`) after checking it. |
| `rvaultwiki-tools-vx.y.z-<platform>.tar.gz` (`.zip` on Windows) | `rvaultwiki-cli`, `rvaultwiki-import` and `rvaultwiki-mcp`, already under their normal names, plus README and LICENSE. |
| `SHA256SUMS.txt` | SHA-256 checksums for all of the files above. Download it from the **same release**. |

Always verify the download **before** renaming or extracting it, because the checksum file uses the original file names. If the check fails, do not run the file; delete it and download it again.

## Linux

```bash
curl -fLO https://github.com/mjoconr/rVaultWiki/releases/latest/download/rvaultwiki-cli-linux-x86_64
curl -fLO https://github.com/mjoconr/rVaultWiki/releases/latest/download/SHA256SUMS.txt
grep ' rvaultwiki-cli-linux-x86_64$' SHA256SUMS.txt | sha256sum -c -
```

You should see `rvaultwiki-cli-linux-x86_64: OK`. Then install it for your user:

```bash
mkdir -p "$HOME/.local/bin"
install -m 755 rvaultwiki-cli-linux-x86_64 "$HOME/.local/bin/rvaultwiki-cli"
"$HOME/.local/bin/rvaultwiki-cli" --version
```

If your shell cannot find `rvaultwiki-cli`, add `$HOME/.local/bin` to your `PATH`:

```bash
export PATH="$HOME/.local/bin:$PATH"
```

## macOS

Use `rvaultwiki-cli-macos-aarch64` for Apple Silicon or `rvaultwiki-cli-macos-x86_64` for Intel. Run `uname -m` to check: `arm64` is Apple Silicon and `x86_64` is Intel.

```bash
curl -fLO https://github.com/mjoconr/rVaultWiki/releases/latest/download/rvaultwiki-cli-macos-aarch64
curl -fLO https://github.com/mjoconr/rVaultWiki/releases/latest/download/SHA256SUMS.txt
grep ' rvaultwiki-cli-macos-aarch64$' SHA256SUMS.txt | shasum -a 256 -c -
```

After the check prints `OK`:

```bash
mkdir -p "$HOME/.local/bin"
install -m 755 rvaultwiki-cli-macos-aarch64 "$HOME/.local/bin/rvaultwiki-cli"
"$HOME/.local/bin/rvaultwiki-cli" --version
```

## Windows

In PowerShell, in the folder where you downloaded the files:

```powershell
$base = "https://github.com/mjoconr/rVaultWiki/releases/latest/download"
$file = "rvaultwiki-cli-windows-x86_64.exe"
Invoke-WebRequest "$base/$file" -OutFile $file
Invoke-WebRequest "$base/SHA256SUMS.txt" -OutFile SHA256SUMS.txt

$line = Get-Content .\SHA256SUMS.txt | Where-Object { ($_ -split '\s+')[1] -eq $file }
$expected = ($line -split '\s+')[0]
$actual = (Get-FileHash ".\$file" -Algorithm SHA256).Hash
if ($expected -and ($expected -eq $actual)) { "Checksum OK" } else { throw "Checksum mismatch" }
```

If the checksum is OK, rename the file to `rvaultwiki-cli.exe` and put it in a folder on your `PATH`, or run it as `.
vaultwiki-cli.exe`.

## Using the tools archive

Download the archive instead if you also want `rvaultwiki-import`. Archive names include the version, so replace `v1.0.14` and the platform with the ones you need:

```bash
curl -fLO https://github.com/mjoconr/rVaultWiki/releases/download/v1.0.14/rvaultwiki-tools-v1.0.14-linux-x86_64.tar.gz
curl -fLO https://github.com/mjoconr/rVaultWiki/releases/download/v1.0.14/SHA256SUMS.txt
grep ' rvaultwiki-tools-v1.0.14-linux-x86_64.tar.gz$' SHA256SUMS.txt | sha256sum -c -
```

On macOS, use `shasum -a 256 -c -` instead. When the check passes:

```bash
tar -xzf rvaultwiki-tools-v1.0.14-linux-x86_64.tar.gz
mkdir -p "$HOME/.local/bin"
install -m 755 rvaultwiki-tools-v1.0.14-linux-x86_64/rvaultwiki-cli "$HOME/.local/bin/rvaultwiki-cli"
```

On Windows, download the `.zip` archive, check it as shown above (set `$file` to the archive name), and extract it.

To update the CLI, repeat these steps with a newer release. The CLI does not update itself. You can also [build it from source](developers.md#building-rvaultwiki-cli).

Next: [give an agent access to a shared vault](agent-workflow.md), or see the [CLI command reference](cli.md).
