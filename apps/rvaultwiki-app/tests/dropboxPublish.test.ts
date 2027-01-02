import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { parseAst, transformWithOxc } from "vite";
import type { MountedVaultView } from "../src/types";

type Any = any;
const source = (name: string) => readFileSync(new URL("../src/components/" + name, import.meta.url), "utf8");

async function load(name: string, modules: Record<string, Any>) {
  const file = new URL("../src/components/" + name, import.meta.url).pathname;
  const { code } = await transformWithOxc(source(name), name, { lang: "tsx", jsx: { runtime: "automatic" } });
  const edits: { start: number; end: number; text: string }[] = [];
  let count = 0;
  for (const n of (parseAst(code) as Any).body) {
    if (n.type === "ImportDeclaration") {
      const dep = "__module" + count++;
      let text = "const " + dep + " = require(" + JSON.stringify(n.source.value) + ");";
      for (const sp of n.specifiers) {
        if (sp.type === "ImportDefaultSpecifier") text += "const " + sp.local.name + " = " + dep + ".default;";
        else if (sp.type === "ImportNamespaceSpecifier") text += "const " + sp.local.name + " = " + dep + ";";
        else text += "const " + sp.local.name + " = " + dep + "[" + JSON.stringify(sp.imported.name ?? sp.imported.value) + "];";
      }
      edits.push({ start: n.start, end: n.end, text });
    } else if (n.type === "ExportNamedDeclaration" && n.declaration) {
      edits.push({ start: n.start, end: n.declaration.start, text: "" });
    }
  }
  let runnable = code;
  for (const e of edits.sort((x, y) => y.start - x.start)) {
    runnable = runnable.slice(0, e.start) + e.text + runnable.slice(e.end);
  }
  const ctx: Any = {
    require(spec: string) {
      if (spec in modules) return modules[spec];
      throw new Error("Unexpected import " + spec);
    },
  };
  return runInNewContext(runnable + "\n" + name.replace(".tsx", "") + ";", ctx);
}

const jsx = (type: Any, props: Any) => ({ type, props });
const runtime = { jsx, jsxs: jsx, Fragment: "fragment" };

function walk(el: Any): Any[] {
  if (Array.isArray(el)) return el.flatMap(walk);
  if (!el || typeof el !== "object") return [];
  if (typeof el.type === "function") return walk(el.type(el.props));
  return [el, ...walk(el.props?.children)];
}
function text(el: Any): string {
  if (Array.isArray(el)) return el.map(text).join(" ");
  if (el == null || typeof el === "boolean") return "";
  if (typeof el !== "object") return String(el);
  if (typeof el.type === "function") return text(el.type(el.props));
  return text(el.props?.children);
}

function mount(extra: Partial<MountedVaultView> = {}): MountedVaultView {
  return {
    id: "mount-team", shared_vault_id: "team", display_name: "Team", link_prefix: "Team",
    open: true, has_sync: false, error: null, sync_error: null, sync_role: "owner",
    sealed_key_id: null, pending_sealed_secrets: 0, pages: [], outlines: [], ...extra,
  };
}
const key = { has_private_key: true, key_id: "key-1", public_key: "public-1" };
const noKey = { has_private_key: false, key_id: null, public_key: null };

async function panel(props: Any = {}) {
  const calls: string[][] = [];
  const Component = await load("DropboxPublishSettings.tsx", { "react/jsx-runtime": runtime });
  const tree = Component({
    mounts: [], keyStatus: key, onPublish: (id: string, name: string) => calls.push([id, name]), ...props,
  });
  return { tree, calls, buttons: walk(tree).filter((el) => el.type === "button") };
}

test("publishing is visible before mounting, disabled with an explanation", async () => {
  for (const keyStatus of [key, noKey]) {
    const f = await panel({ keyStatus });
    assert.equal(f.buttons.length, 1);
    assert.equal(f.buttons[0].props.disabled, true);
    assert.match(text(f.tree), /Only the public key is published/);
    assert.match(text(f.tree), /mount a shared vault/i);
    if (keyStatus === noKey) assert.match(text(f.tree), /Set up a drop-box keypair/);
  }
});

test("an owner can publish to an open shared vault", async () => {
  const f = await panel({ mounts: [mount()] });
  assert.equal(f.buttons.length, 1);
  assert.equal(f.buttons[0].props.disabled, false);
  f.buttons[0].props.onClick();
  assert.deepEqual(f.calls, [["team", "Team"]]);
});

test("unavailable publishing stays disabled and explains why", async () => {
  const cases: [Any, RegExp][] = [
    [{ mounts: [mount()], keyStatus: noKey }, /Set up a drop-box keypair first/],
    [{ mounts: [mount({ open: false })] }, /not open/],
    [{ mounts: [mount({ sync_role: "member" })] }, /Only the owner/],
    [{ isMemberVault: true, keyStatus: null }, /primary personal vault/],
    [{ loading: true }, /Loading shared vaults/],
  ];
  for (const [props, hint] of cases) {
    const f = await panel(props);
    assert.equal(f.buttons.length, 1);
    assert.equal(f.buttons[0].props.disabled, true);
    assert.match(text(f.tree), hint);
    f.buttons[0].props.onClick?.();
    assert.deepEqual(f.calls, []);
  }
});

test("a published key is shown as published", async () => {
  const f = await panel({ mounts: [mount({ sealed_key_id: "key-1" })] });
  assert.equal(f.buttons.length, 0);
  assert.match(text(f.tree), /Drop-box key published/);
});

async function settings(isMemberVault: boolean) {
  // Render the settings page with loaded state, keeping hook state per call.
  const initial: Any[] = [[], key, false];
  let index = 0;
  const react = {
    useState: (v: Any) => {
      const i = index++;
      return [i < initial.length ? initial[i] : v, () => {}];
    },
    useCallback: (fn: Any) => fn,
    useEffect: () => {},
  };
  const modules: Record<string, Any> = {
    react,
    "react/jsx-runtime": runtime,
    "@tauri-apps/api/event": { listen: async () => () => {} },
    "@tauri-apps/plugin-dialog": { open: async () => null },
    "../api": { backend: {}, errorText: String },
    "./PasswordInput": { PasswordInput: () => null },
  };
  modules["./DropboxPublishSettings"] = {
    DropboxPublishSettings: await load("DropboxPublishSettings.tsx", modules),
  };
  const Component = await load("MountedVaultsSettings.tsx", modules);
  return Component({ isMemberVault, onMountsChanged() {} });
}

test("Shared Mounts settings show the publishing panel first, and disabled for members", async () => {
  const tree = await settings(false);
  const headings = walk(tree).filter((el) => el.type === "h4").map((el) => text(el));
  assert.equal(headings[0], "Sealed Secret Drop-Box Keypair");
  assert.ok(walk(tree).some((el) => el.props?.["aria-label"] === "Publish drop-box key"));
  const member = await settings(true);
  const buttons = walk(member).filter((el) => el.type === "button");
  assert.equal(buttons.length, 1);
  assert.equal(buttons[0].props.disabled, true);
});
