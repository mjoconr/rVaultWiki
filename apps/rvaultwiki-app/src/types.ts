// Mirrors the serialised Rust types (snake_case keys).

export type Uuid = string;

export interface VaultFile {
  path: string;
  file_name: string;
  /** Display name: the vault's own name (cached at unlock) or a label set on this device. */
  label: string;
  vault_id: string | null;
  /** Unix ms of the last unlock on this device. */
  last_opened: number | null;
  /** Lives outside the app's vault folder (added with "Open Existing Vault…"). */
  external: boolean;
  /** Removed from the list (the file is kept). */
  hidden: boolean;
  /** Shared vault joined as a member: kept in private app storage; never show its path. */
  member: boolean;
}

/** All vaults known on this device plus which one to offer first. */
export interface KnownVaults {
  vaults: VaultFile[];
  /** The last opened vault (or the open one). */
  last_path: string | null;
  /** The vault unlocked right now, if any. */
  open_path: string | null;
  /** Where new vaults are created. */
  folder: string;
}

export interface VaultStats {
  pages: number;
  secrets: number;
  attachments: number;
  pages_with_detected_secrets: number;
}

export interface VaultInfo {
  path: string;
  vault_id: string;
  name: string;
  default_page_id: Uuid | null;
  stats: VaultStats;
  has_sync: boolean;
  /** Damaged records skipped when the vault was loaded. */
  unreadable_records: number;
  /** Records of a type made by a newer app version (kept, not shown). */
  newer_records: number;
  /** This device's role on the sync server (shared vaults); null when unknown. */
  sync_role?: "owner" | "member" | null;
}

/** Payload of the `member-vault-wiped` event. */
export interface MemberVaultWiped {
  vault_name: string;
  reason: "token_revoked" | "vault_wiped";
}

export interface MemberInviteMeta {
  id: string;
  label: string;
  created_at: number;
  expires_at: number;
  redeemed_at: number | null;
  revoked_at: number | null;
}

export interface MemberTokenMeta {
  id: string;
  label: string;
  role: string;
  created_at: number;
  last_used_at: number | null;
  revoked_at: number | null;
}

export interface SharedMembers {
  invites: MemberInviteMeta[];
  tokens: MemberTokenMeta[];
}

export interface MemberInvite {
  invite_id: string;
  vault_id: string;
  code: string;
  expires_at: number;
  label: string;
}

export interface PageRef {
  id: Uuid;
  display_name: string;
  modified_at: number;
  /** The page opted out of automatic bare-word linking (explicit [[Title]] still works). */
  no_autolink: boolean;
}

export interface Page {
  id: Uuid;
  display_name: string;
  key: string;
  aliases: string[];
  categories: string[];
  body_md: string;
  should_highlight_links: boolean;
  created_at: number;
  modified_at: number;
  deleted: boolean;
  device_id: string;
  conflict_of?: Uuid | null;
  /** Title/aliases are not auto-linked in other pages. */
  no_autolink: boolean;
  /** Lowercase words/phrases that must not auto-link on this page. */
  unlinked_words: string[];
  /** SHA-256 fingerprints of values dismissed as "not a secret" on this page. */
  dismissed_secrets: string[];
}

export interface LinkSpan {
  start: number;
  end: number;
  /** Same span in UTF-16 code units (JavaScript string indices). */
  start_utf16: number;
  end_utf16: number;
  page_id: Uuid | null;
  target: string;
  explicit: boolean;
  /** A CamelCase WikiWord auto-link (`page_id` is null until that page exists). */
  camel_case: boolean;
  /** Frontend resolution to an outline or a page in a mounted vault. */
  resolved?: {
    kind: "outline" | "page";
    id: string;
    vaultId?: string;
    title: string;
  };
}

/** Vault-wide auto-link preferences. */
export interface LinkSettings {
  autolink_camelcase: boolean;
  ignored_autolink_words: string[];
}

export type SecretKind = "ApiKey" | "BearerToken" | "Password" | "PrivateKey" | "ConnectionString" | "GenericSecret";

export const SECRET_KINDS: { value: SecretKind; label: string }[] = [
  { value: "ApiKey", label: "API key" },
  { value: "BearerToken", label: "Token" },
  { value: "Password", label: "Password" },
  { value: "PrivateKey", label: "Private key" },
  { value: "ConnectionString", label: "Connection string" },
  { value: "GenericSecret", label: "Secret" },
];

