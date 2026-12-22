/**
 * Every backend call goes through here.
 *
 * WebView2 deadlocks when several `postMessage` calls leave the same synchronous execution block
 * while React is committing a render: the renderer blocks inside `postMessage` and *all* later
 * invokes stay pending forever. Serialising the queue (one request in flight, each one starting on
 * a fresh macrotask) makes that impossible and costs nothing measurable at this call volume.
 */
import { invoke as rawInvoke } from "@tauri-apps/api/core";
import type { Folder, MonitorInfo, PathInfo, Settings, Snapshot } from "./types";

let chain: Promise<unknown> = Promise.resolve();
const macroQueue: (() => void)[] = [];
const channel = typeof MessageChannel !== "undefined" ? new MessageChannel() : null;
if (channel) {
  channel.port1.onmessage = () => {
    const fn = macroQueue.shift();
    if (fn) fn();
  };
}
const yieldToLoop = () =>
  new Promise<void>((resolve) => {
    if (channel) {
      macroQueue.push(resolve);
      channel.port2.postMessage(null);
    } else {
      setTimeout(resolve, 0);
    }
  });

export function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const run = chain.then(async () => {
    await yieldToLoop();
    return rawInvoke<T>(cmd, args);
  });
  chain = run.catch(() => undefined);
  return run;
}

// Unified zero-`setTimeout(0)` geometry scheduler: coalesces concurrent move/resize ticks to at
// most 1 in-flight IPC so `restate_card` and `fit_window` never execute out of order or hit
// Windows' ~15.6 ms timer clamp during 240 Hz dragging.
type PendingGeom = {
  kind: "move" | "resize";
  x: number;
  y: number;
  w: number;
  h: number;
  raise?: boolean;
};

let geomInFlight = false;
let pendingGeom: PendingGeom | null = null;

function flushGeometry(): void {
  if (geomInFlight || !pendingGeom) return;
  const next = pendingGeom;
  pendingGeom = null;
  geomInFlight = true;
  const call =
    next.kind === "resize"
      ? rawInvoke<void>("restate_card", {
          x: next.x,
          y: next.y,
          w: next.w,
          h: next.h,
          settle: true,
          raise: Boolean(next.raise),
        })
      : rawInvoke<void>("fit_window", {
          x: next.x,
          y: next.y,
          w: next.w,
          h: next.h,
          full: false,
        });
  call
    .catch(() => undefined)
    .finally(() => {
      geomInFlight = false;
      if (pendingGeom) flushGeometry();
    });
}

function scheduleGeometry(
  kind: "move" | "resize",
  x: number,
  y: number,
  w: number,
  h: number,
  raise = false,
): Promise<void> {
  pendingGeom = {
    kind: pendingGeom?.kind === "resize" || kind === "resize" ? "resize" : "move",
    x,
    y,
    w,
    h,
    raise: Boolean(pendingGeom?.raise || raise),
  };
  flushGeometry();
  return Promise.resolve();
}

export type ActivePanelPayload = {
  folderId: string;
  mode: "panel" | "adder";
  panelX: number;
  panelY: number;
  panelW: number;
  panelH: number;
  cardX: number;
  cardY: number;
  cardW: number;
  cardH: number;
  dir: "left" | "right" | "down" | "up";
};

