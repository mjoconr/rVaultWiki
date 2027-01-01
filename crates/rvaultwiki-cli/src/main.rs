//! Headless CLI for encrypted rVaultWiki agent coordination outlines.

mod keyfile;
mod pages;
mod time;

use std::io::{self, IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use rand::RngCore;
use serde::Serialize;
use zeroize::Zeroizing;

use rvaultwiki_core::crypto::{self, KdfParams};
use rvaultwiki_core::invite::parse_sync_invite;
use rvaultwiki_core::membership::{self, AccessEnd, Membership, StatusCheck, SyncRole};
use rvaultwiki_core::model::VaultMount;
use rvaultwiki_core::outline::{
    word_diff, OutlineMutationOutcome, OutlineTimelineFilter, OutlineTreeNode,
};
use rvaultwiki_core::sealed::{SealedKeypair, SealedSecretPayload};
use rvaultwiki_core::sync::{self, SyncClient};
use rvaultwiki_core::vault::SyncConfig;
use rvaultwiki_core::{format_utc, OutlineLink, OutlineOp, OutlineStatus, SecretKind, Vault};

const ROOT_EXAMPLES: &str = "\
Examples:
  rvaultwiki-cli --vault team.vault --key-file team.key init --name \"Team Hub\"
  rvaultwiki-cli --vault team.vault --key-file team.key add --text \"Release Plan\" --status info
  rvaultwiki-cli --vault team.vault --key-file team.key read --depth 2
  rvaultwiki-cli --vault team.vault --key-file team.key changes-since --cursor 0 --json
  rvaultwiki-cli --vault team.vault --key-file team.key prune --before 2026-01-01T00:00:00Z";

#[derive(Parser)]
#[command(
    name = "rvaultwiki-cli",
    version,
    about = "Headless CLI for encrypted rVaultWiki agent coordination outlines",
    after_help = ROOT_EXAMPLES
)]
struct Cli {
    /// Path to the local encrypted .vault file.
    #[arg(long, global = true, env = "RVAULTWIKI_VAULT")]
    vault: Option<PathBuf>,

    /// Path to a 32-byte key file (raw, 64-char hex, or base64). Never pass keys as CLI flags.
    #[arg(long, global = true, env = "RVAULTWIKI_KEY_FILE")]
    key_file: Option<PathBuf>,

    /// Follow a mounted shared vault stored in --vault (match by link prefix, vault ID, mount ID, or display name).
    #[arg(long, global = true, env = "RVAULTWIKI_MOUNT")]
    mount: Option<String>,

    /// Directory containing mounted shared vault files (<vault_id>.vault). Defaults to <vault_dir>/mounts or <vault_dir>/../mounts.
    #[arg(long, global = true, env = "RVAULTWIKI_MOUNTS_DIR")]
    mounts_dir: Option<PathBuf>,

