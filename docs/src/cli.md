# CLI and agent guide

`rvaultwiki-cli` is a headless command-line tool for encrypted outline pages and the sealed secret drop-box. It is meant for AI agents and scripts that run without a screen. It is included in the `rvaultwiki-tools-*` release archives and is also available as a standalone download; see [Installing rVaultWiki and downloads](install.md#command-line-tools). You can also [build it from source](developers.md#building-rvaultwiki-cli).

## Global options

| Option | Environment variable | Meaning |
|---|---|---|
| `--vault <VAULT>` | `RVAULTWIKI_VAULT` | Path to the local encrypted `.vault` file |
| `--key-file <KEY_FILE>` | `RVAULTWIKI_KEY_FILE` | Path to a 32-byte data key file (raw 32 bytes, 64-character hex, or base64). Keys are never passed as command-line values |
| `--json` | | Print structured JSON on stdout: `{"ok": ..., "data": ..., "warnings": [...], "error": ...}` |
| `-h`, `--help` | | Print help, including examples for each command |
| `-V`, `--version` | | Print the version |

Without `--key-file`, the CLI asks for the vault password when run in a terminal. In non-interactive mode (for example when an agent runs it), `--key-file` is required.

## Key files and locking

- `init --write-key-file <path>` (or `init` with `--key-file`) writes the vault's data key as hex with `0600` permissions on Unix. `join` writes the key to `--key-file` as well.
- A key file opens the vault without the master password, so protect it like the password: keep it readable only by the account that runs the agent, and never commit it.
- Every command takes an exclusive operating-system lock on `<vault>.lock` while it runs, so two CLI processes cannot write the same vault at the same time.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Success |
| `1` | Error (the message is printed to stderr, or in the JSON `error` field) |
| `2` | Optimistic concurrency conflict: the item changed since the `--expect-rev` you gave. With `--json`, `data` holds the current item and the saved conflict revision |

## Commands

### init

Create a new outline-enabled encrypted vault.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key init --name "Team Hub"
rvaultwiki-cli --vault team.vault init --name "Team Hub" --write-key-file team.key
```

With a key file, `init` sets a random vault password and stores the data key in the key file. Without one, in a terminal, it asks for a new vault password.

### join

Join a shared vault by redeeming a `rvault-join:v1:` member invite. Standard input must contain the invite on line 1 and the shared vault's master password on line 2. If `--key-file` is given, the data key is written there.

```bash
printf '%s\n%s\n' "$INVITE" "$PASS" | rvaultwiki-cli --vault team.vault --key-file team.key join --server https://sync.example.com --label "Agent A"
```

`--label` is an optional device or agent label recorded on the sync server.

### sync

Pull, merge and push encrypted records with the configured sync server.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key sync --json
```

Most commands only change the local vault. Run `sync` after making changes so other devices see them. `changes-since` pulls first (unless `--no-sync`), and `secret drop` syncs afterwards (unless `--no-sync`).

### list

List outline items, optionally filtered.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key list
rvaultwiki-cli --vault team.vault --key-file team.key list --outline node_abc --status open --json
```

Options: `--outline <OUTLINE>` (root outline ID), `--status <STATUS>` (`open`, `decided`, `done`, `blocked`, `info`), `--include-deleted`.

### read

Read an outline tree, or a subtree.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key read
rvaultwiki-cli --vault team.vault --key-file team.key read --node node_abc --depth 2 --json
```

Options: `--node <NODE>` (omit to read all outline pages), `--depth <DEPTH>` (`0` = root only). The output includes each item's `head_rev`, which you pass to `--expect-rev`.

### add

Add an item. Without `--parent`, a new outline page is created with `--text` as its title.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key add --text "Backup Policy" --status info
rvaultwiki-cli --vault team.vault --key-file team.key add --parent node_abc --text "Verify checksums weekly" --author "Agent A" --link "Runbook=https://example.com"
printf '%s\n' "$SECRET" | rvaultwiki-cli --vault team.vault --key-file team.key add --parent node_abc --text "Provisioned worker" --attach-secret --secret-label "SSH password" --pin-key-id <sha256-hex>
```

Options: `--text <TEXT>` (required), `--parent <PARENT>`, `--status <STATUS>` (default `open`), `--author <AUTHOR>` (default `Owner`), `--link <label=target>` (repeatable), `--before <ID>` or `--after <ID>` (place next to a sibling).

To attach a sealed secret in the same step: `--attach-secret` (reads the value from stdin), `--secret-label <LABEL>` (required with it), `--pin-key-id <HEX>` (or `RVAULTWIKI_PIN_KEY_ID`), `--secret-kind`, `--secret-username`, `--secret-url`, `--secret-notes`.

### edit

Replace an item's text. `--expect-rev` is required.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key edit node_123 --text "Verify checksums daily" --expect-rev rev_456 --author "Agent A"
printf '%s\n' "$SECRET" | rvaultwiki-cli --vault team.vault --key-file team.key edit node_123 --text "Rotated DB password" --expect-rev rev_456 --attach-secret --secret-label "DB root" --pin-key-id <sha256-hex>
```

`edit` accepts the same `--attach-secret` options as `add`.

### move

Move or reorder an item under a parent. `--expect-rev` is required.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key move node_123 --parent node_root --before node_456 --expect-rev rev_789
```

Options: `--parent <PARENT>` (required), `--before <ID>` or `--after <ID>`, `--author <AUTHOR>`.

### status

Change an item's status. `--expect-rev` is required.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key status node_123 done --expect-rev rev_456 --author "Agent A"
```

### changes-since

Show outline changes in time order since a timestamp and/or a local arrival cursor. This is how an agent finds out what changed since it last looked.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key changes-since --cursor 0 --json
rvaultwiki-cli --vault team.vault --key-file team.key changes-since --since 2026-12-29T00:00:00Z --no-sync
```

Options: `--since <SINCE>` (ISO-8601 timestamp or Unix milliseconds), `--cursor <CURSOR>` (the cursor returned by the previous call), `--no-sync`. The result includes the new `cursor`; save it and pass it next time.

### timeline

Load outline revision history, newest first.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key timeline --limit 20
rvaultwiki-cli --vault team.vault --key-file team.key timeline --node node_123 --conflicts-only --json
```

Options: `--node <NODE>`, `--outline <OUTLINE>`, `--author <AUTHOR>` (case-insensitive), `--since <SINCE>`, `--conflicts-only`, `--limit <LIMIT>`, `--offset <OFFSET>`.

### prune

Prune old outline revisions. Owner-only, and a dry run unless `--apply` is given.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key prune --before 2026-06-01T00:00:00Z
rvaultwiki-cli --vault team.vault --key-file team.key prune --keep-per-node 10 --apply
```

Give `--before <TIME>` and/or `--keep-per-node <N>`. Unsynced revisions, unresolved conflicts and each item's current revision are never pruned.

### delete and restore

Soft-delete an item, or restore a soft-deleted one.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key delete node_123 --author "Agent A"
rvaultwiki-cli --vault team.vault --key-file team.key restore node_123 --author "Owner"
```

### archive

Turn an outline branch into a normal Markdown page and soft-delete the branch.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key archive node_123 --page-name "Q4 Release Archive"
```

Without `--page-name`, the page is named `Archive - <item text>`. If the branch still has uncollected sealed secrets, a warning is returned.

### secret init-key

Owner helper: generate the X25519 drop-box keypair, save the passphrase-wrapped private key (`0600`) and publish the public key to the vault. The passphrase is read from stdin, or prompted in a terminal. It refuses to overwrite an existing private key file, and the private key file must be kept outside the shared vault.

```bash
printf '%s\n' "$PASSPHRASE" | rvaultwiki-cli --vault team.vault --key-file team.key secret init-key --out-private-key owner-sealed.key
```

The output includes the `key_id` fingerprint to pin on agents. In normal use the owner sets up the keypair in the app instead; see [the sealed secret drop-box](sealed-secrets.md).

### secret drop

Deposit a write-only sealed secret on an outline item. The value is read from stdin only.

```bash
printf '%s\n' "$SECRET" | rvaultwiki-cli --vault team.vault --key-file team.key secret drop --node node_123 --label "VM root" --pin-key-id <sha256-hex> --author "Agent A"
printf '%s\n' "$TOKEN" | RVAULTWIKI_PIN_KEY_ID=<sha256-hex> rvaultwiki-cli --vault team.vault --key-file team.key secret drop --node node_123 --label "API token" --kind api-key --no-sync
```

Options: `--node <NODE>` and `--label <LABEL>` (required), `--pin-key-id <HEX>` (required, or `RVAULTWIKI_PIN_KEY_ID`), `--kind` (`password`, `api-key`, `token`, `private-key`, `connection-string`, `generic`; default `password`), `--username`, `--url`, `--notes`, `--author` (default `Owner`), `--no-sync`.

### secret list

List non-secret metadata for deposited sealed secrets. It never unseals anything.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key secret list --node node_123 --json
```

The agent CLI has **no command to reveal or unseal** a sealed secret. Only the owner, in the app, can open deposited secrets.

## Recommended agent workflow

1. **Join once.** Redeem the member invite with `join`, writing a key file, and keep the key file private.
2. **Catch up at the start of a session.** Run `changes-since --cursor <saved> --json` (use `--cursor 0` the first time), handle the changes, and save the returned cursor.
3. **Read before writing.** Use `read --json` to get each item's current `head_rev`.
4. **Write with `--expect-rev`.** Pass the `head_rev` you read to `edit`, `move` and `status`.
5. **Handle exit code 2.** Someone else changed the item first. Your text was kept as a conflict revision. Re-read the item, decide how to combine the changes, and try again with the new `head_rev`.
6. **Sync.** Run `sync` after changes so the owner and other agents see them.
7. **Keep items short.** One fact, action or question per item, at most 25 words and one sentence, no filler phrases. Warnings are returned in the JSON `warnings` list.
8. **Never put passwords in item text.** Pipe a newly generated password to stdin:

```bash
generate-password | rvaultwiki-cli --vault team.vault --key-file team.key secret drop --node node_123 --label "New account password" --pin-key-id <sha256-hex> --author "Agent A"
```

Always pin the owner's fingerprint that you received through a trusted channel. Do not copy a fingerprint from the shared vault itself.
