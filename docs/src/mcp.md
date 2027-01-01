# MCP server

`rvaultwiki-mcp` exposes a shared encrypted vault's pages and outlines to an MCP client over **Streamable HTTP**, protected by **OAuth 2.1**. It is a headless Rust binary built from `crates/rvaultwiki-mcp`; it uses the same encrypted vault library and sync client as the app and CLI.

It is meant to run on a dedicated host as the only writer of its own vault copy. Put it behind a TLS reverse proxy and bind it to loopback.

## Authentication

The server is both the OAuth 2.1 authorization server and the resource server:

- one pre-registered confidential client (configured by `RVAULTWIKI_MCP_OAUTH_CLIENT_ID` and `RVAULTWIKI_MCP_OAUTH_CLIENT_SECRET`);
- authorization code + PKCE (S256, mandatory);
- one operator login using the Argon2id hash in `RVAULTWIKI_MCP_OPERATOR_PASSWORD_HASH`;
- one-shot consent screen, rotating refresh tokens, opaque access tokens (default 1 hour);
- token and authorization-code records are encrypted at rest in SQLite and looked up by SHA-256 hash; the record encryption key is a 32-byte file created `0600` beside the database.

Every request to `/mcp`, including `initialize` and `tools/list`, requires a live Bearer token. The server publishes OAuth authorization-server metadata (`/.well-known/oauth-authorization-server`) and protected-resource metadata (`/.well-known/oauth-protected-resource` and `/.well-known/oauth-protected-resource/mcp`).

### Machine clients for local agents

Local agents that should use MCP instead of a local vault copy can be registered as OAuth `client_credentials` clients through `RVAULTWIKI_MCP_AGENT_CLIENTS_FILE`. Each line registers one client whose client ID is also the agent's author label:

```text
agent-comms=<32+ character secret>
net-ops=<32+ character secret>
```

An agent exchanges its client ID/secret at the token endpoint for a short-lived Bearer token (`grant_type=client_credentials`) and calls `/mcp` with `Authorization: Bearer …`. Write tools accept an optional `author` field so the agent's name is recorded on outline revisions (`RVAULTWIKI_MCP_AUTHOR` is used when omitted). Secrets stay in the host's secret storage; never put them in a vault page or repository.

Generate the operator password hash by piping a 12+ character password to the binary:

```bash
printf '%s\n' 'choose a long operator password' | rvaultwiki-mcp hash-password
```

Set the resulting PHC string (starting `$argon2`) as `RVAULTWIKI_MCP_OPERATOR_PASSWORD_HASH`.

## Configuration

| Variable | Meaning |
|---|---|
| `RVAULTWIKI_MCP_STATE_DIR` | State directory (default `/var/lib/rvaultwiki-mcp`) |
| `RVAULTWIKI_MCP_VAULT_PATH` (aliases `RVAULTWIKI_MCP_VAULT`, `RVAULTWIKI_VAULT`) | Path to the local encrypted `.vault` file (default `$STATE_DIR/vault.vault`) |
| `RVAULTWIKI_MCP_VAULT_KEY_PATH` (aliases `RVAULTWIKI_MCP_KEY_FILE`, `RVAULTWIKI_KEY_FILE`) | Path to the 32-byte vault data key file (default `/etc/rvaultwiki-mcp/vault.key`) |
| `RVAULTWIKI_MCP_BIND_ADDR` (alias `RVAULTWIKI_MCP_BIND`) | Loopback listen address (default `127.0.0.1:8791`) |
| `RVAULTWIKI_MCP_PUBLIC_URL` | Public origin, e.g. `https://mcp.example.com` (issuer and resource base) |
| `RVAULTWIKI_MCP_ALLOWED_HOSTS` | Optional extra comma-separated HTTP `Host` values accepted by the MCP transport |
| `RVAULTWIKI_MCP_OAUTH_CLIENT_ID` | Pre-registered OAuth client ID (default `grok-bot`) |
| `RVAULTWIKI_MCP_OAUTH_CLIENT_SECRET` (or `_FILE`) | Pre-registered client secret (at least 32 characters) |
| `RVAULTWIKI_MCP_AGENT_CLIENTS_FILE` | Optional file of machine clients for local agents, one `agent-name=secret` per line (secret 32+ chars; mode 0600/0640) |
| `RVAULTWIKI_MCP_OAUTH_REDIRECT_URIS` | Optional comma-separated exact redirect URIs; defaults to the common Grok connector callbacks |
| `RVAULTWIKI_MCP_OPERATOR_NAME` | Operator subject name shown in the OAuth store/audit (default `operator`) |
| `RVAULTWIKI_MCP_OPERATOR_PASSWORD_HASH` (or `_FILE`) | Argon2 PHC hash of the operator password |
| `RVAULTWIKI_MCP_OAUTH_DB` | SQLite OAuth store path (default `$STATE_DIR/oauth.sqlite`); a 32-byte `oauth.sqlite.key` is created beside it `0600` on first start |
| `RVAULTWIKI_MCP_AUDIT_LOG` | JSON-lines audit log path (default `$STATE_DIR/audit.jsonl`; no page text, secrets or Authorization values) |
| `RVAULTWIKI_MCP_AUTHOR` | Author label recorded on outline revisions (default `Grok Bot`) |
| `RVAULTWIKI_MCP_SYNC_READ_MAX_AGE_SECS` | Maximum age of the local copy before a read triggers a sync (default `30`; `0` = every read) |
| `RVAULTWIKI_MCP_NOTIFY_QUIET_SECS` | Per-outline quiet window before dispatching a combined outline-change notice (default `90`) |
| `RVAULTWIKI_MCP_NOTIFY_MAX_HOLD_SECS` | Maximum time a notice may be held by continuous edits or an active editing lease (default `600`) |