    /// Emit structured JSON (`{"ok": ..., "data": ..., "warnings": [...], "error": ...}`) on stdout.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create a new outline-enabled encrypted vault.
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key init --name \"Team Hub\"\n  rvaultwiki-cli --vault team.vault init --name \"Team Hub\" --write-key-file team.key\n  printf '%s\\n' \"$PASS\" | rvaultwiki-cli --vault team.vault --key-file team.key init --name \"Team Hub\" --password-stdin"
    )]
    Init {
        /// Display name for the new vault.
        #[arg(long)]
        name: String,
        /// Write the 32-byte data key to this file (0600 permissions). Defaults to --key-file.
        #[arg(long)]
        write_key_file: Option<PathBuf>,
        /// Read the new vault's master password from stdin (useful if you plan to connect with --invite later).
        #[arg(long)]
        password_stdin: bool,
    },

    /// Connect an existing vault to an rVaultSync server (direct --server + token, or --invite with rvault-invite:v1:).
    #[command(
        after_help = "Examples:\n  printf '%s\\n' \"$TOKEN\" | rvaultwiki-cli --vault team.vault --key-file team.key connect --server https://sync.example.com\n  printf '%s\\n%s\\n' \"$ADMIN_INVITE\" \"$PASS\" | rvaultwiki-cli --vault team.vault --key-file team.key connect --invite\n  printf '%s\\n' \"$TOKEN\" | rvaultwiki-cli --vault team.vault --key-file team.key connect --server https://sync.example.com --no-sync"
    )]
    Connect {
        /// rVaultSync server URL (reads bearer token from stdin or prompts in a terminal).
        #[arg(long, conflicts_with = "invite")]
        server: Option<String>,
        /// Adopt an admin `rvault-invite:v1:...` invite (reads invite on line 1 and vault password on line 2 of stdin, or prompts in a terminal).
        #[arg(long, conflicts_with = "server")]
        invite: bool,
        /// Save sync configuration without running an initial sync.
        #[arg(long)]
        no_sync: bool,
    },

    /// Export a vault's 32-byte data key to a 0600 key file (never prints key material to stdout).
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault export-key --out team.key\n  printf '%s\\n' \"$PASS\" | rvaultwiki-cli --vault team.vault export-key --out team.key --yes --password-stdin\n  rvaultwiki-cli --vault team.vault --key-file old.key export-key --out new.key --yes"
    )]
    ExportKey {
        /// Destination path for the key file (created with 0600 permissions).
        #[arg(long)]
        out: PathBuf,
        /// Confirm exporting raw key material (required in non-interactive mode).
        #[arg(long)]
        yes: bool,
        /// Overwrite --out if it already exists.
        #[arg(long)]
        force: bool,
        /// Read the vault's master password from stdin when unlocking without --key-file.
        #[arg(long)]
        password_stdin: bool,
    },

    /// List mounted shared vaults stored in the primary vault.
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault personal.vault --key-file personal.key mounts\n  rvaultwiki-cli --vault personal.vault --key-file personal.key mounts --json\n  rvaultwiki-cli --vault personal.vault --key-file personal.key --mount Ops read"
    )]
    Mounts,

    /// Join a shared vault by redeeming a `rvault-join:v1:` invite read from stdin.
    #[command(
        after_help = "Examples:\n  printf '%s\\n%s\\n' \"$INVITE\" \"$PASS\" | rvaultwiki-cli --vault team.vault --key-file team.key join --server https://sync.example.com\n  printf '%s\\n%s\\n' \"$INVITE\" \"$PASS\" | rvaultwiki-cli --vault team.vault --key-file team.key join --server https://sync.example.com --label \"Agent A\""
    )]
    Join {
        /// rVaultSync server URL (https://..., or http:// for localhost/LAN).
        #[arg(long)]
        server: String,
        /// Optional device/agent label recorded on the sync server.
        #[arg(long)]
        label: Option<String>,
    },

    /// Pull, merge, and push encrypted records with the configured sync server.
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key sync\n  rvaultwiki-cli --vault team.vault --key-file team.key sync --json"
    )]
    Sync,

    /// List outline nodes (filterable by outline, status, and deleted state).
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key list\n  rvaultwiki-cli --vault team.vault --key-file team.key list --outline node_abc --status open --json"
    )]
    List {
        /// Filter to nodes belonging to this root outline ID.
        #[arg(long)]
        outline: Option<String>,
        /// Filter by status (open, decided, done, blocked, info).
        #[arg(long)]
        status: Option<String>,
        /// Include soft-deleted nodes.
        #[arg(long)]
        include_deleted: bool,
    },

    /// Read an outline tree (or a specific subtree) with optional depth limit.
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key read\n  rvaultwiki-cli --vault team.vault --key-file team.key read --node node_abc --depth 2 --json"
    )]
    Read {
        /// Root node ID to start from (omit to read all outline pages).
        #[arg(long)]
        node: Option<String>,
        /// Maximum tree depth to display (0 = root only).
        #[arg(long)]
        depth: Option<usize>,
    },

    /// Add an outline node (omit --parent to create a new outline page).
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key add --text \"Backup Policy\" --status info\n  rvaultwiki-cli --vault team.vault --key-file team.key add --parent node_abc --text \"Verify checksums weekly\" --author \"Agent A\" --link \"Runbook=https://example.com\"\n  printf '%s\\n' \"$SECRET\" | rvaultwiki-cli --vault team.vault --key-file team.key add --parent node_abc --text \"Provisioned worker\" --attach-secret --secret-label \"SSH password\" --pin-key-id <sha256-hex>"
    )]
    Add {
        /// Parent node ID (omit to create a new root outline page).
        #[arg(long)]
        parent: Option<String>,
        /// Node text (or outline page title when creating a root).
        #[arg(long)]
        text: String,
        /// Node status: open, decided, done, blocked, info.
        #[arg(long, default_value = "open")]
        status: String,
        /// Author attribution stored inside the encrypted record.
        #[arg(long, default_value = "Owner")]
        author: String,
        /// Repeatable link in `label=target` format.
        #[arg(long = "link")]
        links: Vec<String>,
        /// Insert before this sibling node ID.
        #[arg(long, conflicts_with = "after")]
        before: Option<String>,
        /// Insert after this sibling node ID.
        #[arg(long, conflicts_with = "before")]
        after: Option<String>,
        /// Atomically attach a write-only sealed secret (reads secret value from stdin).
        #[arg(long)]
        attach_secret: bool,
        /// Label for the attached sealed secret (required with --attach-secret).
        #[arg(long)]
        secret_label: Option<String>,
        /// Pinned 64-char hex SHA-256 fingerprint of the owner's public key.
        #[arg(long, env = "RVAULTWIKI_PIN_KEY_ID")]
        pin_key_id: Option<String>,
        /// Secret kind: password, api-key, token, private-key, connection-string, generic.
        #[arg(long, default_value = "password")]
        secret_kind: String,
        /// Optional username/account for the attached sealed secret.
        #[arg(long)]
        secret_username: Option<String>,
        /// Optional URL/host for the attached sealed secret.
        #[arg(long)]
        secret_url: Option<String>,
        /// Optional notes for the attached sealed secret.
        #[arg(long)]
        secret_notes: Option<String>,
    },

    /// Edit an outline node's text and/or links with optimistic concurrency (--expect-rev).
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key edit node_123 --text \"Verify checksums daily\" --expect-rev rev_456 --author \"Agent A\"\n  printf '%s\\n' \"$SECRET\" | rvaultwiki-cli --vault team.vault --key-file team.key edit node_123 --text \"Rotated DB password\" --expect-rev rev_456 --attach-secret --secret-label \"DB root\" --pin-key-id <sha256-hex>\n  rvaultwiki-cli --vault team.vault --key-file team.key edit node_123 --link \"Docs=https://example.com\" --link \"Spec=Design Notes\" --expect-rev rev_456\n  rvaultwiki-cli --vault team.vault --key-file team.key edit node_123 --clear-links --link \"Runbook=node_456\" --expect-rev rev_456"
    )]
    Edit {
        /// Node ID (`node_<uuid>`).
        id: String,
        /// Replacement text. Optional when changing links with --link or --clear-links.
        #[arg(long)]
        text: Option<String>,
        /// Expected current `head_rev` (`rev_<uuid>`) for optimistic concurrency.
        #[arg(long)]
        expect_rev: String,
        /// Author attribution.
        #[arg(long, default_value = "Owner")]
        author: String,
        /// Add a link to an existing node, in `label=target` format. Repeatable.
        /// Targets can be a web address, a wiki page title, or another node ID.
        #[arg(long = "link")]
        links: Vec<String>,
        /// Remove all existing links from the node before adding any --link values.
        #[arg(long)]
        clear_links: bool,
        /// Atomically attach a write-only sealed secret (reads secret value from stdin).
        #[arg(long)]
        attach_secret: bool,
        /// Label for the attached sealed secret (required with --attach-secret).
        #[arg(long)]
        secret_label: Option<String>,
        /// Pinned 64-char hex SHA-256 fingerprint of the owner's public key.
        #[arg(long, env = "RVAULTWIKI_PIN_KEY_ID")]
        pin_key_id: Option<String>,
        /// Secret kind: password, api-key, token, private-key, connection-string, generic.
        #[arg(long, default_value = "password")]
        secret_kind: String,
        /// Optional username/account for the attached sealed secret.
        #[arg(long)]
        secret_username: Option<String>,
        /// Optional URL/host for the attached sealed secret.
        #[arg(long)]
        secret_url: Option<String>,
        /// Optional notes for the attached sealed secret.
        #[arg(long)]
        secret_notes: Option<String>,
    },

    /// Move or reorder an outline node under a parent with optimistic concurrency.
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key move node_123 --parent node_root --before node_456 --expect-rev rev_789"
    )]
    Move {
        /// Node ID to move.
        id: String,
        /// Destination parent node ID.
        #[arg(long)]
        parent: String,
        /// Place before this sibling node ID.
        #[arg(long, conflicts_with = "after")]
        before: Option<String>,
        /// Place after this sibling node ID.
        #[arg(long, conflicts_with = "before")]
        after: Option<String>,
        /// Expected current `head_rev` (`rev_<uuid>`).
        #[arg(long)]
        expect_rev: String,
        /// Author attribution.
        #[arg(long, default_value = "Owner")]
        author: String,
    },

    /// Update an outline node's status with optimistic concurrency (--expect-rev).
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key status node_123 done --expect-rev rev_456 --author \"Agent A\""
    )]
    Status {
        /// Node ID (`node_<uuid>`).
        id: String,
        /// New status: open, decided, done, blocked, info.
        status: String,
        /// Expected current `head_rev` (`rev_<uuid>`).
        #[arg(long)]
        expect_rev: String,
        /// Author attribution.
        #[arg(long, default_value = "Owner")]
        author: String,
    },

    /// Show chronological outline changes since a timestamp and/or local arrival cursor.
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key changes-since --since 2026-12-29T00:00:00Z --no-sync\n  rvaultwiki-cli --vault team.vault --key-file team.key changes-since --cursor 42 --json"
    )]
    ChangesSince {
        /// ISO-8601 timestamp or Unix ms lower bound.
        #[arg(long)]
        since: Option<String>,
        /// Monotonic local arrival cursor returned by a previous `changes-since` call.
        #[arg(long)]
        cursor: Option<u64>,
        /// Skip pulling from the sync server before reading local revisions.
        #[arg(long)]
        no_sync: bool,
    },

    /// List outlines that are being edited right now (active editing markers).
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key editing --json\n  rvaultwiki-cli --vault team.vault --key-file team.key editing --outline node_123 --no-sync --json"
    )]
    Editing {
        /// Only markers for this root outline ID.
        #[arg(long)]
        outline: Option<String>,
        /// Skip pulling from the sync server before reading the markers.
        #[arg(long)]
        no_sync: bool,
    },

    /// Lazily load and filter outline revision history (newest first).
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key timeline --limit 20\n  rvaultwiki-cli --vault team.vault --key-file team.key timeline --node node_123 --conflicts-only --json"
    )]
    Timeline {
        /// Filter to a single node ID.
        #[arg(long)]
        node: Option<String>,
        /// Filter to a single root outline ID.
        #[arg(long)]
        outline: Option<String>,
        /// Filter by author name (case-insensitive).
        #[arg(long)]
        author: Option<String>,
        /// ISO-8601 timestamp or Unix ms lower bound.
        #[arg(long)]
        since: Option<String>,
        /// Show only conflict revisions.
        #[arg(long)]
        conflicts_only: bool,
        /// Maximum number of revisions to return.
        #[arg(long)]
        limit: Option<usize>,
        /// Pagination offset.
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },

    /// Manually prune old outline revisions (owner-only, dry-run by default).
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key prune --before 2026-06-01T00:00:00Z\n  rvaultwiki-cli --vault team.vault --key-file team.key prune --keep-per-node 10 --apply"
    )]
    Prune {
        /// Prune revisions older than this ISO-8601 timestamp or Unix ms.
        #[arg(long)]
        before: Option<String>,
        /// Keep at least this many newest revisions per node.
        #[arg(long)]
        keep_per_node: Option<usize>,
        /// Actually replace candidate revisions with tombstones (omit for dry-run preview).
        #[arg(long)]
        apply: bool,
    },

    /// Soft-delete an outline node.
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key delete node_123 --author \"Owner\""
    )]
    Delete {
        /// Node ID (`node_<uuid>`).
        id: String,
        /// Author attribution.
        #[arg(long, default_value = "Owner")]
        author: String,
    },

    /// Restore a soft-deleted outline node.
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key restore node_123 --author \"Owner\""
    )]
    Restore {
        /// Node ID (`node_<uuid>`).
        id: String,
        /// Author attribution.
        #[arg(long, default_value = "Owner")]
        author: String,
    },

    /// Archive an outline branch into a normal Markdown page and soft-delete the branch.
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key archive node_123 --page-name \"Q4 Release Archive\""
    )]
    Archive {
        /// Root node ID of the branch to archive.
        id: String,
        /// Optional Markdown page name (defaults to `Archive - <node text>`).
        #[arg(long)]
        page_name: Option<String>,
        /// Author attribution.
        #[arg(long, default_value = "Owner")]
        author: String,
    },
    /// Wiki pages: list, read, create, edit, attach photos or files, and delete.
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key page list\n  rvaultwiki-cli --vault team.vault --key-file team.key page create --title \"Parts - Box 1\" --body-file box1.md\n  rvaultwiki-cli --vault team.vault --key-file team.key page attach \"Parts - Box 1\" --file box1.jpg --insert --expect-rev 0123abcd"
    )]
    Page {
        #[command(subcommand)]
        cmd: pages::PageCommand,
    },

    /// Write-only sealed secret drop-box (deposit, list metadata, or owner key setup).
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key secret init-key --out-private-key owner-sealed.key\n  printf '%s\\n' \"$SECRET\" | rvaultwiki-cli --vault team.vault --key-file team.key secret drop --node node_123 --label \"Admin password\" --pin-key-id <sha256-hex>\n  rvaultwiki-cli --vault team.vault --key-file team.key secret list --node node_123"
    )]
    Secret {
        #[command(subcommand)]
        cmd: SecretCommand,
    },
}

#[derive(Subcommand)]
enum SecretCommand {
    /// Deposit a write-only sealed secret onto an outline node (reads value from stdin only).
    #[command(
        after_help = "Examples:\n  printf '%s\\n' \"$SECRET\" | rvaultwiki-cli --vault team.vault --key-file team.key secret drop --node node_123 --label \"VM root\" --pin-key-id <sha256-hex> --author \"Agent A\"\n  printf '%s\\n' \"$TOKEN\" | RVAULTWIKI_PIN_KEY_ID=<sha256-hex> rvaultwiki-cli --vault team.vault --key-file team.key secret drop --node node_123 --label \"API token\" --kind api-key --no-sync"
    )]
    Drop {
        /// Target outline node ID (`node_<uuid>`).
        #[arg(long)]
        node: String,
        /// Human-readable label shown in the node reference and timeline.
        #[arg(long)]
        label: String,
        /// Pinned 64-char hex SHA-256 fingerprint of the owner's public key.
        #[arg(long, env = "RVAULTWIKI_PIN_KEY_ID")]
        pin_key_id: Option<String>,
        /// Secret kind: password, api-key, token, private-key, connection-string, generic.
        #[arg(long, default_value = "password")]
        kind: String,
        /// Optional username/account.
        #[arg(long)]
        username: Option<String>,
        /// Optional URL or hostname.
        #[arg(long)]
        url: Option<String>,
        /// Optional notes.
        #[arg(long)]
        notes: Option<String>,
        /// Author attribution.
        #[arg(long, default_value = "Owner")]
        author: String,
        /// Skip syncing after depositing the sealed secret.
        #[arg(long)]
        no_sync: bool,
    },

    /// List non-secret metadata for deposited sealed secrets (never unseals).
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key secret list\n  rvaultwiki-cli --vault team.vault --key-file team.key secret list --node node_123 --json"
    )]
    List {
        /// Filter by outline node ID (`node_<uuid>`).
        #[arg(long)]
        node: Option<String>,
    },

    /// Owner helper: generate X25519 keypair, save passphrase-wrapped private key (0600), and publish public key to vault.
    #[command(
        after_help = "Examples:\n  printf '%s\\n' \"$PASSPHRASE\" | rvaultwiki-cli --vault team.vault --key-file team.key secret init-key --out-private-key owner-sealed.key"
    )]
    InitKey {
        /// Destination path for the passphrase-wrapped private key (must be outside the coordination vault).
        #[arg(long)]
        out_private_key: PathBuf,
    },
}

