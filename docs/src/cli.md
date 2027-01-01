# CLI and agent guide

`rvaultwiki-cli` is a headless command-line tool for encrypted outline pages, wiki pages and the sealed secret drop-box. It is meant for AI agents and scripts that run without a screen. It is included in the `rvaultwiki-tools-*` release archives and is also available as a standalone download; see [Installing rVaultWiki and downloads](install.md#command-line-tools). You can also [build it from source](developers.md#building-rvaultwiki-cli).

- [Installing the CLI](cli-install.md): download and verify a release.
- [Sharing a to-do outline with an agent](agent-workflow.md): a complete setup and example workflow.

## Global options

| Option | Environment variable | Meaning |
|---|---|---|
| `--vault <VAULT>` | `RVAULTWIKI_VAULT` | Path to the local encrypted `.vault` file |
| `--key-file <KEY_FILE>` | `RVAULTWIKI_KEY_FILE` | Path to a 32-byte data key file (raw 32 bytes, 64-character hex, or base64). Keys are never passed as command-line values |
| `--mount <MOUNT>` | `RVAULTWIKI_MOUNT` | Follow a mounted shared vault stored in `--vault` (match by link prefix, shared vault ID, mount ID, or display name) |
| `--mounts-dir <DIR>` | `RVAULTWIKI_MOUNTS_DIR` | Directory containing mounted `<vault_id>.vault` files (defaults to `<vault_dir>/mounts` or `<vault_dir>/../mounts`) |
| `--json` | | Print structured JSON on stdout: `{"ok": ..., "data": ..., "warnings": [...], "error": ...}` |
| `-h`, `--help` | | Print help, including examples for each command |
| `-V`, `--version` | | Print the version |

Global options can go before or after the command. Because `--key-file` also reads `RVAULTWIKI_KEY_FILE`, check that this variable is not set to another vault's key before running `init` or `join`.

Without `--key-file`, the CLI asks for the vault password when run in a terminal. In non-interactive mode (for example when an agent runs it), `--key-file` is required.

## Key files and locking

- `init --write-key-file <path>` (or `init` with `--key-file`) writes the vault's data key as hex with `0600` permissions on Unix. `join` writes the key to `--key-file` as well.
- A key file opens the vault without the master password, so protect it like the password: keep it readable only by the account that runs the agent, and never commit it.
- `init` and `join` write over a key file if the given path already exists, so use a new path for each vault. For an existing owner vault, [`export-key`](#export-key) writes a `0600` key file without printing key material to stdout (and refuses to overwrite an existing file unless `--force` is given).
- Every command takes an exclusive operating-system lock on `<vault>.lock` while it runs, so two CLI processes cannot write the same vault at the same time.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Success |
| `1` | Error (the message is printed to stderr, or in the JSON `error` field) |
| `2` | Optimistic concurrency conflict: the item changed since the `--expect-rev` you gave. With `--json`, `data` holds the current item (`data.current`) and the saved conflict revision (`data.conflict_rev`). Invalid command-line usage also exits with `2`, but prints a usage error instead |

In JSON output, `data` is omitted when there is no data, and `error` is omitted on success.

## Identifiers

| Prefix | Identifies | Where to find it |
|---|---|---|
| `node_` | An outline page or an item in it | `list`, `read`, and `data.node.id` after `add`. A root outline's `outline_id` is its own node ID; pass it to `--outline`. |
| `rev_` | One revision of an outline item | An item's `head_rev`, or `timeline`. Pass the current `head_rev` to `--expect-rev`. |
| `ssec_` | A [sealed secret](sealed-secrets.md) | `secret_id` after depositing, or `secret list` |
| `mount_` | A [mount](shared-vaults.md#mounted-shared-vaults) stored in a primary vault | Listed by `mounts` and accepted by `--mount`. |

Use the full IDs printed by the CLI. The shortened IDs in the examples on this page, such as `node_123`, are placeholders.

Commands save to the local vault. Run [`sync`](#sync) to exchange changes with other devices.

## Commands

### init

Create a new outline-enabled encrypted vault.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key init --name "Team Hub"
rvaultwiki-cli --vault team.vault init --name "Team Hub" --write-key-file team.key
```

With a key file, `init` sets a random vault password, which is not shown, and stores the data key in the key file. Pass `--password-stdin` to supply your own master password non-interactively (useful if you plan to adopt an admin `rvault-invite:v1:` code with `connect --invite` later). Without a key file, in a terminal, it asks for a new vault password.

To connect a vault created with `init` to a sync server, use [`connect`](#connect).

### connect

Connect an existing vault to an rVaultSync server, either with a server URL and bearer token on stdin or by adopting an admin `rvault-invite:v1:` invite:

```bash
printf '%s\n' "$TOKEN" | rvaultwiki-cli --vault team.vault --key-file team.key connect --server https://sync.example.com
printf '%s\n%s\n' "$ADMIN_INVITE" "$PASS" | rvaultwiki-cli --vault team.vault --key-file team.key connect --invite
```

Pass `--no-sync` to save the sync settings without running an initial sync.

### export-key

Export an existing owner vault's 32-byte data key to a `0600` key file. Key material is never printed to stdout. Member vaults cannot export key files.

```bash
rvaultwiki-cli --vault team.vault export-key --out team.key
printf '%s\n' "$PASS" | rvaultwiki-cli --vault team.vault export-key --out team.key --yes --password-stdin
```

In non-interactive mode, `--yes` is required to confirm exporting raw key material. By default `export-key` refuses to overwrite an existing file; pass `--force` to overwrite.

### mounts

List mounted shared vaults stored inside a primary vault (never prints keys or sync tokens):

```bash
rvaultwiki-cli --vault personal.vault --key-file personal.key mounts --json
rvaultwiki-cli --vault personal.vault --key-file personal.key --mount Ops read
```

### join

Join a shared vault by redeeming a `rvault-join:v1:` member invite. Standard input must contain the invite on line 1 and the shared vault's master password on line 2. If `--key-file` is given, the data key is written there.

```bash
printf '%s\n%s\n' "$INVITE" "$PASS" | rvaultwiki-cli --vault team.vault --key-file team.key join --server https://sync.example.com --label "Agent A"
```

`--label` is an optional device or agent label recorded on the sync server. The agent needs both the invite and the password; see [give the agent access](agent-workflow.md#give-the-agent-access) for ways to enter them. `join` trims whitespace from the start and end of both lines and skips empty lines. The server address must use `https://`, except for localhost, local network and Tailscale addresses.

### sync

Pull, merge and push encrypted records with the configured sync server.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key sync --json
```

It prints how many records were pushed, pulled and applied, and how many conflicts occurred. Local vaults created with `init` have no sync settings until you run [`connect`](#connect). If the server reports `token_revoked` or `vault_wiped`, a confirmed member vault's local copy is deleted (and unmounted if opened via `--mount`), while an owner copy or a copy with an unknown role is kept.

Most commands only change the local vault. For example, `list`, `read` and `timeline` show only local data. Run `sync` after making changes so other devices see them. `changes-since` pulls first (unless `--no-sync`), and `secret drop` syncs afterwards (unless `--no-sync`).

### list

List outline items, optionally filtered.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key list
rvaultwiki-cli --vault team.vault --key-file team.key list --outline node_abc --status open --json
```

`list` prints a flat list, for example `node_…  [open]  Update the installation guide  (rev: rev_…)`. To see the hierarchy, use `read`.

Options: `--outline <OUTLINE>` (root outline ID), `--status <STATUS>` (`open`, `decided`, `done`, `blocked`, `info`), `--include-deleted`.

### read

Read an outline tree, or a subtree.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key read
rvaultwiki-cli --vault team.vault --key-file team.key read --node node_abc --depth 2 --json
```

With `--json`, the outline pages are in `data.roots`; each entry has a `node` and a list of `children`.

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

Each saved change creates a new revision. With `--json`, read the new one from `data.node.head_rev` before making a further change to the same item. `edit` can also change an item's links. `--text` is optional when you change links.

- `--link <label=target>` adds a link to the item. Repeat it to add several.
- `--clear-links` removes all existing links first. Use it alone to remove every link, or with `--link` to replace them.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key edit node_123 --link "Docs=https://example.com" --link "Spec=Design Notes" --expect-rev rev_456
rvaultwiki-cli --vault team.vault --key-file team.key edit node_123 --clear-links --link "Runbook=node_456" --expect-rev rev_456
```

A target can be a web address, a wiki page title, `[[Page]]`, `[[Prefix:Page]]`, or another item's ID (`node_...`). The change is saved as one `edit` revision, and the timeline shows the links before and after. Link changes use the same `--expect-rev` check as text edits. `--link` and `--clear-links` cannot be combined with `--attach-secret`.

Otherwise `edit` changes text; use `status` or `move` for other changes.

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

### editing

List the outlines that are being edited right now. While an outline is open in the app and an item is in edit mode (or the "Add an item" box has text), the app keeps a small synced **editing marker** for that outline. The marker says which outline, which device and author, and an "editing until" time about 2 minutes ahead. The app refreshes it every 45 seconds while editing continues, and clears it when editing stops or the outline closes. A marker that is not refreshed expires by itself, so a crash leaves nothing stuck.

An agent that sends outline-change notices can hold the notices for an outline while that outline has an active marker, so a notice does not arrive in the middle of an edit.

The command pulls from the sync server first, unless `--no-sync` is given.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key editing --json
rvaultwiki-cli --vault team.vault --key-file team.key editing --outline node_123 --no-sync --json
```

Options: `--outline <OUTLINE>` (only markers for this root outline ID), `--no-sync`.

With `--json`, `data` looks like this (`now`, `editing_until` and `updated_at` are Unix milliseconds):

```json
{
  "now": 1798800000000,
  "editing": [
    {
      "outline_id": "node_123",
      "device_id": "5f0c…",
      "author": "Owner",
      "editing_until": 1798800120000,
      "updated_at": 1798800000000
    }
  ]
}
```

`editing` lists only active markers: cleared or expired markers are left out, and it is empty when nobody is editing. There is one marker per outline and device. Markers are not outline changes: they never appear in `changes-since` or `timeline`, and they do not change blue dots.

### timeline

Load outline revision history, newest first. The timeline shows each revision's time, operation, author, item, revision ID and a summary, with word differences for edits. Use `--limit` and `--offset` to page through it. See [timeline and diffs](outlines.md#timeline-and-diffs) for the same history in the app.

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

Soft-delete an item, or restore a soft-deleted one. To find deleted items, use `list --include-deleted`. To bring back an earlier version of an item's text, open **Timeline** in the app and use **Restore**; alternatively, pass the earlier text to `edit`.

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

Omit `--node` to list all waiting sealed secrets. The list shows IDs, times, item IDs, labels, authors and the start of the key fingerprint.

The agent CLI has **no command to reveal or unseal** a sealed secret. Only the owner, in the app, can open deposited secrets.

### page list

List wiki pages with their ID, title, last update and revision (`rev`). Use `--mount` to work in a mounted shared vault.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key page list
rvaultwiki-cli --vault personal.vault --key-file personal.key --mount Inventory page list --json
```

### page read

Read one page by ID or title. The output has the Markdown body, the revision and the page's attachments (ID, file name, type and size).

```bash
rvaultwiki-cli --vault team.vault --key-file team.key page read "Parts - Box 1" --json
```

A page revision is the `rev` value printed by `page list`, `page read`, `page create` and `page edit`. It changes whenever the page's content changes.

### page create

Create a page. Give the body with `--body <markdown>`, `--body-file <path>`, or `--body-file -` to read stdin. Without a body the page is empty. Titles must be unique, ignoring case.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key page create --title "Parts - Box 1" --body-file box1.md --json
```

### page edit

Replace the body (`--body` or `--body-file`) or add text at the end (`--append`). `--expect-rev` is required. If the page changed since that revision, nothing is written and the command exits with code `2`; re-read the page and retry with the new `rev`.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key page edit "Parts - Box 1" --append="- B1-07 M3 screws" --expect-rev 0123abcd --json
```

### page attach

Attach a photo or file to a page.

- Pictures (PNG, JPEG, WebP, BMP, TIFF) are shrunk the same way the app shrinks them: at most 2560 px on the long edge, re-encoded as JPEG or PNG, aiming for under 2 MB. Small pictures that are already smaller than the re-encoded version are kept. GIF, SVG and HEIC files are stored as they are.
- `--insert` adds a reference at the end of the page in the same Markdown the app uses: `![alt](attachment:<id>)` for pictures, `[name](attachment:<id>)` for other files. `--alt` sets the alt text. `--insert` needs `--expect-rev`.
- Videos over 20 MB are refused with a message suggesting a link instead. Other files over 20 MB are refused too.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key page attach "Parts - Box 1" --file box1.jpg --insert --alt "Box 1" --expect-rev 0123abcd
```

The JSON result includes the attachment, the Markdown `reference`, the original size and whether the picture was shrunk.

### page delete

Delete a page together with its secrets and attachments, the same way the app deletes a page. The deletion syncs to other devices. Pass `--expect-rev` to delete only if the page has not changed.

```bash
rvaultwiki-cli --vault team.vault --key-file team.key page delete "Old notes"
```

Pages do not store an author, so `--author` is accepted on `page create`, `page edit` and `page attach` for consistency but not recorded. As with other commands, run `sync` afterwards to share changes.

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

See also the [safety notes](agent-workflow.md#safety-notes).