/** A stored secret as listed in the drawer (never contains the value). */
export interface SecretView {
  id: Uuid;
  page_id: Uuid;
  label: string;
  kind: SecretKind;
  kind_label: string;
  masked: string;
  notes: string;
  username: string | null;
  url: string | null;
  created_at: number;
  modified_at: number;
}

export interface SecretCandidate {
  start: number;
  end: number;
  start_utf16: number;
  end_utf16: number;
  kind: SecretKind;
  suggested_label: string;
  masked_preview: string;
  suggested_username: string | null;
  suggested_url: string | null;
  /** SHA-256 hex of the value (for per-page dismissals). */
  fingerprint: string;
}

/** User-edited details sent along when moving a detected secret out of the page. */
export interface SecretMeta {
  label?: string;
  kind?: SecretKind;
  username?: string;
  url?: string;
  notes?: string;
  /** Edited value; omit to keep the text found in the page. */
  value?: string;
}

/** A stored secret that no page text links to (never includes the value). */
export interface UnlinkedSecret {
  id: Uuid;
  page_id: Uuid;
  label: string;
  kind: SecretKind;
  /** null when the page no longer exists. */
  page_title: string | null;
  created_at: number;
}

/** Pre-fill for "Move Selection to Secret…". */
export interface SelectionSuggestion {
  label: string;
  kind: SecretKind;
  username: string | null;
  url: string | null;
  value: string;
  value_start_utf16: number;
  value_end_utf16: number;
}

/** A file picked or dropped, read before it is attached (pictures get shrunk first). */
export interface AttachmentSource {
  filename: string;
  mime_type: string;
  size: number;
  /** Base64 contents; null when a video is over the 20 MB limit (link it instead). */
  data_b64: string | null;
}

export interface AttachmentInfo {
  id: Uuid;
  page_id: Uuid;
  filename: string;
  mime_type: string;
  size: number;
  created_at: number;
}

/** A draft that was saved as a new page because the original changed elsewhere. */
export interface ConflictCopy {
  id: Uuid;
  display_name: string;
  rev: string;
}

export interface PageBundle {
  page: Page;
  /** Revision of `page`'s content: send it back as `expected_rev` when saving. */
  rev: string;
  /** Set by save_page when the page changed elsewhere since the draft was loaded. */
  conflict_copy?: ConflictCopy;
  links: LinkSpan[];
  backlinks: PageRef[];
  secrets: SecretView[];
  candidates: SecretCandidate[];
  attachments: AttachmentInfo[];
}

export interface PageUpdate {
  id: Uuid;
  display_name: string;
  body_md: string;
  aliases: string[];
  categories: string[];
  /** `rev` the draft was loaded from / last saved as. */
  expected_rev?: string;
}

export type MatchField = "Name" | "Alias" | "Category" | "Body";

export interface SearchHit {
  id: Uuid;
  display_name: string;
  field: MatchField;
  snippet: string;
  score: number;
  modified_at: number;
}

/** "daily": lock when the app restarts or a new local calendar day starts; "idle": after `auto_lock_minutes`. */
export type LockMode = "daily" | "idle";

export interface PersistedExtraTab {
  key: string;
  kind: "page" | "outline";
  id: string;
  vault_id?: string | null;
  title: string;
  mount_name?: string | null;
}

export interface UiState {
  open_tab_page_ids: Uuid[];
  active_tab_page_id: Uuid | null;
  open_extra_tabs?: PersistedExtraTab[];
  active_extra_tab_key?: string | null;
  lock_mode: LockMode;
  /** Idle minutes (1–240), used when `lock_mode` is "idle". */
  auto_lock_minutes: number;
  /** Minutes secrets stay available after the master password (1–240), on devices without Face ID / Touch ID / PIN. */
  secret_unlock_minutes: number;
  auto_sync: boolean;
}

/** How Show / Copy / Edit on secrets is confirmed on this device. */
export interface SecretAuthStatus {
  mode: "biometric" | "pin" | "password";
  fast_unlock_available: boolean;
  /** Seconds left in the master-password window (password mode). */
  unlocked_remaining_secs: number | null;
  secret_unlock_minutes: number;
  /** "Face ID", "Touch ID", "Apple Watch" or "Passcode" in biometric mode. */
  label: string | null;
}

export interface SyncConfigView {
  server_url: string;
  has_token: boolean;
  vault_id: string;
}

export interface SyncReport {
  pulled: number;
  pushed: number;
  applied: number;
  conflicts: number;
  conflict_copies: number;
  rejected: number;
  retries: number;
  latest_seq: number;
}

