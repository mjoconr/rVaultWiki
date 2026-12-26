// Typed wrappers around the Tauri commands in src-tauri/src/lib.rs.
import { invoke } from "@tauri-apps/api/core";
import type {
  AttachmentInfo,
  ImportOutcome,
  InviteOutcome,
  KnownVaults,
  MemberInvite,
  SharedMembers,
  LinkSettings,
  InspectReport,
  LinkSpan,
  Page,
  PageBundle,
  PageRef,
  PageUpdate,
  PairingPreview,
  PairingView,
  PlatformInfo,
  QuickUnlockStatus,
  SearchHit,
  SecretAuthStatus,
  SecretCandidate,
  SecretKind,
  SecretMeta,
  SelectionSuggestion,
  UnlinkedSecret,
  SecretView,
  SyncConfigView,
  SyncReport,
  UiState,
  UpdateProgress,
  UpdateStatus,
  Uuid,
  VaultFile,
  VaultInfo,
} from "./types";

/** Turn a rejected `invoke` into a readable message. */
export function errorText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  try {
    return JSON.stringify(e);
  } catch {
    return String(e);
  }
}

// Every command that writes to the vault goes through `mutates`, so the app can
// schedule a background sync after any local change (pages, secrets,
// attachments, links, settings) without each call site remembering to.
const mutationListeners = new Set<() => void>();

/** Run `cb` after every local vault write. Returns an unsubscribe function. */
export function onVaultMutated(cb: () => void): () => void {
  mutationListeners.add(cb);
  return () => mutationListeners.delete(cb);
}

async function mutates<T>(p: Promise<T>): Promise<T> {
  const r = await p;
  mutationListeners.forEach((cb) => cb());
  return r;
}