#[derive(Serialize)]
struct JsonResponse<T: Serialize> {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<T>,
    warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

struct CliError {
    message: String,
    hint: Option<String>,
    exit_code: u8,
    conflict_data: Option<Box<serde_json::Value>>,
}

impl CliError {
    fn msg(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            hint: None,
            exit_code: 1,
            conflict_data: None,
        }
    }

    fn with_hint(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            hint: Some(hint.into()),
            exit_code: 1,
            conflict_data: None,
        }
    }
}

/// JSON body of the `editing` command.
#[derive(Serialize)]
struct EditingList {
    /// Time (Unix ms) the markers were checked against.
    now: i64,
    /// Active markers: not cleared and with `editing_until` after `now`.
    editing: Vec<EditingEntry>,
}

#[derive(Serialize)]
struct EditingEntry {
    outline_id: String,
    device_id: String,
    author: String,
    editing_until: i64,
    updated_at: i64,
}

impl From<&rvaultwiki_core::OutlineEditingMarker> for EditingEntry {
    fn from(m: &rvaultwiki_core::OutlineEditingMarker) -> Self {
        Self {
            outline_id: m.outline_id.clone(),
            device_id: m.device_id.clone(),
            author: m.author.clone(),
            editing_until: m.editing_until,
            updated_at: m.updated_at,
        }
    }
}

fn emit_ok<T: Serialize>(json: bool, data: &T, warnings: &[String], human: &str) {
    if json {
        let resp = JsonResponse {
            ok: true,
            data: Some(data),
            warnings: warnings.to_vec(),
            error: None,
        };
        println!("{}", serde_json::to_string_pretty(&resp).unwrap());
    } else {
        if !human.is_empty() {
            println!("{human}");
        }
        for w in warnings {
            eprintln!("warning: {w}");
        }
    }
}

fn emit_err(json: bool, err: &CliError) -> ExitCode {
    if json {
        let full_msg = match &err.hint {
            Some(h) => format!("{} (hint: {})", err.message, h),
            None => err.message.clone(),
        };
        let resp = JsonResponse {
            ok: false,
            data: err.conflict_data.as_deref(),
            warnings: Vec::new(),
            error: Some(full_msg),
        };
        println!("{}", serde_json::to_string_pretty(&resp).unwrap());
    } else {
        eprintln!("Error: {}", err.message);
        if let Some(h) = &err.hint {
            eprintln!("  {h}");
        }
    }
    ExitCode::from(err.exit_code)
}

fn require_vault_path(cli: &Cli) -> Result<&Path, CliError> {
    cli.vault.as_deref().ok_or_else(|| {
        CliError::with_hint(
            "No vault path specified.",
            "Pass --vault <path> (or set RVAULTWIKI_VAULT), e.g.: rvaultwiki-cli --vault team.vault --key-file team.key list",
        )
    })
}

fn open_vault(vault_path: &Path, key_file: Option<&Path>) -> Result<Vault, CliError> {
    if let Some(kf) = key_file {
        let key = keyfile::read_key_file(kf).map_err(CliError::msg)?;
        Vault::open_with_key(vault_path, &key).map_err(|e| CliError::msg(e.to_string()))
    } else if io::stdin().is_terminal() {
        let pw = Zeroizing::new(
            rpassword::prompt_password("Vault password: ")
                .map_err(|e| CliError::msg(format!("failed to read password: {e}")))?,
        );
        Vault::open(vault_path, &pw).map_err(|e| CliError::msg(e.to_string()))
    } else {
        Err(CliError::with_hint(
            "No --key-file provided in non-interactive mode.",
            "Pass --key-file <path> (or set RVAULTWIKI_KEY_FILE), e.g.: rvaultwiki-cli --vault team.vault --key-file team.key list",
        ))
    }
}

struct MountContext {
    primary_path: PathBuf,
    primary_key_file: Option<PathBuf>,
    mount_id: String,
}

struct TargetVault {
    vault: Vault,
    _mount_lock: Option<keyfile::VaultLock>,
    mount_ctx: Option<MountContext>,
}

fn resolve_mount_record<'a>(
    mounts: &'a [VaultMount],
    selector: &str,
) -> Result<&'a VaultMount, CliError> {
    let sel = selector.trim();
    if sel.is_empty() {
        return Err(CliError::with_hint(
            "Empty --mount selector.",
            "Pass a mount link prefix, shared vault ID, mount ID, or display name. List mounts with: rvaultwiki-cli --vault <primary.vault> mounts",
        ));
    }
    let found = mounts
        .iter()
        .find(|m| m.link_prefix.eq_ignore_ascii_case(sel))
        .or_else(|| mounts.iter().find(|m| m.shared_vault_id == sel))
        .or_else(|| mounts.iter().find(|m| m.id == sel))
        .or_else(|| {
            mounts
                .iter()
                .find(|m| m.display_name.eq_ignore_ascii_case(sel))
        });
    found.ok_or_else(|| {
        let available: Vec<String> = mounts
            .iter()
            .map(|m| format!("{} ({})", m.link_prefix, m.display_name))
            .collect();
        let hint = if available.is_empty() {
            "This vault has no mounted shared vaults.".to_string()
        } else {
            format!(
                "Available mounts: {}. Run `rvaultwiki-cli --vault <primary.vault> mounts` for details.",
                available.join(", ")
            )
        };
        CliError::with_hint(format!("No mounted shared vault matches \"{sel}\"."), hint)
    })
}

fn resolve_mount_file_path(
    primary_path: &Path,
    mounts_dir_override: Option<&Path>,
    shared_vault_id: &str,
) -> (PathBuf, Vec<PathBuf>) {
    let filename = format!("{shared_vault_id}.vault");
    if let Some(dir) = mounts_dir_override {
        let p = dir.join(&filename);
        return (p.clone(), vec![p]);
    }
    let base_dir = primary_path.parent().unwrap_or_else(|| Path::new("."));
    let sibling_mounts = base_dir.join("mounts").join(&filename);
    if sibling_mounts.exists() {
        return (sibling_mounts.clone(), vec![sibling_mounts]);
    }
    if let Some(parent) = base_dir.parent() {
        let app_mounts = parent.join("mounts").join(&filename);
        if app_mounts.exists() {
            return (app_mounts.clone(), vec![sibling_mounts, app_mounts]);
        }
        return (sibling_mounts.clone(), vec![sibling_mounts, app_mounts]);
    }
    (sibling_mounts.clone(), vec![sibling_mounts])
}

struct VaultArgs {
    key_file: Option<PathBuf>,
    mount: Option<String>,
    mounts_dir: Option<PathBuf>,
}

async fn open_target_vault(args: &VaultArgs, primary_path: &Path) -> Result<TargetVault, CliError> {
    let Some(ref selector) = args.mount else {
        let vault = open_vault(primary_path, args.key_file.as_deref())?;
        return Ok(TargetVault {
            vault,
            _mount_lock: None,
            mount_ctx: None,
        });
    };

    let primary = open_vault(primary_path, args.key_file.as_deref())?;
    let mounts = primary.list_mounts();
    let mount = resolve_mount_record(&mounts, selector)?.clone();
    drop(primary);

    let raw_key = crypto::unb64(&mount.data_key_b64)
        .ok()
        .filter(|k| k.len() == 32)
        .map(Zeroizing::new)
        .ok_or_else(|| CliError::msg("Stored mount key in primary vault is invalid."))?;

    let (mount_path, searched) = resolve_mount_file_path(
        primary_path,
        args.mounts_dir.as_deref(),
        &mount.shared_vault_id,
    );
    let mount_lock = keyfile::VaultLock::acquire(&mount_path).map_err(CliError::msg)?;

    let sync_cfg = match (
        mount.sync_server_url.as_deref(),
        mount.sync_token.as_deref(),
    ) {
        (Some(url), Some(tok)) if !url.trim().is_empty() && !tok.trim().is_empty() => {
            Some(SyncConfig {
                server_url: url.trim().trim_end_matches('/').to_string(),
                token: tok.trim().to_string(),
            })
        }
        _ => None,
    };

    let vault = if mount_path.exists() {
        let mut v = Vault::open_with_key(&mount_path, &raw_key)
            .map_err(|e| CliError::msg(e.to_string()))?;
        if let Some(cfg) = sync_cfg {
            let _ = v.set_sync_config(&cfg);
        }
        v
    } else if let Some(cfg) = sync_cfg {
        if let Some(parent) = mount_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| CliError::msg(format!("failed to create mounts dir: {e}")))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let (v, _report) =
            sync::join_vault_with_key(&mount_path, &mount.shared_vault_id, &raw_key, &cfg)
                .await
                .map_err(|e| CliError::msg(e.to_string()))?;
        v
    } else {
        let paths: Vec<String> = searched.iter().map(|p| p.display().to_string()).collect();
        return Err(CliError::with_hint(
            format!(
                "Mounted vault file for \"{}\" was not found (checked: {}).",
                mount.display_name,
                paths.join(", ")
            ),
            "Pass --mounts-dir <dir> (or RVAULTWIKI_MOUNTS_DIR) pointing to the folder containing <vault_id>.vault.",
        ));
    };

    Ok(TargetVault {
        vault,
        _mount_lock: Some(mount_lock),
        mount_ctx: Some(MountContext {
            primary_path: primary_path.to_path_buf(),
            primary_key_file: args.key_file.clone(),
            mount_id: mount.id,
        }),
    })
}