export interface QuickUnlockStatus {
  supported: boolean;
  /** Device unlock (system keychain; Touch ID / Apple Watch on a Mac, Face ID / passcode on iPhone) is on. */
  enabled: boolean;
  /** An app PIN is set for this vault on this device. */
  pin_enabled: boolean;
  /** Name of the device prompt ("Face ID", "Touch ID", "Apple Watch", "Mac Password", "Passcode"); null on Windows / Linux. */
  biometric: string | null;
}

/** QR code + summary for pairing another device (desktop Settings → Sync). */
export interface PairingView {
  /** `data:image/svg+xml;base64,…` QR code. */
  qr: string;
  vault_name: string;
  server_url: string;
}

/** What a scanned / pasted setup code or server invite says (without its token). */
export interface PairingPreview {
  /** `setup`: device setup code (`rvaultwiki://pair?…`); `invite`: server invite (`rvault-invite:v1:…`). */
  kind: "setup" | "invite";
  server_url: string;
  vault_id: string;
  /** Vault name from a setup code (empty for an invite). */
  vault_name: string;
  /** Optional label an admin put on an invite (e.g. who it is for). */
  label: string | null;
}

/** Result of connecting the open vault with a server invite (the token is never sent back). */
export interface InviteOutcome {
  invite: { server_url: string; vault_id: string; label: string | null };
  /** The vault as it is now (new vault id, sync on). */
  vault: VaultInfo;
  /** The first sync; null when it failed (see `sync_error`). */
  report: SyncReport | null;
  sync_error: string | null;
  /** Touch ID / Face ID / PIN shortcuts were turned off (they were tied to the old vault id). */
  shortcuts_cleared: boolean;
}

/** Payload of the `sync-remote-updated` event: a live push changed this vault. */
export interface RemoteUpdate {
  pulled: number;
  pushed: number;
  applied: number;
  conflict_copies: number;
  rejected: number;
  seq: number;
}

export interface InspectReport {
  format_version: string | null;
  pages: number;
  pages_by_uti: Record<string, number>;
  rtfd_variants: Record<string, number>;
  attachments: number;
  pages_with_aliases: number;
  aliases: number;
  pages_with_categories: number;
  encrypted_pages: number;
  pages_missing_data: number;
  pages_with_secret_candidates: number;
  secret_candidates: number;
  secret_candidates_by_kind: Record<string, number>;
  has_default_page: boolean;
}

export interface ImportSummary {
  pages: number;
  attachments: number;
  pages_with_secret_candidates: number;
  secret_candidates: number;
  default_page_set: boolean;
  encrypted_pages: number;
  oversized_attachments_skipped: number;
  /** Untouched starter Index page removed because the import brought its own. */
  removed_starter_page: Uuid | null;
}

export interface ImportOutcome {
  summary: ImportSummary;
  vault: VaultInfo;
}

/** Download / install progress while `installUpdate` runs (desktop only). */
export interface UpdateProgress {
  phase: "downloading" | "installing";
  downloaded: number;
  total?: number | null;
}

export interface UpdateStatus {
  available: boolean;
  configured: boolean;
  version: string | null;
  notes: string | null;
  current_version: string;
  message: string | null;
}

/** Kind of build (from the Rust `platform_info` command). */
export interface PlatformInfo {
  kind: "desktop" | "mobile";
  os: string;
  mobile: boolean;
}

// ------------------------------------------------------------------ Outliner & Mounted Vaults

export type OutlineStatus = "open" | "decided" | "done" | "blocked" | "info";

export type OutlineOp =
  | "create"
  | "edit"
  | "status"
  | "move"
  | "delete"
  | "restore"
  | "archive"
  | "conflict"
  | "secret_add"
  | "secret_remove";

export interface OutlineLink {
  label: string;
  /** Link target: a web address, wiki page title, [[Page]] or node ID. */
  target: string;
  /** Older field name, kept for safety. */
  url?: string;
}

export interface OutlineNode {
  id: string;
  outline_id: string;
  parent_id: string | null;
  order_key: string;
  text: string;
  status: OutlineStatus;
  modified_by: string;
  created_at: number;
  modified_at: number;
  deleted: boolean;
  head_rev: string;
  links: OutlineLink[];
  device_id: string;
}