export const backend = {
  // vaults
  listVaults: () => invoke<VaultFile[]>("list_vaults"),
  createVault: (name: string, password: string) => invoke<VaultInfo>("create_vault", { name, password }),
  openVault: (path: string, password: string) => invoke<VaultInfo>("open_vault", { path, password }),
  /** Every vault on this device (incl. removed-from-list ones) and the last opened one. */
  knownVaults: () => invoke<KnownVaults>("known_vaults"),
  /** Desktop: add a .vault file from anywhere on disk to the vault list. */
  addExistingVault: (path: string) => invoke<VaultFile>("add_existing_vault", { path }),
  /** Rename in the list; returns the open vault's info when the open vault was renamed. */
  renameKnownVault: (path: string, label: string) => invoke<VaultInfo | null>("rename_known_vault", { path, label }),
  /** Remove from the list (never deletes the file). */
  forgetVault: (path: string) => invoke<void>("forget_vault", { path }),
  /** Step 2 of "Delete Vault from This Device": check the master password. Changes nothing. */
  verifyVaultPassword: (password: string) => invoke<void>("verify_vault_password", { password }),
  /** Permanently delete the open vault from this device only (plus its Touch ID / Face ID / PIN unlock). */
  deleteVault: (password: string) => invoke<void>("delete_vault", { password }),
  restoreVault: (path: string) => invoke<void>("restore_vault", { path }),
  lockVault: () => invoke<void>("lock_vault"),
  touchActivity: () => invoke<void>("touch_activity"),
  vaultInfo: () => invoke<VaultInfo | null>("vault_info"),
  renameVault: (name: string) => mutates(invoke<VaultInfo>("rename_vault", { name })),
  changePassword: (oldPassword: string, newPassword: string) =>
    invoke<void>("change_password", { oldPassword, newPassword }),
  exportVaultBackup: (destPath: string) => invoke<void>("export_vault_backup", { destPath }),

  // pages
  listPages: () => invoke<PageRef[]>("list_pages"),
  recentPages: (limit?: number) => invoke<PageRef[]>("recent_pages", { limit }),
  getPage: (id: Uuid) => invoke<PageBundle>("get_page", { id }),
  openPageByName: async (name: string, create: boolean) => {
    const id = await invoke<Uuid | null>("open_page_by_name", { name, create });
    if (create && id) mutationListeners.forEach((cb) => cb()); // may have created the page
    return id;
  },
  createPage: (name: string, bodyMd?: string) => mutates(invoke<Page>("create_page", { name, bodyMd })),
  savePage: (update: PageUpdate) => mutates(invoke<PageBundle>("save_page", { update })),
  deletePage: (id: Uuid) => mutates(invoke<VaultInfo>("delete_page", { id })),
  setDefaultPage: (id: Uuid) => mutates(invoke<VaultInfo>("set_default_page", { id })),
  findLinks: (text: string, pageId: Uuid | null) => invoke<LinkSpan[]>("find_links", { text, pageId }),
  detectSecretsInText: (text: string, pageId: Uuid | null) =>
    invoke<SecretCandidate[]>("detect_secrets_in_text", { text, pageId }),
  suggestSecretFromSelection: (text: string) => invoke<SelectionSuggestion>("suggest_secret_from_selection", { text }),
  setPageNoAutolink: (id: Uuid, noAutolink: boolean) => mutates(invoke<Page>("set_page_no_autolink", { id, noAutolink })),
  unlinkWordOnPage: (pageId: Uuid, word: string) => mutates(invoke<Page>("unlink_word_on_page", { pageId, word })),
  listUnlinkedSecrets: () => invoke<UnlinkedSecret[]>("list_unlinked_secrets"),
  getLinkSettings: () => invoke<LinkSettings>("get_link_settings"),
  setAutolinkCamelcase: (on: boolean) => mutates(invoke<LinkSettings>("set_autolink_camelcase", { on })),
  setAutolinkWordIgnored: (word: string, ignore: boolean) => mutates(invoke<LinkSettings>("set_autolink_word_ignored", { word, ignore })),
  relinkWordOnPage: (pageId: Uuid, word: string) => mutates(invoke<Page>("relink_word_on_page", { pageId, word })),
  dismissSecret: (pageId: Uuid, fingerprint: string) => mutates(invoke<Page>("dismiss_secret", { pageId, fingerprint })),
  undismissSecret: (pageId: Uuid, fingerprint: string) => mutates(invoke<Page>("undismiss_secret", { pageId, fingerprint })),
  clearDismissedSecrets: (pageId: Uuid) => mutates(invoke<Page>("clear_dismissed_secrets", { pageId })),
  search: (query: string, limit?: number) => invoke<SearchHit[]>("search", { query, limit }),

  // secrets
  listSecrets: (pageId: Uuid) => invoke<SecretView[]>("list_secrets", { pageId }),
  /** Fails with "SECRET_AUTH_REQUIRED" until access is confirmed — use `withSecretAuth`. */
  revealSecret: (id: Uuid) => invoke<string>("reveal_secret", { id }),
  getSecretAuthStatus: () => invoke<SecretAuthStatus>("get_secret_auth_status"),
  /** Face ID / Touch ID prompt (no password / pin), or check the PIN / master password. */
  authorizeSecretAccess: (id: Uuid, action: "show" | "copy" | "edit", password?: string, pin?: string) =>
    invoke<SecretAuthStatus>("authorize_secret_access", { id, action, password, pin }),
  addSecret: (pageId: Uuid, label: string, kind: SecretKind, value: string, notes: string, username: string, url: string) =>
    mutates(invoke<SecretView>("add_secret", { pageId, label, kind, value, notes, username, url })),
  updateSecret: (id: Uuid, label: string, kind: SecretKind, value: string | null, notes: string, username: string, url: string) =>
    mutates(invoke<SecretView>("update_secret", { id, label, kind, value, notes, username, url })),
  deleteSecret: (id: Uuid) => mutates(invoke<void>("delete_secret", { id })),
  extractSecret: (pageId: Uuid, candidate: SecretCandidate, label?: string, meta?: SecretMeta) =>
    mutates(invoke<PageBundle>("extract_secret", { pageId, candidate, label, meta })),
  extractAllSecrets: (pageId: Uuid) => mutates(invoke<PageBundle>("extract_all_secrets", { pageId })),
  copySecret: (id: Uuid, clearAfterSecs = 30) => invoke<void>("copy_secret", { id, clearAfterSecs }),
  /** Plain text on the system clipboard ("Paste as Secret"). */
  readClipboardText: () => invoke<string>("read_clipboard_text"),

  // attachments
  attachmentDataUrl: (id: Uuid) => invoke<string>("attachment_data_url", { id }),
  addAttachmentFile: (pageId: Uuid, sourcePath: string) =>
    mutates(invoke<AttachmentInfo>("add_attachment_file", { pageId, sourcePath })),
  addAttachmentBytes: (pageId: Uuid, filename: string, dataB64: string) =>
    mutates(invoke<AttachmentInfo>("add_attachment_bytes", { pageId, filename, dataB64 })),
  exportAttachment: (id: Uuid, destPath: string) => invoke<void>("export_attachment", { id, destPath }),
  deleteAttachment: (id: Uuid) => mutates(invoke<void>("delete_attachment", { id })),

  // UI state
  tidyText: (text: string) => invoke<string>("tidy_text", { text }),
  getUiState: () => invoke<UiState>("get_ui_state"),
  setUiState: (ui: UiState) => invoke<void>("set_ui_state", { ui }),

  // quick unlock
  quickUnlockStatus: (path?: string) => invoke<QuickUnlockStatus>("quick_unlock_status", { path }),
  setQuickUnlock: (enabled: boolean, password?: string) => invoke<void>("set_quick_unlock", { enabled, password }),
  quickUnlockVault: (path: string) => invoke<VaultInfo>("quick_unlock_vault", { path }),
  /** Set (pin given, needs the master password) or remove (pin null) the app PIN of the open vault. */
  setUnlockPin: (password: string | null, pin: string | null) => invoke<void>("set_unlock_pin", { password, pin }),
  pinUnlockVault: (path: string, pin: string) => invoke<VaultInfo>("pin_unlock_vault", { path, pin }),

  // import
  inspectVpdoc: (sourcePath: string) => invoke<InspectReport>("inspect_vpdoc", { sourcePath }),
  importVpdoc: (sourcePath: string, name: string, password: string) =>
    invoke<ImportOutcome>("import_vpdoc", { sourcePath, name, password }),
  importVpdocIntoOpen: (sourcePath: string) => mutates(invoke<ImportOutcome>("import_vpdoc_into_open", { sourcePath })),

  // sync
  getSyncConfig: () => invoke<SyncConfigView | null>("get_sync_config"),
  setSyncConfig: (serverUrl: string, token: string) => invoke<void>("set_sync_config", { serverUrl, token }),
  clearSyncConfig: () => invoke<void>("clear_sync_config"),
  syncNow: () => invoke<SyncReport>("sync_now"),
  joinVault: (serverUrl: string, token: string, vaultId: string, password: string, name: string) =>
    invoke<VaultInfo>("join_vault", { serverUrl, token, vaultId, password, name }),

  // pairing (QR / setup code) — never contains the master password
  /** QR code + summary for pairing another device (needs sync set up). */
  pairingInfo: () => invoke<PairingView>("pairing_info"),
  /** Copy the setup code (auto-cleared from the clipboard after a minute). */
  copyPairingCode: () => invoke<void>("copy_pairing_code"),
  /** Validate a scanned / pasted setup code and say what it points to. */
  previewPairingCode: (code: string) => invoke<PairingPreview>("preview_pairing_code", { code }),
  /** New device: download the vault named by the code and unlock it. */
  joinVaultFromCode: (code: string, password: string, name: string) =>
    invoke<VaultInfo>("join_vault_from_code", { code, password, name }),
  /** Open vault: take the sync server address + token from a code for this vault. */
  applyPairingCode: (code: string) => invoke<void>("apply_pairing_code", { code }),
  /** Open vault: connect it with a `rvault-invite:v1:…` server invite (needs the master password). */
  /** Join a shared vault as a member with a `rvault-join:v1:` invite. */
  joinMemberInvite: (serverUrl: string, code: string, password: string, name: string) =>
    invoke<VaultInfo>("join_member_invite", { serverUrl, code, password, name }),
  createMemberInvite: (label: string | null) => invoke<MemberInvite>("create_member_invite", { label }),
  listSharedMembers: () => invoke<SharedMembers>("list_shared_members"),
  revokeMemberInvite: (inviteId: string) => invoke<void>("revoke_member_invite", { inviteId }),
  revokeMemberToken: (tokenId: string) => invoke<void>("revoke_member_token", { tokenId }),
  applySyncInvite: (inviteCode: string, password: string) =>
    invoke<InviteOutcome>("apply_sync_invite", { inviteCode, password }),
  /** iPhone/Android: open the camera and resolve with the scanned QR text. */
  scanSetupQr: async (): Promise<string> => {
    const scanner = await import("@tauri-apps/plugin-barcode-scanner");
    let perm = await scanner.checkPermissions();
    if (perm !== "granted") perm = await scanner.requestPermissions();
    if (perm !== "granted") {
      throw "Camera access is off. Allow it in iPhone Settings → rVaultWiki → Camera, or paste the setup code instead.";
    }
    const r = await scanner.scan({ windowed: true, formats: [scanner.Format.QRCode], cameraDirection: "back" });
    return r.content;
  },
  /** Close the camera view if a scan is running. */
  cancelScan: async (): Promise<void> => {
    const scanner = await import("@tauri-apps/plugin-barcode-scanner");
    await scanner.cancel();
  },

  // misc
  openUrl: (url: string) => invoke<void>("open_url", { url }),
  platformInfo: () => invoke<PlatformInfo>("platform_info"),
  appVersion: () => invoke<string>("app_version"),
  checkForUpdate: () => invoke<UpdateStatus>("check_for_update"),
  installUpdate: () => invoke<void>("install_update"),
  /** Listen for download / install progress while `installUpdate` runs. */
  onUpdateProgress: async (cb: (p: UpdateProgress) => void): Promise<() => void> => {
    const { listen } = await import("@tauri-apps/api/event");
    return listen<UpdateProgress>("update-progress", (e) => cb(e.payload));
  },
};