fn handle_cli_access_end(target: TargetVault, end: AccessEnd) -> CliError {
    let path_str = target.vault.path().display().to_string();
    let mount_ctx = target.mount_ctx;
    match membership::wipe_vault_if_member(target.vault, end) {
        Ok(None) => {
            if let Some(ctx) = mount_ctx {
                if let Ok(mut primary) =
                    open_vault(&ctx.primary_path, ctx.primary_key_file.as_deref())
                {
                    let _ = primary.delete_mount(&ctx.mount_id);
                }
            }
            let data = serde_json::json!({
                "wiped": true,
                "reason": end.as_str(),
                "path": path_str,
            });
            CliError {
                message: format!(
                    "Access ended ({}): local member vault copy at {} was removed from this device.",
                    end.as_str(),
                    path_str
                ),
                hint: None,
                exit_code: 1,
                conflict_data: Some(Box::new(data)),
            }
        }
        Ok(Some(_kept)) => {
            let data = serde_json::json!({
                "wiped": false,
                "reason": end.as_str(),
                "path": path_str,
            });
            CliError {
                message: format!(
                    "Access ended ({}): local copy at {} was kept because this device is the owner or its role is unknown.",
                    end.as_str(),
                    path_str
                ),
                hint: None,
                exit_code: 1,
                conflict_data: Some(Box::new(data)),
            }
        }
        Err(e) => CliError::msg(format!(
            "Access ended ({}), but could not remove local member copy: {e}",
            end.as_str()
        )),
    }
}

/// Sync `target.vault` with `client`, learning role from `GET /status` when
/// unknown and applying the member-only wipe rule on `token_revoked` / `vault_wiped`.
async fn sync_with_revocation(
    mut target: TargetVault,
    client: &SyncClient,
) -> Result<(TargetVault, sync::SyncReport), CliError> {
    let vid = target.vault.vault_id().to_string();
    if target
        .vault
        .membership()
        .ok()
        .and_then(|m| m.role)
        .is_none()
    {
        match client.vault_status(&vid).await {
            Ok(StatusCheck::Active(s)) => {
                let _ = membership::apply_vault_status(&mut target.vault, &s);
            }
            Ok(StatusCheck::Ended(end)) => {
                return Err(handle_cli_access_end(target, end));
            }
            Ok(StatusCheck::Unsupported) | Err(_) => {}
        }
    }
    match sync::sync_vault(&mut target.vault, client).await {
        Ok(report) => Ok((target, report)),
        Err(e) => {
            if let Some(end) = membership::access_end_of(&e) {
                return Err(handle_cli_access_end(target, end));
            }
            Err(CliError::msg(e.to_string()))
        }
    }
}

fn parse_secret_kind(s: &str) -> Result<SecretKind, CliError> {
    match s.trim().to_ascii_lowercase().as_str() {
        "password" | "pass" => Ok(SecretKind::Password),
        "api-key" | "api_key" | "apikey" => Ok(SecretKind::ApiKey),
        "token" | "bearer" | "bearer-token" | "bearer_token" => Ok(SecretKind::BearerToken),
        "private-key" | "private_key" | "privatekey" => Ok(SecretKind::PrivateKey),
        "connection-string" | "connection_string" | "conn" => Ok(SecretKind::ConnectionString),
        "generic" | "secret" | "generic-secret" | "generic_secret" => Ok(SecretKind::GenericSecret),
        _ => Err(CliError::with_hint(
            format!("Invalid secret kind \"{s}\"."),
            "Valid kinds: password, api-key, token, private-key, connection-string, generic",
        )),
    }
}

fn require_pin_key_id(pin: Option<&str>, example: &str) -> Result<String, CliError> {
    pin.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            CliError::with_hint(
                "Missing pinned recipient key fingerprint (--pin-key-id or RVAULTWIKI_PIN_KEY_ID).",
                example,
            )
        })
}

fn read_secret_from_stdin_or_tty(
    prompt: &str,
    empty_hint: &str,
) -> Result<Zeroizing<String>, CliError> {
    let mut buf = Zeroizing::new(String::new());
    if io::stdin().is_terminal() {
        let val = rpassword::prompt_password(prompt)
            .map_err(|e| CliError::msg(format!("failed to read secret input: {e}")))?;
        *buf = val;
    } else {
        io::stdin()
            .read_to_string(&mut buf)
            .map_err(|e| CliError::msg(format!("failed to read secret from stdin: {e}")))?;
        if buf.ends_with('\n') {
            buf.pop();
            if buf.ends_with('\r') {
                buf.pop();
            }
        }
    }
    if buf.is_empty() {
        return Err(CliError::with_hint(
            "Secret value must not be empty.",
            empty_hint,
        ));
    }
    Ok(buf)
}

fn write_private_key_file(path: &Path, contents: &[u8]) -> Result<(), CliError> {
    use std::io::Write as _;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path).map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists {
            CliError::with_hint(
                format!(
                    "Refusing to overwrite existing private key file: {}",
                    path.display()
                ),
                "Choose a new --out-private-key path or remove the existing file manually.",
            )
        } else {
            CliError::msg(format!("failed to create {}: {e}", path.display()))
        }
    })?;
    file.write_all(contents)
        .map_err(|e| CliError::msg(format!("failed to write {}: {e}", path.display())))?;
    file.sync_all()
        .map_err(|e| CliError::msg(format!("failed to sync {}: {e}", path.display())))?;
    Ok(())
}

fn parse_status(s: &str) -> Result<OutlineStatus, CliError> {
    OutlineStatus::parse(s).ok_or_else(|| {
        CliError::with_hint(
            format!("Invalid status \"{s}\"."),
            "Valid statuses: open, decided, done, blocked, info",
        )
    })
}

fn parse_links(raw: &[String]) -> Result<Vec<OutlineLink>, CliError> {
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let Some((label, target)) = item.split_once('=') else {
            return Err(CliError::with_hint(
                format!("Invalid --link \"{item}\"."),
                "Use --link label=target, e.g.: --link \"Docs=https://example.com\"",
            ));
        };
        let label = label.trim();
        let target = target.trim();
        if label.is_empty() || target.is_empty() {
            return Err(CliError::with_hint(
                format!("Invalid --link \"{item}\": both label and target must be non-empty."),
                "Use --link label=target",
            ));
        }
        out.push(OutlineLink {
            label: label.to_string(),
            target: target.to_string(),
        });
    }
    Ok(out)
}

fn format_tree_nodes(
    nodes: &[OutlineTreeNode],
    depth: usize,
    max_depth: Option<usize>,
    out: &mut String,
) {
    let indent = "  ".repeat(depth);
    for tn in nodes {
        let n = &tn.node;
        out.push_str(&format!(
            "{indent}- [{}] {}  (id: {}, rev: {})\n",
            n.status, n.text, n.id, n.head_rev
        ));
        for l in &n.links {
            out.push_str(&format!("{indent}    link: {} -> {}\n", l.label, l.target));
        }
        if max_depth.is_none_or(|m| depth < m) {
            format_tree_nodes(&tn.children, depth + 1, max_depth, out);
        }
    }
}

fn prune_tree_depth(
    nodes: Vec<OutlineTreeNode>,
    depth: usize,
    max_depth: Option<usize>,
) -> Vec<OutlineTreeNode> {
    nodes
        .into_iter()
        .map(|mut tn| {
            if max_depth.is_some_and(|m| depth >= m) {
                tn.children.clear();
            } else {
                tn.children = prune_tree_depth(tn.children, depth + 1, max_depth);
            }
            tn
        })
        .collect()
}

fn find_subtree(nodes: &[OutlineTreeNode], target_id: &str) -> Option<OutlineTreeNode> {
    for tn in nodes {
        if tn.node.id == target_id {
            return Some(tn.clone());
        }
        if let Some(found) = find_subtree(&tn.children, target_id) {
            return Some(found);
        }
    }
    None
}

fn format_rev_line(r: &rvaultwiki_core::OutlineRev) -> String {
    let ts = format_utc(r.timestamp);
    let detail = match r.op {
        OutlineOp::Edit | OutlineOp::Conflict => {
            if let (Some(prev), Some(next)) = (&r.prev_text, &r.new_text) {
                word_diff(prev, next)
            } else if let (Some(prev), Some(next)) = (r.prev_status, r.new_status) {
                format!("status {prev} -> {next}")
            } else if let Some(next_p) = &r.new_parent_id {
                format!("moved under {next_p}")
            } else {
                String::new()
            }
        }
        OutlineOp::Create | OutlineOp::Restore => r.new_text.clone().unwrap_or_default(),
        OutlineOp::Status => format!(
            "{} -> {}",
            r.prev_status.map(|s| s.as_str()).unwrap_or("?"),
            r.new_status.map(|s| s.as_str()).unwrap_or("?")
        ),
        OutlineOp::Move => format!("parent -> {}", r.new_parent_id.as_deref().unwrap_or("root")),
        OutlineOp::Delete => r.prev_text.clone().unwrap_or_default(),
        OutlineOp::Archive => r.new_text.clone().unwrap_or_default(),
        OutlineOp::SecretAdd | OutlineOp::SecretRemove => {
            r.secret_label.clone().unwrap_or_default()
        }
    };
    format!(
        "{ts} UTC  [{}]  {}  {}  {}  {detail}",
        r.op, r.author, r.node_id, r.id
    )
}

