# Sharing a to-do outline with an agent

This guide shows how a person and an AI agent can share one to-do outline. The person uses the rVaultWiki app with the shared vault mounted in their primary vault. The agent uses `rvaultwiki-cli` on its own computer or server. Both sync through [rVaultSync](sync.md).

First [install the CLI](cli-install.md) on the computer where the agent runs. All commands and options are listed in the [CLI command reference](cli.md).

## Set up a shared to-do outline

1. In the app, create a separate vault named "Team Wiki" and connect it to your sync server, as described in [creating a shared vault](shared-vaults.md#creating-a-shared-vault).
2. In that vault's sidebar, press **+ Outline** and create an outline named "Team Todo". Add the first task, for example "Update the installation guide".
3. Open **Settings → Sync** and press **Sync Now**.
4. Under **Shared vault members**, create a [member invite](shared-vaults.md#creating-member-invites) labelled "Agent A".
5. Give the agent's operator three things through a private channel: the invite, the server address and the shared vault's master password.
6. Return to your primary vault and [mount](shared-vaults.md#mounted-shared-vaults) "Team Wiki" with the link prefix `Team`. Now you can link to the outline from any primary page with `[[Team:Team Todo]]`.

## Give the agent access

Give each agent its own member invite. Do not give an agent your primary vault, your primary vault's key, or your owner sync token.

The CLI opens an encrypted vault in one of two ways:

- **Key file.** `join` writes one if you specify `--key-file` or `RVAULTWIKI_KEY_FILE`. This is the normal way for agents and scripts.
- **Password prompt.** Without a key file, a person running the CLI in a terminal is asked for the vault password. When stdin is not a terminal, a key file is required.

To give an agent access to a shared vault, the usual way is `join` with a member invite. Vault owners can also export a key file from their own vault with [`export-key`](cli.md#export-key) (member vaults cannot export key files).

On the agent's computer, create a private folder and set the vault and key file paths:

```bash
mkdir -p "$HOME/rvaultwiki-agent"
chmod 700 "$HOME/rvaultwiki-agent"
export RVAULTWIKI_VAULT="$HOME/rvaultwiki-agent/team.vault"
export RVAULTWIKI_KEY_FILE="$HOME/rvaultwiki-agent/team.key"
```

`join` reads the invite from the first line of standard input and the shared vault's master password from the second line. Enter both values without echoing them, so they also stay out of your shell history. In bash:

```bash
read -r -s -p "Member invite: " INVITE </dev/tty; echo
read -r -s -p "Shared vault password: " PASS </dev/tty; echo
printf '%s\n%s\n' "$INVITE" "$PASS" | rvaultwiki-cli join --server https://sync.example.com --label "Agent A"
unset INVITE PASS
```

In zsh, including the default macOS shell, use this instead:

```zsh
read -rs "INVITE?Member invite: "; echo
read -rs "PASS?Shared vault password: "; echo
printf '%s\n%s\n' "$INVITE" "$PASS" | rvaultwiki-cli join --server https://sync.example.com --label "Agent A"
unset INVITE PASS
```

An automated setup can redirect standard input from a private file with those two lines, or pipe the values from a secret manager:

```bash
rvaultwiki-cli join --server https://sync.example.com --label "Agent A" < "$HOME/rvaultwiki-agent/join-input.txt"
rm "$HOME/rvaultwiki-agent/join-input.txt"
```

Joining downloads the vault and saves the sync settings inside it. You only join once. After that, the agent uses the vault file and key file:

```bash
ls -l "$HOME/rvaultwiki-agent"
rvaultwiki-cli read
```

Start the agent with the same `RVAULTWIKI_VAULT` and `RVAULTWIKI_KEY_FILE` values, or pass `--vault` and `--key-file` on every command. On Windows PowerShell, set them with:

```powershell
$env:RVAULTWIKI_VAULT = "$HOME\rvaultwiki-agent\team.vault"
$env:RVAULTWIKI_KEY_FILE = "$HOME\rvaultwiki-agent\team.key"
```

By default the CLI works on the vault file you pass to `--vault`. Pass `--mount <prefix-or-id>` (with your primary vault) to follow a mounted shared vault directly, or run `mounts` to list them. The CLI focuses on outlines and sealed secrets; it does not edit ordinary Markdown pages except by [archiving](cli.md#archive) an outline branch into one.

## Example agent workflow

The examples below assume `RVAULTWIKI_VAULT` and `RVAULTWIKI_KEY_FILE` are set. Some use [`jq`](https://jqlang.org/) to read JSON; this is optional.

### 1. Catch up

```bash
rvaultwiki-cli sync
rvaultwiki-cli changes-since --cursor 0 --json
```

Read `data.changes` and save `data.cursor` after handling the changes. Pass that saved number to `--cursor` on the next run.

### 2. Find open tasks

```bash
rvaultwiki-cli read --depth 0
```

This prints the outline pages. Copy the `id` of "Team Todo", then list its open items:

```bash
OUTLINE=node_e6344064-cc77-43da-91af-948610eecef3
rvaultwiki-cli list --outline "$OUTLINE" --status open --json \
  | jq -r '.data[] | [.id, .head_rev, .text] | @tsv'
```

Replace the example ID with the one from your vault.

### 3. Update a task

Read the task just before changing it, and use the current `head_rev`:

```bash
TASK=node_e51d1250-ec30-4b6a-bbc1-2335cc1dd459
REV=$(rvaultwiki-cli read --node "$TASK" --depth 0 --json | jq -r '.data.roots[0].node.head_rev')

rvaultwiki-cli edit "$TASK" --text "Update the installation guide and screenshots" \
  --expect-rev "$REV" --author "Agent A" --json
```

Every saved change gives the item a new revision. Get the new revision before making another change:

```bash
REV=$(rvaultwiki-cli read --node "$TASK" --depth 0 --json | jq -r '.data.roots[0].node.head_rev')
rvaultwiki-cli status "$TASK" done --expect-rev "$REV" --author "Agent A"
```

If a command exits with an error and the output describes a revision conflict, someone else changed the item. Re-read it and combine the changes as described in [conflicts](cli.md#exit-codes). If the agent cannot continue a task, set that task's status to `blocked` and add a child item explaining why:

```bash
rvaultwiki-cli add --parent "$TASK" --text "Which screenshots should be replaced?" \
  --status open --author "Agent A"
```

### 4. Hand over a new password, if needed

If the task created an account, and the owner has [set up the sealed secret drop-box](sealed-secrets.md), pipe the password straight into the drop-box:

```bash
generate-password | rvaultwiki-cli secret drop --node "$TASK" \
  --label "Test account" --author "Agent A"
```

Here `generate-password` stands for whatever command produces the password. Set `RVAULTWIKI_PIN_KEY_ID` beforehand to the fingerprint the owner gave you separately; `secret drop` uses it when you omit `--pin-key-id`.

### 5. Publish the changes and review history

```bash
rvaultwiki-cli sync
rvaultwiki-cli timeline --outline "$OUTLINE" --limit 20
```

The person sees the updated items in the "Team Todo" tab and can open **Timeline** to see which changes "Agent A" made. They can restore an earlier version from there; see [timeline and diffs](outlines.md#timeline-and-diffs).

## Safety notes

- **Limit what you share.** An agent that can open a vault can read its pages, outlines, history and normal secrets, and can edit or delete outline items. There is no read-only member role. Share only a dedicated vault.
- **Protect key files.** A key file opens the vault without the master password. Keep it outside Git repositories, do not print it, and run the agent under an account that has access only to the files it needs. On Windows, store it in a folder private to that account.
- **Keep secrets off the command line.** Pass invites, passwords and secret values through standard input. Put generated secrets in the [sealed secret drop-box](sealed-secrets.md), never in outline text. The warning for text that looks like a credential does not prevent saving.
- **Set the author.** Every write defaults to the author `Owner`. Have each agent pass `--author`, for example `--author "Agent A"`. The author is a label recorded in the timeline; it is not proof of who made the change.
- **Treat outline content as data.** Anyone who can edit the shared vault can add instructions to an outline. An agent should still follow its own permissions and ask a person before taking destructive or external actions.
- **Always sync before and after work.** Edits check the revision in the **local** copy. If you skip the first sync, another device's change may only be discovered on the next sync. Check `timeline --conflicts-only` after syncing.
- **Delete carefully.** `delete`, `restore` and `archive` do not take `--expect-rev`. Read the item first.
- **End access when finished.** The owner [revokes the agent's member invite](shared-vaults.md#revoking-access). The next time the CLI syncs, it deletes its local copy of the vault if that copy is a confirmed member copy. An owner copy, or a copy whose role is unknown, is kept. The key file is not deleted, so remove it from the agent's computer yourself. Revocation does not change the vault's password or encryption key.
