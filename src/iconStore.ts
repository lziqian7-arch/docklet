/**
 * Shell icons, fetched once per path+size and kept for the lifetime of the page.
 *
 * Icons arrive as PNG data URLs from the backend (it asks the Windows shell, so they are the very
 * icons Explorer draws, including packaged-store apps). Calls are batched per animation frame so a
 * panel with twenty entries is one round trip burst instead of twenty.
 */

import { api } from "./api";

type Waiter = (url: string | null) => void;

const cache = new Map<string, string>();
const pending = new Map<string, Waiter[]>();
const inFlight = new Set<string>();
let queue: { path: string; size: number }[] = [];
let scheduled = false;

const keyOf = (path: string, size: number) => `${size}|${path.toLowerCase()}`;

function flush(): void {
  scheduled = false;
  const batch = queue;
  queue = [];
  if (batch.length === 0) return;

  const keys = batch.map((r) => keyOf(r.path, r.size));
  for (const k of keys) inFlight.add(k);

  api
    .iconsBatch(batch.map((r) => [r.path, r.size]))
    .then((urls) => {
      for (let i = 0; i < batch.length; i++) {
        const key = keys[i];
        inFlight.delete(key);
        const url = urls[i] ?? null;
        if (url !== null) {
          cache.set(key, url);
        }
        for (const w of pending.get(key) ?? []) w(url);
        pending.delete(key);
      }
    })
    .catch(() => {
      for (const key of keys) {
        inFlight.delete(key);
        for (const w of pending.get(key) ?? []) w(null);
        pending.delete(key);
      }
    });
}

/** Preload icons into memory cache ahead of panel expansion. */
export function preloadIcons(paths: string[], size: number): void {
  for (const p of paths) {
    if (p && !cache.has(keyOf(p, size))) {
      requestIcon(p, size);
    }
  }
}

/** Cached icon, or `undefined` while it is still being fetched. */
export function peekIcon(path: string, size: number): string | null | undefined {
  if (!path) return null;
  return cache.get(keyOf(path, size));
}

/** Request an icon; `cb` fires once it is known (immediately when already cached). */
export function requestIcon(path: string, size: number, cb?: Waiter): void {
  if (!path) {
    cb?.(null);
    return;
  }
  const key = keyOf(path, size);
  const hit = cache.get(key);
  if (hit !== undefined) {
    cb?.(hit);
    return;
  }
  if (cb) {
    const list = pending.get(key) ?? [];
    list.push(cb);
    pending.set(key, list);
  }
  if (!inFlight.has(key) && !queue.some((q) => keyOf(q.path, q.size) === key)) {
    queue.push({ path, size });
  }
  if (!scheduled) {
    scheduled = true;
    requestAnimationFrame(flush);
  }
}