export const api = {
  getState: (forceRefresh = false) =>
    invoke<Snapshot>("get_state", forceRefresh ? { forceRefresh: true } : undefined),
  getMonitors: () => rawInvoke<MonitorInfo[]>("get_monitors"),
  saveSettings: (settings: Settings) => invoke<Snapshot>("save_settings", { settings }),
  moveFolder: (id: string, x: number, y: number) => invoke<Snapshot>("move_folder", { id, x, y }),
  renameFolder: (id: string, name: string) => invoke<Snapshot>("rename_folder", { id, name }),
  /** Category badge and accent colour; empty strings clear them back to the default. */
  setCategory: (id: string, glyph: string, accent: string) =>
    invoke<Snapshot>("set_category", { id, glyph, accent }),
  createFolder: (name: string) => invoke<Snapshot>("create_folder", { name }),
  deleteFolder: (id: string) => invoke<Snapshot>("delete_folder", { id }),
  resolvePath: (path: string) => invoke<PathInfo>("resolve_path", { path }),
  addItems: (id: string, paths: string[]) => invoke<Snapshot>("add_items", { id, paths }),
  removeItem: (id: string, item: string) => invoke<Snapshot>("remove_item", { id, item }),
  removeMissingItems: (id: string) => invoke<Snapshot>("remove_missing_items", { id }),
  /** Move a member to index `to`; the first two members are the ones painted on the card. */
  reorderItem: (id: string, item: string, to: number) =>
    invoke<Snapshot>("reorder_item", { id, item, to }),
  launch: (path: string) => invoke<void>("launch", { path }),
  iconFor: (path: string, size: number) => rawInvoke<string | null>("icon_for", { path, size }),
  iconsBatch: (requests: [string, number][]) =>
    rawInvoke<(string | null)[]>("icons_batch", { requests }),
  pickFiles: () => rawInvoke<string[]>("pick_files"),
  readClipboardFiles: () => rawInvoke<string[]>("read_clipboard_files"),
  arrangeFolders: () => invoke<Snapshot>("arrange_folders"),
  ensureCardWindow: (folderId: string, x: number, y: number, w: number, h: number) =>
    invoke<string>("ensure_card_window", { folderId, x, y, w, h }),
  closeCardFor: (folderId: string) => invoke<void>("close_card_for", { folderId }),
  openPanel: (req: ActivePanelPayload) => rawInvoke<number>("open_panel", { req }),
  closePanel: () => rawInvoke<number>("close_panel"),
  hidePanelIfIdle: (session: number) => rawInvoke<void>("hide_panel_if_idle", { session }),
  getActivePanel: () => rawInvoke<ActivePanelPayload | null>("get_active_panel"),
  fitWindow: (x: number, y: number, w: number, h: number, _full = false) =>
    scheduleGeometry("move", x, y, w, h),
  moveWindowFast: (x: number, y: number, w: number, h: number) =>
    scheduleGeometry("move", x, y, w, h),
  setFocusable: (focusable: boolean) => invoke<void>("set_card_focusable", { focusable }),
  frontendReady: () => invoke<void>("frontend_ready"),
  hideSelf: () => invoke<void>("hide_self"),
  /** Report the page's live interactive shapes (client px) so WM_NCHITTEST lets the rest through. */
  setHitRects: (rects: [number, number, number, number][]) =>
    invoke<void>("set_hit_rects", { rects }),
  /** Physical position/size of this window's client area. */
  clientRect: () => invoke<{ x: number; y: number; w: number; h: number } | null>("client_rect"),
  /** Ask the window manager to re-show this card so its pixels are not dropped (see lib.rs). */
  keepAlive: () => invoke<void>("keep_card_alive"),
  /** Re-state this card's place in the topmost band (a few times a second is plenty). */
  keepAliveTopmost: () => invoke<void>("keep_card_topmost"),
  // Puts the window back on `rect` and re-sizes the web view to the requested client, whether or
  // not WebView2's own resize callback ever fires (it does not on every desktop).
  restateCard: (x: number, y: number, w: number, h: number, _settle = false, raise = false) =>
    scheduleGeometry("resize", x, y, w, h, raise),
  covers: (x: number, y: number, w: number, h: number) => invoke<number>("covers", { x, y, w, h }),
  previewSeconds: () => invoke<number>("preview_seconds"),
  startPreview: () => invoke<number>("start_desktop_preview"),
  autostartEnabled: () => invoke<boolean>("autostart_enabled"),
  setAutostart: (on: boolean) => invoke<boolean>("set_autostart", { on }),
};

export type { Folder, MonitorInfo, PathInfo, Settings, Snapshot };
