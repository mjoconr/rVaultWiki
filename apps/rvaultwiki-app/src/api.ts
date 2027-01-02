// Typed wrappers around the Tauri commands in src-tauri/src/lib.rs.
import { invoke } from "@tauri-apps/api/core";
import type { OutlineAttachmentLinkParams } from "./lib/outlineAttachmentLinks";
import type {
  AvailableVaultView,
  AttachmentInfo,
  AttachmentSource,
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
  MountedVaultView,
  MountSharedVaultRequest,
  OutlineArchiveResult,
  OutlineLink,
  OutlineMutationOutcome,
  OutlinePruneReport,
  OutlineSearchHit,
  OutlineStatus,
  OutlineSummary,
  OutlineTree,
  TimelinePageView,
  SealedKeyStatus,
  SealedSecretItem,
  UnsealedSecretView,
  MoveSealedSecretResult,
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
const mutationListeners = new Set<(vaultId?: string) => void>();

/** Run `cb` after every local vault write (with `vaultId` when a mounted vault changed). */
export function onVaultMutated(cb: (vaultId?: string) => void): () => void {
  mutationListeners.add(cb);
  return () => mutationListeners.delete(cb);
}

function notifyMutated(vaultId?: string) {
  mutationListeners.forEach((cb) => cb(vaultId));
}

async function mutates<T>(p: Promise<T>, vaultId?: string): Promise<T> {
  const r = await p;
  notifyMutated(vaultId);
  return r;
}

export const backend = {
  // vaults
  listVaults: () => invoke<VaultFile[]>("list_vaults"),
  createVault: (name: string, password: string) => invoke<VaultInfo>("create_vault", { name, password }),
  openVault: (path: string, password: string) => invoke<VaultInfo>("open_vault", { path, password }),
  /** Every vault on this device (incl. removed-from-list ones) and the last opened one. */
  knownVaults: () => invoke<KnownVaults>("known_vaults"),
  availableVaults: () => invoke<AvailableVaultView[]>("available_vaults"),
  addAvailableVault: (vaultId: string, password: string) =>
    invoke<VaultInfo>("add_available_vault", { vaultId, password }),
  removeDirectoryEntry: (vaultId: string) =>
    invoke<void>("remove_directory_entry", { vaultId }),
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
  listPages: (vaultId?: string) => invoke<PageRef[]>("list_pages", { vaultId: vaultId ?? null }),
  recentPages: (limit?: number, vaultId?: string) => invoke<PageRef[]>("recent_pages", { limit, vaultId: vaultId ?? null }),
  getPage: (id: Uuid, vaultId?: string) => invoke<PageBundle>("get_page", { id, vaultId: vaultId ?? null }),
  openPageByName: async (name: string, create: boolean, vaultId?: string) => {
    const id = await invoke<Uuid | null>("open_page_by_name", { name, create, vaultId: vaultId ?? null });
    if (create && id) notifyMutated(vaultId); // may have created the page
    return id;
  },
  createPage: (name: string, bodyMd?: string, vaultId?: string) =>
    mutates(invoke<Page>("create_page", { name, bodyMd, vaultId: vaultId ?? null }), vaultId),
  savePage: (update: PageUpdate, vaultId?: string) =>
    mutates(invoke<PageBundle>("save_page", { update, vaultId: vaultId ?? null }), vaultId),
  deletePage: (id: Uuid, vaultId?: string) =>
    mutates(invoke<VaultInfo>("delete_page", { id, vaultId: vaultId ?? null }), vaultId),
  setDefaultPage: (id: Uuid, vaultId?: string) =>
    mutates(invoke<VaultInfo>("set_default_page", { id, vaultId: vaultId ?? null }), vaultId),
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
  listSecrets: (pageId: Uuid, vaultId?: string) => invoke<SecretView[]>("list_secrets", { pageId, vaultId: vaultId ?? null }),
  /** Fails with "SECRET_AUTH_REQUIRED" until access is confirmed — use `withSecretAuth`. */
  revealSecret: (id: Uuid, vaultId?: string) => invoke<string>("reveal_secret", { id, vaultId: vaultId ?? null }),
  getSecretAuthStatus: () => invoke<SecretAuthStatus>("get_secret_auth_status"),
  /** Face ID / Touch ID prompt (no password / pin), or check the PIN / master password. */
  authorizeSecretAccess: (id: Uuid, action: "show" | "copy" | "edit", password?: string, pin?: string) =>
    invoke<SecretAuthStatus>("authorize_secret_access", { id, action, password, pin }),
  addSecret: (pageId: Uuid, label: string, kind: SecretKind, value: string, notes: string, username: string, url: string, vaultId?: string) =>
    mutates(invoke<SecretView>("add_secret", { pageId, label, kind, value, notes, username, url, vaultId: vaultId ?? null }), vaultId),
  updateSecret: (id: Uuid, label: string, kind: SecretKind, value: string | null, notes: string, username: string, url: string, vaultId?: string) =>
    mutates(invoke<SecretView>("update_secret", { id, label, kind, value, notes, username, url, vaultId: vaultId ?? null }), vaultId),
  deleteSecret: (id: Uuid, vaultId?: string) =>
    mutates(invoke<void>("delete_secret", { id, vaultId: vaultId ?? null }), vaultId),
  extractSecret: (pageId: Uuid, candidate: SecretCandidate, label?: string, meta?: SecretMeta, vaultId?: string) =>
    mutates(invoke<PageBundle>("extract_secret", { pageId, candidate, label, meta, vaultId: vaultId ?? null }), vaultId),
  extractAllSecrets: (pageId: Uuid, vaultId?: string) =>
    mutates(invoke<PageBundle>("extract_all_secrets", { pageId, vaultId: vaultId ?? null }), vaultId),
  copySecret: (id: Uuid, clearAfterSecs = 30, vaultId?: string) =>
    invoke<void>("copy_secret", { id, clearAfterSecs, vaultId: vaultId ?? null }),
  readClipboardText: () => invoke<string>("read_clipboard_text"),

  // attachments
  attachmentDataUrl: (id: Uuid) => invoke<string>("attachment_data_url", { id }),
  readAttachmentSource: (sourcePath: string) =>
    invoke<AttachmentSource>("read_attachment_source", { sourcePath }),
  addAttachmentFile: (pageId: Uuid, sourcePath: string, vaultId?: string) =>
    mutates(invoke<AttachmentInfo>("add_attachment_file", { pageId, sourcePath, vaultId: vaultId ?? null }), vaultId),
  addAttachmentBytes: (pageId: Uuid, filename: string, dataB64: string, vaultId?: string) =>
    mutates(invoke<AttachmentInfo>("add_attachment_bytes", { pageId, filename, dataB64, vaultId: vaultId ?? null }), vaultId),
  exportAttachment: (id: Uuid, destPath: string) => invoke<void>("export_attachment", { id, destPath }),
  deleteAttachment: (id: Uuid, vaultId?: string) =>
    mutates(invoke<void>("delete_attachment", { id, vaultId: vaultId ?? null }), vaultId),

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
  syncNow: (vaultId?: string) => invoke<SyncReport>("sync_now", { vaultId: vaultId ?? null }),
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

  // mounted shared vaults
  listMountedVaults: () => invoke<MountedVaultView[]>("list_mounted_vaults"),
  mountSharedVault: (req: MountSharedVaultRequest) =>
    mutates(invoke<MountedVaultView>("mount_shared_vault", { req })),
  unmountSharedVault: (mountId: string) =>
    mutates(invoke<void>("unmount_shared_vault", { mountId })),

  // outlines
  /**
   * Mark an outline as being edited on this device, or refresh that marker.
   * Deliberately not a mutates call: the caller syncs quietly so the outline
   * is not redrawn (and no "update waiting" appears) just because of a marker.
   */
  setOutlineEditing: (outlineId: string, vaultId?: string) =>
    invoke<unknown>("set_outline_editing", { vaultId: vaultId ?? null, outlineId }),
  /** Clear this device's editing marker for an outline (not a mutates call, see above). */
  clearOutlineEditing: (outlineId: string, vaultId?: string) =>
    invoke<boolean>("clear_outline_editing", { vaultId: vaultId ?? null, outlineId }),
  listOutlines: (vaultId?: string) =>
    invoke<OutlineSummary[]>("list_outlines", { vaultId: vaultId ?? null }),
  getOutlineTree: (outlineId?: string, vaultId?: string, includeDeleted = false) =>
    invoke<OutlineTree>("get_outline_tree", {
      vaultId: vaultId ?? null,
      outlineId: outlineId ?? null,
      includeDeleted,
    }),
  addOutlineNode: (params: {
    vaultId?: string;
    parentId?: string | null;
    text: string;
    status?: OutlineStatus;
    author?: string;
    links?: OutlineLink[];
    beforeId?: string | null;
    afterId?: string | null;
  }) =>
    mutates(
      invoke<OutlineMutationOutcome>("add_outline_node", {
        vaultId: params.vaultId ?? null,
        parentId: params.parentId ?? null,
        text: params.text,
        status: params.status ?? "open",
        author: params.author ?? null,
        links: params.links ?? [],
        beforeId: params.beforeId ?? null,
        afterId: params.afterId ?? null,
      }),
      params.vaultId
    ),
  editOutlineNode: (params: {
    vaultId?: string;
    id: string;
    text: string;
    author?: string;
    expectRev?: string | null;
    /** When given, replaces the item's links in the same save. */
    links?: OutlineLink[];
  }) =>
    mutates(
      invoke<OutlineMutationOutcome>("edit_outline_node", {
        vaultId: params.vaultId ?? null,
        id: params.id,
        text: params.text,
        author: params.author ?? null,
        expectRev: params.expectRev ?? null,
        links: params.links ?? null,
      }),
      params.vaultId
    ),
  addOutlineAttachmentLink: (params: OutlineAttachmentLinkParams, mountedVaultId?: string) =>
    mutates(
      invoke<OutlineMutationOutcome>("add_outline_attachment_link", {
        vaultId: params.vaultId,
        outlineId: params.outlineId,
        id: params.id,
        link: params.link,
      }),
      mountedVaultId
    ),
  /** Remember an outline's wiki page by ID. Stored on the outline, so it syncs with the vault. */
  setOutlinePage: (params: { vaultId: string; outlineId: string; pageId: string }, mountedVaultId?: string) =>
    mutates(
      invoke<OutlineMutationOutcome>("set_outline_page", {
        vaultId: params.vaultId,
        outlineId: params.outlineId,
        pageId: params.pageId,
      }),
      mountedVaultId
    ),
  setOutlineStatus: (params: {
    vaultId?: string;
    id: string;
    status: OutlineStatus;
    author?: string;
    expectRev?: string | null;
  }) =>
    mutates(
      invoke<OutlineMutationOutcome>("set_outline_status", {
        vaultId: params.vaultId ?? null,
        id: params.id,
        status: params.status,
        author: params.author ?? null,
        expectRev: params.expectRev ?? null,
      }),
      params.vaultId
    ),
  moveOutlineNode: (params: {
    vaultId?: string;
    id: string;
    newParentId: string;
    beforeId?: string | null;
    afterId?: string | null;
    author?: string;
    expectRev?: string | null;
  }) =>
    mutates(
      invoke<OutlineMutationOutcome>("move_outline_node", {
        vaultId: params.vaultId ?? null,
        id: params.id,
        newParentId: params.newParentId,
        beforeId: params.beforeId ?? null,
        afterId: params.afterId ?? null,
        author: params.author ?? null,
        expectRev: params.expectRev ?? null,
      }),
      params.vaultId
    ),
  deleteOutlineNode: (id: string, vaultId?: string, author?: string) =>
    mutates(
      invoke<OutlineMutationOutcome>("delete_outline_node", {
        vaultId: vaultId ?? null,
        id,
        author,
      }),
      vaultId
    ),
  restoreOutlineNode: (params: {
    id: string;
    vaultId?: string;
    restoreText?: string | null;
    author?: string;
  }) =>
    mutates(
      invoke<OutlineMutationOutcome>("restore_outline_node", {
        vaultId: params.vaultId ?? null,
        id: params.id,
        restoreText: params.restoreText ?? null,
        author: params.author ?? null,
      }),
      params.vaultId
    ),
  archiveOutlineBranch: (params: {
    nodeId: string;
    vaultId?: string;
    pageName?: string | null;
    author?: string;
  }) =>
    mutates(
      invoke<OutlineArchiveResult>("archive_outline_branch", {
        vaultId: params.vaultId ?? null,
        nodeId: params.nodeId,
        pageName: params.pageName ?? null,
        author: params.author ?? null,
      }),
      params.vaultId
    ),
  getOutlineTimeline: (params: {
    vaultId?: string;
    outlineId?: string | null;
    nodeId?: string | null;
    author?: string | null;
    sinceMs?: number | null;
    conflictsOnly?: boolean;
    limit?: number;
    offset?: number;
  }) =>
    invoke<TimelinePageView>("get_outline_timeline", {
      vaultId: params.vaultId ?? null,
      outlineId: params.outlineId ?? null,
      nodeId: params.nodeId ?? null,
      author: params.author ?? null,
      sinceMs: params.sinceMs ?? null,
      conflictsOnly: params.conflictsOnly ?? false,
      limit: params.limit ?? 50,
      offset: params.offset ?? 0,
    }),
  pruneOutlineRevisions: async (params: {
    vaultId?: string;
    beforeMs?: number | null;
    keepPerNode?: number | null;
    apply?: boolean;
  }) => {
    const r = await invoke<OutlinePruneReport>("prune_outline_revisions", {
      vaultId: params.vaultId ?? null,
      beforeMs: params.beforeMs ?? null,
      keepPerNode: params.keepPerNode ?? null,
      apply: params.apply ?? false,
    });
    if (params.apply && r.applied) notifyMutated(params.vaultId);
    return r;
  },
  searchOutline: (query: string, vaultId?: string, limit = 50) =>
    invoke<OutlineSearchHit[]>("search_outline", {
      vaultId: vaultId ?? null,
      query,
      limit,
    }),

  // sealed secrets (write-only drop-box)
  sealedSecretKeyStatus: () => invoke<SealedKeyStatus>("sealed_secret_key_status"),
  initSealedSecretKey: async (passphrase: string, publishToVaultId?: string) => {
    const r = await invoke<SealedKeyStatus>("init_sealed_secret_key", {
      passphrase,
      publishToVaultId: publishToVaultId ?? null,
    });
    notifyMutated(undefined);
    if (publishToVaultId) notifyMutated(publishToVaultId);
    return r;
  },
  publishSealedSecretKey: (targetVaultId: string) =>
    mutates(invoke<SealedKeyStatus>("publish_sealed_secret_key", { targetVaultId }), targetVaultId),
  listSealedSecrets: (vaultId?: string, nodeId?: string) =>
    invoke<SealedSecretItem[]>("list_sealed_secrets", {
      vaultId: vaultId ?? null,
      nodeId: nodeId ?? null,
    }),
  revealSealedSecret: (secretId: string, vaultId?: string, passphrase?: string) =>
    invoke<UnsealedSecretView>("reveal_sealed_secret", {
      vaultId: vaultId ?? null,
      secretId,
      passphrase: passphrase ?? null,
    }),
  copySealedSecret: (secretId: string, vaultId?: string, passphrase?: string, clearAfterSecs = 30) =>
    invoke<void>("copy_sealed_secret", {
      vaultId: vaultId ?? null,
      secretId,
      passphrase: passphrase ?? null,
      clearAfterSecs,
    }),
  deleteSealedSecret: async (secretId: string, vaultId?: string) => {
    await invoke<void>("delete_sealed_secret", {
      vaultId: vaultId ?? null,
      secretId,
      author: "Owner",
    });
    notifyMutated(undefined);
    if (vaultId) notifyMutated(vaultId);
  },
  moveSealedSecretToPrimary: async (params: {
    secretId: string;
    vaultId?: string;
    targetPageName?: string;
    passphrase?: string;
    author?: string;
  }) => {
    const r = await invoke<MoveSealedSecretResult>("move_sealed_secret_to_primary", {
      vaultId: params.vaultId ?? null,
      secretId: params.secretId,
      targetPageName: params.targetPageName ?? null,
      passphrase: params.passphrase ?? null,
      author: params.author ?? "Owner",
    });
    notifyMutated(undefined);
    if (params.vaultId) notifyMutated(params.vaultId);
    return r;
  },

  // misc
  openUrl: (url: string) => invoke<void>("open_url", { url }),
  platformInfo: () => invoke<PlatformInfo>("platform_info"),
  updateSidebarMenu: (open: boolean, enabled: boolean) => invoke<void>("update_sidebar_menu", { open, enabled }),
  appVersion: () => invoke<string>("app_version"),
  checkForUpdate: () => invoke<UpdateStatus>("check_for_update"),
  installUpdate: () => invoke<void>("install_update"),
  /** Listen for download / install progress while `installUpdate` runs. */
  onUpdateProgress: async (cb: (p: UpdateProgress) => void): Promise<() => void> => {
    const { listen } = await import("@tauri-apps/api/event");
    return listen<UpdateProgress>("update-progress", (e) => cb(e.payload));
  },
};