export interface OutlineRev {
  id: string;
  node_id: string;
  outline_id: string;
  timestamp: number;
  author: string;
  op: OutlineOp;
  base_rev?: string | null;
  prev_text?: string | null;
  new_text?: string | null;
  prev_status?: OutlineStatus | null;
  new_status?: OutlineStatus | null;
  prev_parent_id?: string | null;
  new_parent_id?: string | null;
  prev_order_key?: string | null;
  new_order_key?: string | null;
  conflict_of?: string | null;
  secret_id?: string | null;
  secret_label?: string | null;
  prev_links?: { label: string; target: string }[] | null;
  new_links?: { label: string; target: string }[] | null;
}

export interface OutlineTreeNode {
  node: OutlineNode;
  children: OutlineTreeNode[];
}

export interface OutlineTree {
  roots: OutlineTreeNode[];
  orphans: OutlineTreeNode[];
}

export interface OutlineSummary {
  id: string;
  title: string;
  created_at?: number;
  node_count: number;
  modified_at: number;
  pending_sealed_secrets: number;
  latest_local_change_at?: number | null;
  latest_other_change_at?: number | null;
  latest_other_author?: string | null;
  /** Author name this device writes as in this vault. */
  local_author?: string | null;
  /** Wiki page that files dropped on this outline go to (kept as a page:<id> link on the outline). */
  page_id?: string | null;
}

export type OutlineMutationOutcome =
  | { outcome: "saved"; node: OutlineNode; rev: OutlineRev; warnings: string[] }
  | { outcome: "no_op"; node: OutlineNode }
  | { outcome: "conflict"; current: OutlineNode; conflict_rev: OutlineRev };

export interface OutlinePruneReport {
  candidate_count: number;
  protected_count: number;
  pruned_ids: string[];
  applied: boolean;
}

export interface OutlineArchiveResult {
  page: Page;
  archived_node_ids: string[];
  rev: OutlineRev;
  uncollected_secret_ids: string[];
  warnings: string[];
}

export interface OutlineSearchHit {
  node_id: string;
  outline_id: string;
  text: string;
  status: OutlineStatus;
  snippet: string;
  score: number;
  modified_at: number;
}

export interface TimelineEntryView {
  rev: OutlineRev;
  node_text: string | null;
  diff: string | null;
}

export interface TimelinePageView {
  entries: TimelineEntryView[];
  has_more: boolean;
  authors: string[];
}

export interface MountedVaultView {
  id: string;
  shared_vault_id: string;
  display_name: string;
  link_prefix: string;
  open: boolean;
  has_sync: boolean;
  error: string | null;
  sync_error: string | null;
  sync_role: "owner" | "member" | null;
  sealed_key_id: string | null;
  pending_sealed_secrets: number;
  default_page_id?: Uuid | null;
  pages: PageRef[];
  outlines: OutlineSummary[];
}

export interface MountSharedVaultRequest {
  display_name?: string;
  link_prefix: string;
  local_path?: string;
  invite_code?: string;
  server_url?: string;
  token?: string;
  vault_id?: string;
  password: string;
}

export interface MountedVaultUpdateEvent {
  vault_id: string;
  applied: number;
  conflicts: number;
  conflict_copies: number;
  rejected: number;
}

export interface MountedVaultWipedEvent {
  vault_id: string;
  vault_name: string;
  reason: "token_revoked" | "vault_wiped";
}

export interface MountsReconciledEvent {
  opened: string[];
  closed: string[];
  updated: string[];
}

export interface AvailableVaultView {
  vault_id: string;
  name: string;
  role: "owner" | "member" | string;
  synced: boolean;
  can_add: boolean;
  mounted: boolean;
  local_only_label: string | null;
  source_primary_name: string;
  updated_at: number;
}

export interface SealedKeyStatus {
  has_private_key: boolean;
  key_id: string | null;
  public_key: string | null;
}

export interface SealedSecretItem {
  id: string;
  outline_id: string;
  node_id: string;
  label: string;
  author: string;
  created_at: number;
  key_id: string;
  vault_id: string;
  vault_name: string;
  node_text: string | null;
}

export interface UnsealedSecretView {
  id: string;
  label: string;
  kind: SecretKind;
  value: string;
  username: string | null;
  url: string | null;
  notes: string;
}

export interface MoveSealedSecretResult {
  target_page_id: Uuid;
  target_page_name: string;
  secret_id: Uuid;
  already_moved: boolean;
}

/** A tab open in the main workspace (primary or mounted shared vault, page or outline). */
export interface OpenTab {
  /** Unique key: `page:<vaultId|primary>:<id>` or `outline:<vaultId|primary>:<id>`. */
  key: string;
  kind: "page" | "outline";
  id: string;
  /** Undefined when the tab belongs to the primary vault. */
  vaultId?: string;
  title: string;
  mountName?: string;
}
