/** Run: node --test tests/wikiTabs.test.ts */
import test from "node:test";
import assert from "node:assert/strict";
import { readLastOutline, restoreWikiNavigation, withSingleOutline, writeLastOutline } from "../src/lib/wikiTabs.ts";
import type { PersistedExtraTab, UiState } from "../src/types.ts";

const shared: PersistedExtraTab = {
  key: "page:shared:handbook", kind: "page", id: "handbook", title: "Handbook", vault_id: "shared", mount_name: "Community",
};
const garden: PersistedExtraTab = {
  key: "outline:primary:garden", kind: "outline", id: "garden", title: "Garden plan",
};
const workshop: PersistedExtraTab = {
  key: "outline:shared:workshop", kind: "outline", id: "workshop", title: "Workshop list", vault_id: "shared", mount_name: "Community",
};
const state = (extra: Partial<UiState> = {}): UiState => ({
  open_tab_page_ids: ["home", "herbs"],
  active_tab_page_id: "herbs",
  open_extra_tabs: [garden, shared, workshop],
  active_extra_tab_key: null,
  lock_mode: "daily",
  auto_lock_minutes: 10,
  secret_unlock_minutes: 30,
  auto_sync: true,
  ...extra,
});

test("migration keeps wiki pages and shared wiki tabs without reopening inactive outlines", () => {
  const ui = state();
  const original = structuredClone(ui);
  const result = restoreWikiNavigation(ui, null);
  assert.equal(result.migrated, true);
  assert.equal(result.activeKey, null);
  assert.equal(result.outline, null);
  assert.deepEqual(result.extras.map((t) => t.key), [shared.key]);
  assert.equal(result.extras[0].mountName, "Community");
  assert.deepEqual(ui, original);
});

test("an active legacy outline becomes the single main-area outline", () => {
  for (const active of [garden, workshop]) {
    const result = restoreWikiNavigation(state({ active_extra_tab_key: active.key }), null);
    assert.equal(result.activeKey, active.key);
    assert.deepEqual(result.extras.map((t) => t.key), [shared.key, active.key]);
    assert.equal(result.extras.filter((t) => t.kind === "outline").length, 1);
  }
});

test("an active shared wiki page remains active after migration", () => {
  const result = restoreWikiNavigation(state({ active_extra_tab_key: shared.key }), null);
  assert.equal(result.activeKey, shared.key);
  assert.deepEqual(result.extras.map((t) => t.key), [shared.key]);
});

test("missing saved outlines fall back to the wiki and old states still load", () => {
  const missing = restoreWikiNavigation(state({ active_extra_tab_key: "outline:primary:deleted" }), null);
  assert.equal(missing.activeKey, null);
  assert.equal(missing.migrated, true);
  const old = restoreWikiNavigation(state({ open_extra_tabs: undefined, active_extra_tab_key: undefined }), null);
  assert.deepEqual(old.extras, []);
  assert.equal(old.activeKey, null);
  assert.equal(old.migrated, false);
});

test("opening another outline replaces only the previous outline", () => {
  const first = restoreWikiNavigation(state({ active_extra_tab_key: garden.key }), null);
  const second = restoreWikiNavigation(state({ active_extra_tab_key: workshop.key }), null).outline!;
  const next = withSingleOutline(first.extras, second);
  assert.deepEqual(next.map((t) => t.key), [shared.key, workshop.key]);
  assert.equal(withSingleOutline(next, second), next);
  const renamed = withSingleOutline(next, { ...second, title: "New title" });
  assert.equal(renamed[1].title, "New title");
});

test("the last outline is remembered separately for each vault across migration", () => {
  const data = new Map<string, string>();
  const previous = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: {
      getItem: (key: string) => data.get(key) ?? null,
      setItem: (key: string, value: string) => void data.set(key, value),
      removeItem: (key: string) => void data.delete(key),
    },
  });
  try {
    assert.equal(writeLastOutline("one", { id: "workshop", vaultId: "shared", active: true }), true);
    assert.equal(readLastOutline("two"), null);
    const migratedUi = state({ open_extra_tabs: [shared] });
    const restored = restoreWikiNavigation(migratedUi, readLastOutline("one"));
    assert.equal(restored.migrated, false);
    assert.equal(restored.activeKey, workshop.key);
    assert.deepEqual(restored.extras.map((t) => t.key), [shared.key, workshop.key]);

    writeLastOutline("one", { id: "garden", active: false });
    const inactive = restoreWikiNavigation(migratedUi, readLastOutline("one"));
    assert.equal(inactive.activeKey, null);
    assert.equal(inactive.outline?.key, garden.key);

    data.set("rvw.lastOutline.one", "{broken");
    assert.equal(readLastOutline("one"), null);
    writeLastOutline("one", null);
    assert.equal(data.has("rvw.lastOutline.one"), false);
  } finally {
    if (previous) Object.defineProperty(globalThis, "localStorage", previous);
    else Reflect.deleteProperty(globalThis, "localStorage");
  }
});
