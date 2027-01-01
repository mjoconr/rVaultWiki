/** Run: node --test tests/deletePage.test.ts */
import test from "node:test";
import assert from "node:assert/strict";
import {
  deletePageError,
  mountsWithoutPage,
  performDeletePage,
  withoutDeletedPageTab,
  type DeletePageContext,
  type DeleteTarget,
} from "../src/lib/deletePage.ts";
import type { MountedVaultView, OpenTab, PageRef, VaultInfo } from "../src/types.ts";

const ref = (id: string): PageRef => ({ id, display_name: id, modified_at: 0, no_autolink: false });

function fixture() {
  let primary: PageRef[] = [ref("home"), ref("shared-id"), ref("notes")];
  let mounts: MountedVaultView[] = ["team", "other"].map((id) => ({
    id,
    shared_vault_id: id,
    display_name: id,
    link_prefix: id,
    open: true,
    has_sync: false,
    error: null,
    sync_error: null,
    sync_role: null,
    sealed_key_id: null,
    pending_sealed_secrets: 0,
    default_page_id: "shared-id",
    pages: [ref("shared-id"), ref("keep")],
    outlines: [],
  }));
  let tabs: OpenTab[] = [
    { key: "page:team:shared-id", kind: "page", id: "shared-id", vaultId: "team", title: "Shared" },
    { key: "page:other:shared-id", kind: "page", id: "shared-id", vaultId: "other", title: "Shared" },
    { key: "outline:team:shared-id", kind: "outline", id: "shared-id", vaultId: "team", title: "Outline" },
    { key: "page:primary:shared-id", kind: "page", id: "shared-id", title: "Shared" },
  ];
  let primaryTabs = ["home", "shared-id"];
  let view: string | null = "shared-id";
  const calls: { id: string; vaultId?: string }[] = [];
  const errors: string[] = [];
  let deletionError: unknown = null;
  let refreshError: unknown = null;
  let openError: unknown = null;
  let stored = new Set(["primary", "team", "other"].map((v) => v + ":shared-id"));

  const ctx: DeletePageContext = {
    deletePage: async (id, vaultId) => {
      calls.push({ id, vaultId });
      if (deletionError) throw deletionError;
      if (!stored.delete((vaultId ?? "primary") + ":" + id)) throw "not found: page " + id;
      return { vault_id: vaultId ?? "primary", default_page_id: "home" } as VaultInfo;
    },
    removeLocally: (target) => {
      if (target.vaultId) mounts = mountsWithoutPage(mounts, target);
      else {
        primary = primary.filter((p) => p.id !== target.id);
        primaryTabs = primaryTabs.filter((id) => id !== target.id);
      }
      tabs = withoutDeletedPageTab(tabs, target);
      view = null;
    },
    refresh: async () => {
      if (refreshError) throw refreshError;
      if (calls[calls.length - 1].vaultId) {
        const vid = calls[calls.length - 1].vaultId!;
        mounts = mounts.map((m) =>
          m.shared_vault_id === vid
            ? { ...m, pages: m.pages.filter((p) => p.id !== "shared-id" || stored.has(vid + ":shared-id")) }
            : m,
        );
      }
    },
    openNext: async () => {
      if (openError) throw openError;
      view = "home";
    },
    error: (m) => errors.push(m),
  };
  return {
    ctx, calls, errors,
    state: () => ({ primary, mounts, tabs, primaryTabs, view, stored }),
    failDelete: (e: unknown) => { deletionError = e; },
    failRefresh: (e: unknown) => { refreshError = e; },
    failOpen: (e: unknown) => { openError = e; },
  };
}

const mounted: DeleteTarget = { id: "shared-id", vaultId: "team", title: "Shared notes" };

test("deleting a mounted page updates that vault's sidebar and closes only its tab", async () => {
  const f = fixture();
  assert.equal(await performDeletePage(mounted, f.ctx), true);
  const s = f.state();
  assert.deepEqual(f.calls, [{ id: "shared-id", vaultId: "team" }]);
  assert.deepEqual(s.mounts[0].pages.map((p) => p.id), ["keep"]);
  assert.equal(s.mounts[0].default_page_id, "keep");
  assert.deepEqual(s.mounts[1].pages.map((p) => p.id), ["shared-id", "keep"]);
  assert.deepEqual(s.primary.map((p) => p.id), ["home", "shared-id", "notes"]);
  assert.deepEqual(s.tabs.map((t) => t.key), ["page:other:shared-id", "outline:team:shared-id", "page:primary:shared-id"]);
  assert.equal(s.view, "home");
  assert.deepEqual(f.errors, []);
});

test("deleting a primary page updates the primary sidebar and tabs", async () => {
  const f = fixture();
  assert.equal(await performDeletePage({ id: "shared-id", title: "Notes" }, f.ctx), true);
  const s = f.state();
  assert.deepEqual(f.calls, [{ id: "shared-id", vaultId: undefined }]);
  assert.deepEqual(s.primary.map((p) => p.id), ["home", "notes"]);
  assert.deepEqual(s.primaryTabs, ["home"]);
  assert.equal(s.mounts[0].pages.length, 2);
  assert.ok(!s.tabs.some((t) => t.key === "page:primary:shared-id"));
  assert.ok(s.tabs.some((t) => t.key === "page:team:shared-id"));
  assert.deepEqual(f.errors, []);
});

test("a failed delete keeps the page, sidebar and tabs and shows a plain error", async () => {
  const f = fixture();
  const before = structuredClone(f.state());
  f.failDelete("not found: page 12345678-1234-1234-1234-123456789abc");
  assert.equal(await performDeletePage(mounted, f.ctx), false);
  assert.deepEqual(f.state(), before);
  assert.deepEqual(f.errors, [
    "Couldn't delete “Shared notes”. The page couldn't be found in its shared vault.",
  ]);
});

test("the deleted page leaves the sidebar even if refreshing afterwards fails", async () => {
  const f = fixture();
  f.failRefresh(new Error("database error"));
  assert.equal(await performDeletePage(mounted, f.ctx), true);
  assert.deepEqual(f.state().mounts[0].pages.map((p) => p.id), ["keep"]);
  assert.equal(f.state().view, "home");
  assert.equal(f.errors.length, 1);
  assert.match(f.errors[0], /was deleted, but the page list couldn't be refreshed/);
});

test("an error opening the next page does not report that the delete failed", async () => {
  const f = fixture();
  f.failOpen("Page not found");
  assert.equal(await performDeletePage(mounted, f.ctx), true);
  assert.equal(f.errors.length, 1);
  assert.match(f.errors[0], /was deleted, but another page couldn't be opened/);
});

test("delete errors explain locked vaults and hide internal details", () => {
  assert.match(deletePageError("Vault is locked", mounted), /locked.*Unlock/);
  assert.match(deletePageError("Mounted vault is not open", mounted), /shared vault isn't open/);
  const generic = deletePageError("database error: sqlite code 11", mounted);
  assert.equal(generic, "Couldn't delete “Shared notes”. Check that the vault is unlocked and try again.");
});