fn handle_mutation_outcome(json: bool, outcome: OutlineMutationOutcome) -> Result<(), CliError> {
    match outcome {
        OutlineMutationOutcome::Saved {
            node,
            rev,
            warnings,
        } => {
            let human = format!(
                "saved {} (rev: {}, status: {})\n{}",
                node.id, rev.id, node.status, node.text
            );
            let payload = serde_json::json!({
                "outcome": "saved",
                "node": node,
                "rev": rev,
            });
            emit_ok(json, &payload, &warnings, &human);
            Ok(())
        }
        OutlineMutationOutcome::NoOp { node } => {
            let human = format!("no-op {} (rev: {} unchanged)", node.id, node.head_rev);
            let payload = serde_json::json!({
                "outcome": "no_op",
                "node": node,
            });
            emit_ok(json, &payload, &[], &human);
            Ok(())
        }
        OutlineMutationOutcome::Conflict {
            current,
            conflict_rev,
        } => {
            let data = serde_json::json!({
                "outcome": "conflict",
                "current": current,
                "conflict_rev": conflict_rev,
            });
            Err(CliError {
                message: format!(
                    "revision conflict on {}: current head_rev is {} (your edit was saved as conflict rev {})",
                    current.id, current.head_rev, conflict_rev.id
                ),
                hint: Some(format!(
                    "Re-read the node and retry with --expect-rev {}",
                    current.head_rev
                )),
                exit_code: 2,
                conflict_data: Some(Box::new(data)),
            })
        }
    }
}