Limits: MCP request bodies are capped at 30 MiB (raised from 256 KiB so page_attach can take a file of up to 20 MB sent as base64), Bearer-authenticated MCP requests at 120/minute per token, and write tools at 60/minute per authenticated OAuth client with an overall ceiling of 240/minute across all clients. `POST /login` and failed `/token` requests are limited to 10/minute per source address; token requests naming a registered client are counted per client at 30/minute so agents sharing one egress address do not exhaust each other's budget. Failed operator sign-ins are tracked per source address (20 failures / 15 minutes locks out only that source), using the last `X-Forwarded-For` entry set by the reverse proxy.

A variable ending `_FILE` names a file whose trimmed contents are used instead of the variable value, so secrets can be delivered as files without entering the environment.

### Optional update notification

The background scan watches outline revisions from both sync and MCP writes, and accumulates them per root outline id. A notice is sent once the outline has had no new revisions for the quiet window (90 seconds by default), no synced editing lease for that outline is active, or the maximum hold (10 minutes) expires. One combined notice is sent per outline with the fixed-shape JSON body:

```json
{"outline":"node_<uuid>","change_count":3,"last_editor":"Owner","single_editor":false}
```

`single_editor` is true when every revision in the window had the same author, so the receiving notifier can skip notifying an agent about its own edits. `last_editor` is sanitized, bounded metadata (printable, at most 100 characters); no page text, item text, labels, secrets or vault ids are sent. A notification failure never affects the wiki write and is retried after 30 seconds. Persisted state (`notify-cursor` beside the OAuth database; JSON, mode 0600) holds the arrival cursor plus pending per-outline counts so restarts neither replay history nor lose a held notice; an old plain-integer cursor file is read and migrated.

Outline edits can delay notices while the user is typing: the app publishes a synced, encrypted `OutlineEditingMarker` record (`rev_editing_<outline>_<device>`, containing `outline_id`, `device_id`, `author` and `editing_until` Unix ms, refreshed while editing and cleared when editing stops; expired markers are ignored). While an unexpired marker exists for an outline, the MCP server holds that outline's notice; it still sends at the maximum-hold cap if editing continues indefinitely.

| Variable | Meaning |
|---|---|
| `RVAULTWIKI_MCP_NOTIFY_URL` | HTTPS notifier URL; omit to disable notifications |
| `RVAULTWIKI_MCP_NOTIFY_KEY_ID` | HMAC key id sent as `X-Key-Id` |
| `RVAULTWIKI_MCP_NOTIFY_HMAC` (or `_FILE`) | Hex-encoded HMAC-SHA256 secret (32+ bytes) |
| `RVAULTWIKI_MCP_NOTIFY_CA_FILE` | PEM CA bundle for the notifier's TLS certificate |
| `RVAULTWIKI_MCP_NOTIFY_CERT_FILE` | PEM client certificate chain for mutual TLS |
| `RVAULTWIKI_MCP_NOTIFY_KEY_FILE` | PEM private key for the client certificate |

Requests are signed with the canonical string:

```text
METHOD\nPATH\nTIMESTAMP\nSHA256(body)\nEVENT_ID
```

