/** Local, per-device order of outlines and tabs. Each storage key names one vault. */

export function orderIds(ids: string[], saved: string[] | null, created?: (id: string) => number | undefined): string[] {
  if (!saved) return [...ids];
  const present = new Set(ids);
  const seen = new Set<string>();
  const out: string[] = [];
  for (const id of saved) {
    if (present.has(id) && !seen.has(id)) {
      out.push(id);
      seen.add(id);
    }
  }
  const added = ids.filter((id) => {
    if (seen.has(id)) return false;
    seen.add(id);
    return true;
  });
  if (created) {
    added.sort((a, b) => (created(a) ?? 0) - (created(b) ?? 0));
  }
  return [...out, ...added];
}

export function moveInOrder(order: string[], id: string, target: string, after: boolean): string[] {
  if (id === target || !order.includes(id) || !order.includes(target)) return order;
  const next = order.filter((x) => x !== id);
  next.splice(next.indexOf(target) + (after ? 1 : 0), 0, id);
  return next;
}

export const outlineOrderKey = (vaultId: string | undefined) =>
  "rvw.outlineOrder." + (vaultId ?? "primary");
export const tabOrderKey = (vaultId: string | undefined) =>
  "rvw.tabOrder." + (vaultId ?? "primary");

const memory = new Map<string, string[]>();

export function readOrder(key: string): string[] | null {
  const cached = memory.get(key);
  if (cached) return cached;
  try {
    const raw = localStorage.getItem(key);
    if (raw == null) return null;
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return null;
    const value = parsed.filter((x): x is string => typeof x === "string");
    memory.set(key, value);
    return value;
  } catch {
    return null;
  }
}

const listeners = new Set<() => void>();
let version = 0;

export function writeOrder(key: string, order: string[] | null): void {
  const prev = readOrder(key);
  if (prev && order && prev.length === order.length && prev.every((x, i) => x === order[i])) return;
  if (!prev && !order) return;
  if (order) memory.set(key, [...order]);
  else memory.delete(key);
  try {
    if (order) localStorage.setItem(key, JSON.stringify(order));
    else localStorage.removeItem(key);
  } catch {
    // Keep the in-memory order when storage is unavailable.
  }
  version++;
  listeners.forEach((l) => l());
}

export function subscribeOrder(listener: () => void): () => void {
  listeners.add(listener);
  const onStorage = (e: StorageEvent) => {
    if (e.key && (e.key.startsWith("rvw.outlineOrder.") || e.key.startsWith("rvw.tabOrder."))) {
      memory.delete(e.key);
      version++;
      listener();
    }
  };
  window.addEventListener("storage", onStorage);
  return () => {
    listeners.delete(listener);
    window.removeEventListener("storage", onStorage);
  };
}

export const orderVersion = () => version;

/** Remember the current order, keeping ids that are temporarily absent (for outlines). */
export function rememberOrder(key: string, current: string[], keepMissing = true): void {
  const saved = readOrder(key);
  if (!keepMissing || !saved) {
    writeOrder(key, current);
    return;
  }
  const present = new Set(current);
  const missing = saved.filter((id) => !present.has(id));
  // Keep deleted or temporarily unavailable ids so a restored outline returns near its old place.
  const merged = [...current];
  if (missing.length) {
    saved.forEach((id, index) => {
      if (!present.has(id)) {
        // Insert after the nearest preceding saved id that is still in the merged list.
        let at = 0;
        for (let i = index - 1; i >= 0; i--) {
          const pos = merged.indexOf(saved[i]);
          if (pos >= 0) {
            at = pos + 1;
            break;
          }
        }
        merged.splice(at, 0, id);
      }
    });
  }
  writeOrder(key, merged);
}