fn random_password() -> Zeroizing<String> {
    let mut bytes = [0u8; 24];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let mut hex = Zeroizing::new(String::with_capacity(48));
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

async fn run(cli: Cli) -> Result<(), CliError> {
    let vault_path = require_vault_path(&cli)?.to_path_buf();
    let _lock = keyfile::VaultLock::acquire(&vault_path).map_err(CliError::msg)?;
    let vargs = VaultArgs {
        key_file: cli.key_file,
        mount: cli.mount,
        mounts_dir: cli.mounts_dir,
    };
    let json = cli.json;

    match cli.command {
        Command::Init {
            name,
            write_key_file,
            password_stdin,
        } => {
            if vargs.mount.is_some() {
                return Err(CliError::msg("`init` cannot be used with --mount."));
            }
            let target_key_file = write_key_file.as_deref().or(vargs.key_file.as_deref());
            let password = if password_stdin {
                read_secret_from_stdin_or_tty(
                    "New vault password: ",
                    "Pipe the vault password on stdin, e.g.: printf '%s\\n' \"$PASS\" | rvaultwiki-cli --vault team.vault --key-file team.key init --name \"Team Hub\" --password-stdin",
                )?
            } else if io::stdin().is_terminal() && target_key_file.is_none() {
                Zeroizing::new(
                    rpassword::prompt_password("New vault password: ")
                        .map_err(|e| CliError::msg(format!("failed to read password: {e}")))?,
                )
            } else if target_key_file.is_some() {
                random_password()
            } else {
                return Err(CliError::with_hint(
                    "Non-interactive `init` requires --key-file, --write-key-file, or --password-stdin.",
                    "Example: rvaultwiki-cli --vault team.vault --key-file team.key init --name \"Team Hub\"",
                ));
            };
            let mut vault = Vault::create(&vault_path, &name, &password)
                .map_err(|e| CliError::msg(e.to_string()))?;
            vault
                .enable_outlines()
                .map_err(|e| CliError::msg(e.to_string()))?;
            if let Some(kf) = target_key_file {
                let key = vault.export_data_key();
                keyfile::write_key_file(kf, &key).map_err(CliError::msg)?;
            }
            let data = serde_json::json!({
                "vault_id": vault.vault_id(),
                "path": vault_path.display().to_string(),
                "name": vault.meta().vault_name,
                "outline_version": vault.meta().outline_version,
                "key_file": target_key_file.map(|p| p.display().to_string()),
            });
            let human = format!(
                "created vault \"{}\"\nvault_id: {}\npath: {}",
                vault.meta().vault_name,
                vault.vault_id(),
                vault_path.display()
            );
            emit_ok(json, &data, &[], &human);
            Ok(())
        }

        Command::Connect {
            server,
            invite,
            no_sync,
        } => {
            if !invite && server.is_none() {
                return Err(CliError::with_hint(
                    "Specify either --server <url> or --invite.",
                    "Examples:\n  printf '%s\\n' \"$TOKEN\" | rvaultwiki-cli --vault team.vault --key-file team.key connect --server https://sync.example.com\n  printf '%s\\n%s\\n' \"$INVITE\" \"$PASS\" | rvaultwiki-cli --vault team.vault connect --invite",
                ));
            }
            let mut target = if invite {
                let (invite_code, password) = if io::stdin().is_terminal() {
                    let code = Zeroizing::new(
                        rpassword::prompt_password("Sync invite code (rvault-invite:v1:...): ")
                            .map_err(|e| CliError::msg(format!("failed to read invite: {e}")))?,
                    );
                    let pw = Zeroizing::new(
                        rpassword::prompt_password("Vault master password: ")
                            .map_err(|e| CliError::msg(format!("failed to read password: {e}")))?,
                    );
                    (code, pw)
                } else {
                    let mut stdin_buf = Zeroizing::new(String::new());
                    io::stdin()
                        .read_to_string(&mut stdin_buf)
                        .map_err(|e| CliError::msg(format!("failed to read stdin: {e}")))?;
                    let mut lines = stdin_buf.lines().map(str::trim).filter(|l| !l.is_empty());
                    let code = lines.next().ok_or_else(|| {
                        CliError::with_hint(
                            "No invite code received on stdin.",
                            "Pipe rvault-invite:v1:... on line 1 and the vault password on line 2.",
                        )
                    })?;
                    let pw = lines.next().ok_or_else(|| {
                        CliError::with_hint(
                            "No vault password provided on line 2 of stdin.",
                            "Example: printf '%s\\n%s\\n' \"$ADMIN_INVITE\" \"$PASS\" | rvaultwiki-cli --vault team.vault connect --invite",
                        )
                    })?;
                    (
                        Zeroizing::new(code.to_string()),
                        Zeroizing::new(pw.to_string()),
                    )
                };
                let parsed =
                    parse_sync_invite(&invite_code).map_err(|e| CliError::msg(e.to_string()))?;
                let mut t = if vargs.mount.is_some() {
                    open_target_vault(&vargs, &vault_path).await?
                } else if let Some(kf) = vargs.key_file.as_deref() {
                    let key = keyfile::read_key_file(kf).map_err(CliError::msg)?;
                    let v = Vault::open_with_key(&vault_path, &key)
                        .map_err(|e| CliError::msg(e.to_string()))?;
                    TargetVault {
                        vault: v,
                        _mount_lock: None,
                        mount_ctx: None,
                    }
                } else {
                    let v = Vault::open(&vault_path, &password)
                        .map_err(|e| CliError::msg(e.to_string()))?;
                    TargetVault {
                        vault: v,
                        _mount_lock: None,
                        mount_ctx: None,
                    }
                };
                t.vault
                    .adopt_sync_invite(&parsed, &password)
                    .map_err(|e| CliError::msg(e.to_string()))?;
                t
            } else {
                let server_url = server
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .trim_end_matches('/')
                    .to_string();
                sync::validate_server_url(&server_url).map_err(|e| CliError::msg(e.to_string()))?;
                let token = read_secret_from_stdin_or_tty(
                    "Sync bearer token: ",
                    "Pipe the sync token on stdin, e.g.: printf '%s\\n' \"$TOKEN\" | rvaultwiki-cli --vault team.vault --key-file team.key connect --server https://sync.example.com",
                )?;
                let mut t = open_target_vault(&vargs, &vault_path).await?;
                t.vault
                    .set_sync_config(&SyncConfig {
                        server_url,
                        token: token.to_string(),
                    })
                    .map_err(|e| CliError::msg(e.to_string()))?;
                t
            };

            let cfg = target
                .vault
                .sync_config()
                .map_err(|e| CliError::msg(e.to_string()))?
                .ok_or_else(|| CliError::msg("sync configuration was not saved"))?;
            let vault_id = target.vault.vault_id().to_string();
            let mut report_out: Option<sync::SyncReport> = None;
            if !no_sync {
                let client =
                    SyncClient::from_config(&cfg).map_err(|e| CliError::msg(e.to_string()))?;
                let (t_after, r) = sync_with_revocation(target, &client).await?;
                target = t_after;
                report_out = Some(r);
            }
            let _ = target;
            let data = serde_json::json!({
                "vault_id": vault_id,
                "server_url": cfg.server_url,
                "synced": report_out.is_some(),
                "report": report_out,
            });
            let human = match &report_out {
                Some(r) => format!(
                    "connected vault {} to {}\nsynced (pushed: {}, pulled: {}, applied: {}, conflicts: {})",
                    vault_id, cfg.server_url, r.pushed, r.pulled, r.applied, r.conflicts
                ),
                None => format!(
                    "connected vault {} to {} (initial sync skipped)",
                    vault_id, cfg.server_url
                ),
            };
            emit_ok(json, &data, &[], &human);
            Ok(())
        }

        Command::ExportKey {
            out,
            yes,
            force,
            password_stdin,
        } => {
            if !yes {
                if io::stdin().is_terminal() {
                    eprint!(
                        "Export raw 32-byte vault key to {}? Type 'yes' to confirm: ",
                        out.display()
                    );
                    let mut answer = String::new();
                    io::stdin()
                        .read_line(&mut answer)
                        .map_err(|e| CliError::msg(format!("failed to read confirmation: {e}")))?;
                    if answer.trim() != "yes" {
                        return Err(CliError::msg("Aborted: key export was not confirmed."));
                    }
                } else {
                    return Err(CliError::with_hint(
                        "Refusing to export raw key material without --yes in non-interactive mode.",
                        "Example: printf '%s\\n' \"$PASS\" | rvaultwiki-cli --vault team.vault export-key --out team.key --yes --password-stdin",
                    ));
                }
            }
            let target = if vargs.mount.is_some() {
                open_target_vault(&vargs, &vault_path).await?
            } else if password_stdin {
                let pw = read_secret_from_stdin_or_tty(
                    "Vault password: ",
                    "Pipe the vault password on stdin with --password-stdin.",
                )?;
                let v = Vault::open(&vault_path, &pw).map_err(|e| CliError::msg(e.to_string()))?;
                TargetVault {
                    vault: v,
                    _mount_lock: None,
                    mount_ctx: None,
                }
            } else {
                open_target_vault(&vargs, &vault_path).await?
            };
            if target.vault.is_member_vault() {
                return Err(CliError::msg(
                    "This is a shared vault you joined as a member. Exporting its key file is not allowed.",
                ));
            }
            let key = target.vault.export_data_key();
            keyfile::write_key_file_checked(&out, &key, force).map_err(CliError::msg)?;
            let data = serde_json::json!({
                "vault_id": target.vault.vault_id(),
                "path": out.display().to_string(),
                "mode": "0600",
            });
            let human = format!(
                "exported vault key (mode 0600)\nvault_id: {}\npath: {}",
                target.vault.vault_id(),
                out.display()
            );
            emit_ok(json, &data, &[], &human);
            Ok(())
        }

        Command::Mounts => {
            if vargs.mount.is_some() {
                return Err(CliError::msg("`mounts` cannot be used with --mount."));
            }
            let primary = open_vault(&vault_path, vargs.key_file.as_deref())?;
            let mounts = primary.list_mounts();
            let items: Vec<serde_json::Value> = mounts
                .iter()
                .map(|m| {
                    let (local_path, _) = resolve_mount_file_path(
                        &vault_path,
                        vargs.mounts_dir.as_deref(),
                        &m.shared_vault_id,
                    );
                    let has_sync = m
                        .sync_server_url
                        .as_deref()
                        .is_some_and(|u| !u.trim().is_empty())
                        && m.sync_token
                            .as_deref()
                            .is_some_and(|t| !t.trim().is_empty());
                    serde_json::json!({
                        "id": m.id,
                        "shared_vault_id": m.shared_vault_id,
                        "display_name": m.display_name,
                        "link_prefix": m.link_prefix,
                        "has_sync": has_sync,
                        "local_path": local_path.display().to_string(),
                        "exists": local_path.exists(),
                    })
                })
                .collect();
            let human = if items.is_empty() {
                "no mounted shared vaults".to_string()
            } else {
                mounts
                    .iter()
                    .map(|m| {
                        let (local_path, _) = resolve_mount_file_path(
                            &vault_path,
                            vargs.mounts_dir.as_deref(),
                            &m.shared_vault_id,
                        );
                        let state = if local_path.exists() {
                            "ready"
                        } else if m
                            .sync_server_url
                            .as_deref()
                            .is_some_and(|u| !u.trim().is_empty())
                        {
                            "remote"
                        } else {
                            "missing"
                        };
                        format!(
                            "{}  [[{}:...]]  {}  ({})  {}",
                            m.display_name,
                            m.link_prefix,
                            m.shared_vault_id,
                            state,
                            local_path.display()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            emit_ok(json, &items, &[], &human);
            Ok(())
        }

        Command::Join { server, label } => {
            if vargs.mount.is_some() {
                return Err(CliError::msg("`join` cannot be used with --mount."));
            }
            let mut stdin_buf = Zeroizing::new(String::new());
            if io::stdin().is_terminal() {
                return Err(CliError::with_hint(
                    "Pipe the `rvault-join:v1:...` invite code to stdin.",
                    "Example: printf '%s\\n' \"$INVITE\" | rvaultwiki-cli --vault team.vault --key-file team.key join --server https://sync.example.com",
                ));
            }
            io::stdin()
                .read_to_string(&mut stdin_buf)
                .map_err(|e| CliError::msg(format!("failed to read invite from stdin: {e}")))?;
            let mut lines = stdin_buf.lines().map(str::trim).filter(|l| !l.is_empty());
            let invite_code = lines.next().ok_or_else(|| {
                CliError::with_hint(
                    "No invite code received on stdin.",
                    "Pipe a `rvault-join:v1:...` code on the first line of stdin.",
                )
            })?;
            let password = match lines.next() {
                Some(pw) => Zeroizing::new(pw.to_string()),
                None => {
                    return Err(CliError::with_hint(
                        "No vault password provided on line 2 of stdin.",
                        "Pipe invite on line 1 and vault password on line 2: printf '%s\\n%s\\n' \"$INVITE\" \"$PASS\" | rvaultwiki-cli --vault team.vault --key-file team.key join --server https://sync.example.com",
                    ));
                }
            };
            let redeemed = membership::redeem_member_invite(&server, invite_code, label.as_deref())
                .await
                .map_err(|e| CliError::msg(e.to_string()))?;
            let cfg = SyncConfig {
                server_url: server,
                token: redeemed.token,
            };
            let (mut vault, report) =
                sync::join_vault(&vault_path, &redeemed.vault_id, &password, &cfg)
                    .await
                    .map_err(|e| CliError::msg(e.to_string()))?;
            vault
                .set_membership(&Membership {
                    role: SyncRole::parse(&redeemed.role).or(Some(SyncRole::Member)),
                    token_id: if redeemed.token_id.is_empty() {
                        None
                    } else {
                        Some(redeemed.token_id)
                    },
                    joined_by_invite: true,
                })
                .map_err(|e| CliError::msg(e.to_string()))?;
            if let Some(kf) = vargs.key_file.as_deref() {
                let key = vault.export_data_key();
                keyfile::write_key_file(kf, &key).map_err(CliError::msg)?;
            }
            let data = serde_json::json!({
                "vault_id": vault.vault_id(),
                "path": vault_path.display().to_string(),
                "pulled": report.pulled,
                "applied": report.applied,
            });
            let human = format!(
                "joined vault {}\npulled: {}, applied: {}",
                vault.vault_id(),
                report.pulled,
                report.applied
            );
            emit_ok(json, &data, &[], &human);
            Ok(())
        }

        Command::Sync => {
            let target = open_target_vault(&vargs, &vault_path).await?;
            let cfg = target
                .vault
                .sync_config()
                .map_err(|e| CliError::msg(e.to_string()))?
                .ok_or_else(|| {
                    CliError::with_hint(
                        "Sync is not configured for this vault.",
                        "Connect it first with: printf '%s\\n' \"$TOKEN\" | rvaultwiki-cli --vault <path> --key-file <key> connect --server <url>",
                    )
                })?;
            let client = SyncClient::from_config(&cfg).map_err(|e| CliError::msg(e.to_string()))?;
            let (_target, report) = sync_with_revocation(target, &client).await?;
            let human = format!(
                "synced (pushed: {}, pulled: {}, applied: {}, conflicts: {})",
                report.pushed, report.pulled, report.applied, report.conflicts
            );
            emit_ok(json, &report, &[], &human);
            Ok(())
        }

        Command::List {
            outline,
            status,
            include_deleted,
        } => {
            let target = open_target_vault(&vargs, &vault_path).await?;
            let vault = &target.vault;
            let status_filter = match status.as_deref() {
                Some(s) => Some(parse_status(s)?),
                None => None,
            };
            let mut nodes: Vec<_> = vault
                .outline_nodes()
                .filter(|n| include_deleted || !n.deleted)
                .filter(|n| outline.as_deref().is_none_or(|oid| n.outline_id == oid))
                .filter(|n| status_filter.is_none_or(|st| n.status == st))
                .cloned()
                .collect();
            nodes.sort_by(|a, b| {
                a.outline_id
                    .cmp(&b.outline_id)
                    .then_with(|| rvaultwiki_core::outline::cmp_outline_siblings(a, b))
            });
            let human = if nodes.is_empty() {
                "no outline nodes found".to_string()
            } else {
                nodes
                    .iter()
                    .map(|n| {
                        let del = if n.deleted { " [deleted]" } else { "" };
                        format!(
                            "{}  [{}]{}  {}  (rev: {})",
                            n.id, n.status, del, n.text, n.head_rev
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            emit_ok(json, &nodes, &[], &human);
            Ok(())
        }

        Command::Read { node, depth } => {
            let target = open_target_vault(&vargs, &vault_path).await?;
            let vault = &target.vault;
            let mut tree = vault.outline_tree(None, false);
            if let Some(target) = node.as_deref() {
                let found = find_subtree(&tree.roots, target)
                    .or_else(|| find_subtree(&tree.recovered, target))
                    .ok_or_else(|| CliError::msg(format!("outline node not found: {target}")))?;
                tree.roots = prune_tree_depth(vec![found], 0, depth);
                tree.recovered.clear();
            } else {
                tree.roots = prune_tree_depth(tree.roots, 0, depth);
                tree.recovered = prune_tree_depth(tree.recovered, 0, depth);
            }
            let mut human = String::new();
            format_tree_nodes(&tree.roots, 0, depth, &mut human);
            if !tree.recovered.is_empty() {
                human.push_str("\nRecovered (orphans / cycle members):\n");
                format_tree_nodes(&tree.recovered, 0, depth, &mut human);
            }
            if human.is_empty() {
                human.push_str("(empty)");
            }
            emit_ok(json, &tree, &[], human.trim_end());
            Ok(())
        }

        Command::Add {
            parent,
            text,
            status,
            author,
            links,
            before,
            after,
            attach_secret,
            secret_label,
            pin_key_id,
            secret_kind,
            secret_username,
            secret_url,
            secret_notes,
        } => {
            let mut target = open_target_vault(&vargs, &vault_path).await?;
            let vault = &mut target.vault;
            let st = parse_status(&status)?;
            let parsed_links = parse_links(&links)?;
            if attach_secret {
                let label = secret_label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CliError::with_hint(
                            "Missing --secret-label with --attach-secret.",
                            "Example: printf '%s\\n' \"$SECRET\" | rvaultwiki-cli --vault team.vault --key-file team.key add --text \"New VM\" --attach-secret --secret-label \"Root password\" --pin-key-id <sha256-hex>",
                        )
                    })?;
                let pinned = require_pin_key_id(
                    pin_key_id.as_deref(),
                    "Example: printf '%s\\n' \"$SECRET\" | rvaultwiki-cli --vault team.vault --key-file team.key add --text \"New VM\" --attach-secret --secret-label \"Root password\" --pin-key-id <sha256-hex>",
                )?;
                let kind = parse_secret_kind(&secret_kind)?;
                let value = read_secret_from_stdin_or_tty(
                    "Secret value: ",
                    "Pipe the secret value on stdin, e.g.: printf '%s\\n' \"$SECRET\" | rvaultwiki-cli ...",
                )?;
                let payload = SealedSecretPayload {
                    value,
                    kind,
                    username: secret_username,
                    url: secret_url,
                    notes: secret_notes.unwrap_or_default(),
                };
                let (outcome, dep) = vault
                    .add_outline_node_with_secret(
                        parent.as_deref(),
                        &text,
                        st,
                        &author,
                        parsed_links,
                        before.as_deref(),
                        after.as_deref(),
                        label,
                        &pinned,
                        &payload,
                    )
                    .map_err(|e| CliError::msg(e.to_string()))?;
                let warnings = match &outcome {
                    OutlineMutationOutcome::Saved { warnings, .. } => warnings.clone(),
                    _ => Vec::new(),
                };
                let human = format!(
                    "saved {} (rev: {}, status: {}, secret_id: {})\n{}",
                    dep.node.id, dep.rev.id, dep.node.status, dep.secret_id, dep.node.text
                );
                let data = serde_json::json!({
                    "outcome": "saved",
                    "node": dep.node,
                    "rev": dep.rev,
                    "secret_id": dep.secret_id,
                    "reference": dep.reference,
                });
                emit_ok(json, &data, &warnings, &human);
                Ok(())
            } else {
                let outcome = vault
                    .add_outline_node(
                        parent.as_deref(),
                        &text,
                        st,
                        &author,
                        parsed_links,
                        before.as_deref(),
                        after.as_deref(),
                    )
                    .map_err(|e| CliError::msg(e.to_string()))?;
                handle_mutation_outcome(json, outcome)
            }
        }

        Command::Edit {
            id,
            text,
            expect_rev,
            author,
            links,
            clear_links,
            attach_secret,
            secret_label,
            pin_key_id,
            secret_kind,
            secret_username,
            secret_url,
            secret_notes,
        } => {
            let mut target = open_target_vault(&vargs, &vault_path).await?;
            let vault = &mut target.vault;
            if attach_secret {
                let label = secret_label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CliError::with_hint(
                            "Missing --secret-label with --attach-secret.",
                            "Example: printf '%s\\n' \"$SECRET\" | rvaultwiki-cli --vault team.vault --key-file team.key edit node_123 --text \"Updated\" --expect-rev rev_456 --attach-secret --secret-label \"DB password\" --pin-key-id <sha256-hex>",
                        )
                    })?;
                let pinned = require_pin_key_id(
                    pin_key_id.as_deref(),
                    "Example: printf '%s\\n' \"$SECRET\" | rvaultwiki-cli --vault team.vault --key-file team.key edit node_123 --text \"Updated\" --expect-rev rev_456 --attach-secret --secret-label \"DB password\" --pin-key-id <sha256-hex>",
                )?;
                let kind = parse_secret_kind(&secret_kind)?;
                let value = read_secret_from_stdin_or_tty(
                    "Secret value: ",
                    "Pipe the secret value on stdin, e.g.: printf '%s\\n' \"$SECRET\" | rvaultwiki-cli ...",
                )?;
                let payload = SealedSecretPayload {
                    value,
                    kind,
                    username: secret_username,
                    url: secret_url,
                    notes: secret_notes.unwrap_or_default(),
                };
                if !links.is_empty() || clear_links {
                    return Err(CliError::with_hint(
                        "--link and --clear-links cannot be combined with --attach-secret.",
                        "Change the links in a separate edit command.",
                    ));
                }
                let text = text.as_deref().ok_or_else(|| {
                    CliError::with_hint(
                        "Missing --text with --attach-secret.",
                        "Example: printf '%s\\n' \"$SECRET\" | rvaultwiki-cli --vault team.vault --key-file team.key edit node_123 --text \"Updated\" --expect-rev rev_456 --attach-secret --secret-label \"DB password\" --pin-key-id <sha256-hex>",
                    )
                })?;
                let (outcome, dep) = vault
                    .edit_outline_node_with_secret(
                        &id,
                        text,
                        &author,
                        Some(&expect_rev),
                        label,
                        &pinned,
                        &payload,
                    )
                    .map_err(|e| CliError::msg(e.to_string()))?;
                match (outcome, dep) {
                    (OutlineMutationOutcome::Saved { warnings, .. }, Some(dep)) => {
                        let human = format!(
                            "saved {} (rev: {}, status: {}, secret_id: {})\n{}",
                            dep.node.id, dep.rev.id, dep.node.status, dep.secret_id, dep.node.text
                        );
                        let data = serde_json::json!({
                            "outcome": "saved",
                            "node": dep.node,
                            "rev": dep.rev,
                            "secret_id": dep.secret_id,
                            "reference": dep.reference,
                        });
                        emit_ok(json, &data, &warnings, &human);
                        Ok(())
                    }
                    (other, _) => handle_mutation_outcome(json, other),
                }
            } else if !links.is_empty() || clear_links {
                let added = parse_links(&links)?;
                let mut next_links = if clear_links {
                    Vec::new()
                } else {
                    vault
                        .outline_node(&id)
                        .map(|n| n.links.clone())
                        .unwrap_or_default()
                };
                next_links.extend(added);
                let outcome = vault
                    .set_outline_links(&id, text.as_deref(), next_links, &author, Some(&expect_rev))
                    .map_err(|e| CliError::msg(e.to_string()))?;
                handle_mutation_outcome(json, outcome)
            } else {
                let text = text.as_deref().ok_or_else(|| {
                    CliError::with_hint(
                        "Nothing to change: pass --text, --link or --clear-links.",
                        "Example: rvaultwiki-cli --vault team.vault --key-file team.key edit node_123 --link \"Docs=https://example.com\" --expect-rev rev_456",
                    )
                })?;
                let outcome = vault
                    .edit_outline_node(&id, text, &author, Some(&expect_rev))
                    .map_err(|e| CliError::msg(e.to_string()))?;
                handle_mutation_outcome(json, outcome)
            }
        }

        Command::Move {
            id,
            parent,
            before,
            after,
            expect_rev,
            author,
        } => {
            let mut target = open_target_vault(&vargs, &vault_path).await?;
            let vault = &mut target.vault;
            let outcome = vault
                .move_outline_node(
                    &id,
                    &parent,
                    before.as_deref(),
                    after.as_deref(),
                    &author,
                    Some(&expect_rev),
                )
                .map_err(|e| CliError::msg(e.to_string()))?;
            handle_mutation_outcome(json, outcome)
        }

        Command::Status {
            id,
            status,
            expect_rev,
            author,
        } => {
            let mut target = open_target_vault(&vargs, &vault_path).await?;
            let vault = &mut target.vault;
            let st = parse_status(&status)?;
            let outcome = vault
                .set_outline_status(&id, st, &author, Some(&expect_rev))
                .map_err(|e| CliError::msg(e.to_string()))?;
            handle_mutation_outcome(json, outcome)
        }

        Command::ChangesSince {
            since,
            cursor,
            no_sync,
        } => {
            let mut target = open_target_vault(&vargs, &vault_path).await?;
            if !no_sync {
                if let Some(cfg) = target
                    .vault
                    .sync_config()
                    .map_err(|e| CliError::msg(e.to_string()))?
                {
                    let client =
                        SyncClient::from_config(&cfg).map_err(|e| CliError::msg(e.to_string()))?;
                    let (t_after, _) = sync_with_revocation(target, &client).await?;
                    target = t_after;
                }
            }
            let since_ms = match since.as_deref() {
                Some(s) => Some(time::parse_timestamp_ms(s).map_err(CliError::msg)?),
                None => None,
            };
            let res = target
                .vault
                .outline_changes_since(since_ms, cursor)
                .map_err(|e| CliError::msg(e.to_string()))?;
            let mut lines: Vec<String> = res.changes.iter().map(format_rev_line).collect();
            lines.push(format!("cursor: {}", res.cursor));
            emit_ok(json, &res, &[], &lines.join("\n"));
            Ok(())
        }

        Command::Editing { outline, no_sync } => {
            let mut target = open_target_vault(&vargs, &vault_path).await?;
            if !no_sync {
                if let Some(cfg) = target
                    .vault
                    .sync_config()
                    .map_err(|e| CliError::msg(e.to_string()))?
                {
                    let client =
                        SyncClient::from_config(&cfg).map_err(|e| CliError::msg(e.to_string()))?;
                    let (t_after, _) = sync_with_revocation(target, &client).await?;
                    target = t_after;
                }
            }
            let now = rvaultwiki_core::now_ms();
            let editing = target
                .vault
                .active_outline_editing(outline.as_deref(), now)
                .map_err(|e| CliError::msg(e.to_string()))?;
            let data = EditingList {
                now,
                editing: editing.iter().map(EditingEntry::from).collect(),
            };
            let mut lines: Vec<String> = data
                .editing
                .iter()
                .map(|m| {
                    format!(
                        "{}  {} ({})  editing until {}",
                        m.outline_id,
                        m.author,
                        m.device_id,
                        format_utc(m.editing_until)
                    )
                })
                .collect();
            if lines.is_empty() {
                lines.push("no outline is being edited".to_string());
            }
            emit_ok(json, &data, &[], &lines.join("\n"));
            Ok(())
        }

        Command::Timeline {
            node,
            outline,
            author,
            since,
            conflicts_only,
            limit,
            offset,
        } => {
            let target = open_target_vault(&vargs, &vault_path).await?;
            let vault = &target.vault;
            let since_ms = match since.as_deref() {
                Some(s) => Some(time::parse_timestamp_ms(s).map_err(CliError::msg)?),
                None => None,
            };
            let filter = OutlineTimelineFilter {
                node_id: node,
                outline_id: outline,
                author,
                since: since_ms,
                conflicts_only,
                limit,
                offset,
            };
            let revs = vault
                .outline_timeline(&filter)
                .map_err(|e| CliError::msg(e.to_string()))?;
            let human = if revs.is_empty() {
                "no revisions found".to_string()
            } else {
                revs.iter()
                    .map(format_rev_line)
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            emit_ok(json, &revs, &[], &human);
            Ok(())
        }

        Command::Prune {
            before,
            keep_per_node,
            apply,
        } => {
            let mut target = open_target_vault(&vargs, &vault_path).await?;
            let vault = &mut target.vault;
            let before_ts = match before.as_deref() {
                Some(s) => Some(time::parse_timestamp_ms(s).map_err(CliError::msg)?),
                None => None,
            };
            if before_ts.is_none() && keep_per_node.is_none() {
                return Err(CliError::with_hint(
                    "Specify --before and/or --keep-per-node to select revisions to prune.",
                    "Example: rvaultwiki-cli --vault team.vault --key-file team.key prune --keep-per-node 10",
                ));
            }
            let report = vault
                .prune_outline_revisions(before_ts, keep_per_node, apply)
                .map_err(|e| CliError::msg(e.to_string()))?;
            let mode = if report.applied { "pruned" } else { "dry-run" };
            let human = format!(
                "{mode}: {} candidate(s), {} protected",
                report.candidate_count, report.protected_count
            );
            emit_ok(json, &report, &[], &human);
            Ok(())
        }

        Command::Delete { id, author } => {
            let mut target = open_target_vault(&vargs, &vault_path).await?;
            let vault = &mut target.vault;
            let outcome = vault
                .delete_outline_node(&id, &author)
                .map_err(|e| CliError::msg(e.to_string()))?;
            handle_mutation_outcome(json, outcome)
        }

        Command::Restore { id, author } => {
            let mut target = open_target_vault(&vargs, &vault_path).await?;
            let vault = &mut target.vault;
            let outcome = vault
                .restore_outline_node(&id, &author)
                .map_err(|e| CliError::msg(e.to_string()))?;
            handle_mutation_outcome(json, outcome)
        }

        Command::Archive {
            id,
            page_name,
            author,
        } => {
            let mut target = open_target_vault(&vargs, &vault_path).await?;
            let vault = &mut target.vault;
            let res = vault
                .archive_outline_branch(&id, page_name.as_deref(), &author)
                .map_err(|e| CliError::msg(e.to_string()))?;
            let human = format!(
                "archived {} node(s) to page \"{}\" (page_id: {}, rev: {})",
                res.archived_node_ids.len(),
                res.page.display_name,
                res.page.id,
                res.rev.id
            );
            emit_ok(json, &res, &res.warnings, &human);
            Ok(())
        }

        Command::Page { cmd } => {
            let mut target = open_target_vault(&vargs, &vault_path).await?;
            pages::run(&mut target.vault, cmd, json)
        }

        Command::Secret { cmd } => {
            match cmd {
                SecretCommand::InitKey { out_private_key } => {
                    let mut target = open_target_vault(&vargs, &vault_path).await?;
                    let vault = &mut target.vault;
                    if out_private_key.exists() {
                        return Err(CliError::with_hint(
                        format!("Refusing to overwrite existing private key file: {}", out_private_key.display()),
                        "Choose a new --out-private-key path or remove the existing file manually.",
                    ));
                    }
                    let passphrase = read_secret_from_stdin_or_tty(
                    "Private key passphrase: ",
                    "Pipe a passphrase on stdin, e.g.: printf '%s\\n' \"$PASSPHRASE\" | rvaultwiki-cli --vault team.vault --key-file team.key secret init-key --out-private-key owner-sealed.key",
                )?;
                    let kp = SealedKeypair::generate();
                    let wrapped = kp
                        .wrap(&passphrase, KdfParams::recommended())
                        .map_err(|e| CliError::msg(e.to_string()))?;
                    let wrapped_json = serde_json::to_vec_pretty(&wrapped).map_err(|e| {
                        CliError::msg(format!("failed to serialize wrapped key: {e}"))
                    })?;
                    write_private_key_file(&out_private_key, &wrapped_json)?;
                    let meta = kp.to_meta();
                    if let Err(e) = vault.set_sealed_secret_public_key(meta.clone()) {
                        let _ = std::fs::remove_file(&out_private_key);
                        return Err(CliError::msg(e.to_string()));
                    }
                    let data = serde_json::json!({
                        "key_id": meta.key_id,
                        "public_key": meta.public_key,
                        "version": meta.version,
                        "private_key_path": out_private_key.display().to_string(),
                    });
                    let human = format!(
                    "initialized sealed secret recipient key\nkey_id: {}\nprivate_key_path: {}\nPin this key_id on agents via --pin-key-id or RVAULTWIKI_PIN_KEY_ID.",
                    meta.key_id,
                    out_private_key.display()
                );
                    emit_ok(json, &data, &[], &human);
                    Ok(())
                }

                SecretCommand::Drop {
                    node,
                    label,
                    pin_key_id,
                    kind,
                    username,
                    url,
                    notes,
                    author,
                    no_sync,
                } => {
                    let pinned = require_pin_key_id(
                    pin_key_id.as_deref(),
                    "Example: printf '%s\\n' \"$SECRET\" | rvaultwiki-cli --vault team.vault --key-file team.key secret drop --node node_123 --label \"VM root\" --pin-key-id <sha256-hex>",
                )?;
                    let secret_kind = parse_secret_kind(&kind)?;
                    let mut target = open_target_vault(&vargs, &vault_path).await?;
                    let value = read_secret_from_stdin_or_tty(
                    "Secret value: ",
                    "Pipe the secret value on stdin, e.g.: printf '%s\\n' \"$SECRET\" | rvaultwiki-cli --vault team.vault --key-file team.key secret drop --node node_123 --label \"VM root\" --pin-key-id <sha256-hex>",
                )?;
                    let payload = SealedSecretPayload {
                        value,
                        kind: secret_kind,
                        username,
                        url,
                        notes: notes.unwrap_or_default(),
                    };
                    let dep = target
                        .vault
                        .deposit_sealed_secret(&node, &label, &author, &pinned, &payload)
                        .map_err(|e| CliError::msg(e.to_string()))?;
                    let mut synced = false;
                    if !no_sync {
                        if let Some(cfg) = target
                            .vault
                            .sync_config()
                            .map_err(|e| CliError::msg(e.to_string()))?
                        {
                            let client = SyncClient::from_config(&cfg)
                                .map_err(|e| CliError::msg(e.to_string()))?;
                            let _ = sync_with_revocation(target, &client).await?;
                            synced = true;
                        }
                    }
                    let data = serde_json::json!({
                        "secret_id": dep.secret_id,
                        "reference": dep.reference,
                        "node_id": dep.node.id,
                        "rev_id": dep.rev.id,
                        "synced": synced,
                    });
                    let human = format!(
                    "deposited sealed secret {}\nreference: {}\nnode_id: {}\nrev_id: {}\nsynced: {}",
                    dep.secret_id, dep.reference, dep.node.id, dep.rev.id, synced
                );
                    emit_ok(json, &data, &[], &human);
                    Ok(())
                }

                SecretCommand::List { node } => {
                    let target = open_target_vault(&vargs, &vault_path).await?;
                    let vault = &target.vault;
                    let items = vault
                        .list_sealed_secrets(node.as_deref())
                        .map_err(|e| CliError::msg(e.to_string()))?;
                    let human = if items.is_empty() {
                        "no sealed secrets found".to_string()
                    } else {
                        items
                            .iter()
                            .map(|s| {
                                format!(
                                    "{}  {}  {}  [{}]  author={}  key_id={}...",
                                    s.id,
                                    format_utc(s.created_at),
                                    s.node_id,
                                    s.label,
                                    s.author,
                                    &s.key_id[..s.key_id.len().min(12)]
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    };
                    emit_ok(json, &items, &[], &human);
                    Ok(())
                }
            }
        }
    }
}

fn main() -> ExitCode {
    // The Windows main thread has a 1 MiB stack; parsing the CLI in debug builds
    // needs more, so run on a thread with a larger stack.
    let worker = std::thread::Builder::new()
        .name("rvaultwiki-cli".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(cli_main)
        .expect("start CLI thread");
    match worker.join() {
        Ok(code) => code,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

#[tokio::main]
async fn cli_main() -> ExitCode {
    let cli = Cli::parse();
    let json = cli.json;
    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => emit_err(json, &err),
    }
}