sent as `X-Key-Id`, `X-Timestamp`, `X-Event-Id` and `X-Signature` (lowercase hex HMAC-SHA256). The receiver owns the authoritative outline-owner map and direct delivery (local wake or the owner's Grok relay); the client does not choose the recipient or send to any shared broadcast endpoint.

## Client instructions from the vault (`AGENTS.md`)

The MCP **`instructions`** field on `initialize` always starts with a short built-in rule set: the vault page `AGENTS.md` is the rule set to read at the start of each session, and two short rules to update related items and children together (when the owner unblocks or ticks an item, or writes "go ahead", "done" or "fixed"; and when a job finishes, tick the item, its children, the matching Issues line and the parent, then re-read). When the vault contains a wiki page named **`AGENTS.md`**, its Markdown body follows the short rules as the live server guidance for connected clients. The page is editable from the wiki/app like any other page: change `AGENTS.md`, sync, and new/reconnecting clients receive the updated instructions. If the page is missing, the built-in short rules are returned alone. The **`agent_rules`** tool returns the page body and revision live from the vault (or the built-in short rules when the page is missing). The server keeps its local vault copy fresh with a background sync every 30 seconds.

A typical agent workflow for this vault, and the content kept in `AGENTS.md`, is:

- Each assistant keeps one encrypted outline titled **`Agent – <agent name>`**; it is the first place to look for current work and the record to update as work happens.
- On each turn, read the outline (or `changes_since` / `outline_read` and the saved cursor) before acting. The useful sections are Notes, To-do, Issues, Today, Design & Specifications and Commands.
- Update the outline before the final reply on any turn where something was done, changed, decided, started or learned: add open work under To-do, mark completed work done, add a dated line under Today, record decisions under Design, and mark blocked items with who/what they wait on.
- Keep items short (one fact, action or question, roughly 25 words), use one item per fact, and never put passwords, tokens, keys or personal details in outline text; use the sealed-secret flow instead.
- Every outline write records the configured MCP author label (`RVAULTWIKI_MCP_AUTHOR`) and requires the current `head_rev` (`expect_rev`); on a revision conflict, re-read the item and retry.
- When updating an outline that belongs to an agent, that agent's outline root ID is mapped in the notifier configuration to its owner target, so update notifications go only to the owner.

## Tools

Fixed allow-listed surface; no secret drawer access, sealed-secret unsealing, key export, password change, sync-token access, attachment downloads or shell access.

- `vault_info`, `vault_sync`, `changes_since`, `agent_rules`
- `outline_list`, `outline_read`, `outline_add`, `outline_edit`, `outline_status`, `outline_move`, `outline_delete`, `outline_restore`, `outline_timeline`
- `page_list`, `page_read`, `page_search`, `page_create`, `page_edit`, `page_delete`
- `page_attach`

Outline writes require the item's current `head_rev` (`expect_rev`) and record the configured author. Page edits require the current `rev`. Every tool returns JSON `{"ok": true, "data": ...}` or `{"ok": false, "error": ...}`. The outline list/read/status tool descriptions also carry the update-related-items-and-children-together rule.

### page_attach

Attach a photo or file to a wiki page. It behaves like the CLI command `page attach` and uses the same shared code, so pictures are shrunk the same way: at most 2560 px on the long edge, re-encoded as JPEG or PNG, aiming for under 2 MB. GIF, SVG and HEIC files are stored as they are.

| Field | Meaning |
|---|---|
| `page` | Page title or UUID |
| `path` | Absolute path of a file on the server host. Use either `path` or `data_base64` |
| `data_base64` | File contents as base64, for clients that can't share files with the server. Up to 20 MB decoded |
| `filename` | File name with extension for `data_base64`, for example `box1.jpg`. Required with `data_base64` |
| `insert` | Optional. Also add the Markdown reference at the end of the page body. Needs `expect_rev` |
| `expect_rev` | Current page `rev` from `page_read`. Required with `insert`; otherwise checked when given |
| `alt` | Optional alt text for the image reference added by `insert` (defaults to the file name) |
| `author` | Optional author label (pages do not store an author) |

Limits match the app and CLI: videos and other files over 20 MB are refused, and pictures over 200 MB before shrinking are refused. A picture sent as `data_base64` is also limited to 20 MB; use `path` for a larger picture that is on the server host. `path` must be absolute, and the server's own vault and key files can't be attached.

The result includes `attachment_id`, the Markdown `reference` to insert (`![alt](attachment:<id>)` for pictures, `[name](attachment:<id>)` for other files), `inserted`, `shrunk`, the original size, and `rev`, the page revision after attaching. `page_read` lists a page's attachments (id, file name, type and size). Attachment contents and secret values are never returned.

## Vault and sync

Use a dedicated shared vault (member copy) for the server, not a personal primary vault. Keep the vault file and key file private to the service account. Reads pull changes on a throttle; writes pull before editing and push after saving. A confirmed member whose access is revoked has its local vault copy deleted on the next sync, matching the CLI behaviour. Stop other CLI or app processes from writing the same vault file on that host: the server takes the same `<vault>.lock` exclusive lock as the CLI.
