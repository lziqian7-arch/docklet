/**
 * Dedicated pre-warmed panel host window (`index.html?role=panel`).
 *
 * Lives at a fixed buffer size (`PANEL_BUF_W × PANEL_BUF_H` CSS px), moves with `SWP_NOSIZE`
 * when summoned by any card, and animates purely on the GPU (`transform` + `opacity`) so
 * expanding/closing runs at full native refresh rate (up to 240 Hz) with zero swapchain resize.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, invoke, type ActivePanelPayload } from "../api";
import {
  PANEL_GAP,
  fallbackMonitors,
  iconCell,
  inside,
  monitorForPoint,
  panelShape,
  placeAdderPhys,
  type Rect,
} from "../layout";
import { preloadIcons } from "../iconStore";
import type { Settings, Snapshot } from "../types";
import { ExpandedPanel } from "./ExpandedPanel";
import { AddPicker } from "./AddPicker";

type Info = { x: number; y: number; s: number; down: boolean; t: number };

type PanelStateEvent = {
  session: number;
  active: ActivePanelPayload | null;
  winX?: number;
  winY?: number;
  bufW?: number;
  bufH?: number;
  dpr?: number;
};

type HostView = {
  session: number;
  active: ActivePanelPayload;
  winX: number;
  winY: number;
  bufW: number;
  bufH: number;
  dpr: number;
};

const ADDER_W = 340;
const ADDER_H = 212;

function panelIndexAt(
  localXCss: number,
  localYCss: number,
  totalTiles: number,
  settings: Settings | undefined,
  scrollTop = 0,
): number | null {
  const icon = settings?.previewIconSize ?? 48;
  const labels = settings?.showLabels ?? true;
  const cell = iconCell(icon);
  const shape = panelShape(totalTiles, settings?.iconColumns ?? 4, cell, labels);
  const cols = shape.cols;
  const rowH = cell + (labels ? 20 : 0);
  const lx = localXCss - 11;
  if (lx < 0 || localYCss < 37) return null;
  const ly = localYCss - 37 + scrollTop;
  const col = Math.floor(lx / (cell + PANEL_GAP));
  const row = Math.floor(ly / (rowH + PANEL_GAP));
  if (col < 0 || col >= cols || row < 0) return null;
  if (lx - col * (cell + PANEL_GAP) > cell) return null;
  if (ly - row * (rowH + PANEL_GAP) > rowH) return null;
  const index = row * cols + col;
  return index >= 0 && index < totalTiles ? index : null;
}

function logListenErr(event: string, err: unknown) {
  invoke("log_ui", { message: `panel listen(${event}) failed: ${String(err)}` }).catch(
    () => undefined,
  );
}

export function PanelHost() {
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [view, setView] = useState<HostView | null>(null);
  const [closing, setClosing] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const [reordering, setReordering] = useState<string | null>(null);
  const [dropIndex, setDropIndex] = useState<number | null>(null);
  const [dragHint, setDragHint] = useState(false);
  const [toast, setToast] = useState<string | null>(null);

  const hideTimer = useRef<number>(0);
  const hideRaf1 = useRef<number>(0);
  const hideRaf2 = useRef<number>(0);
  const closeTimer = useRef<number>(0);
  const toastTimer = useRef<number>(0);
  const wasDown = useRef(false);
  const pickingRef = useRef(false);
  const suppressClickUntil = useRef(0);
  const panelDrag = useRef<{
    id: string;
    index: number;
    fromX: number;
    fromY: number;
    moved: boolean;
  } | null>(null);

  const settings = snapshot?.settings;
  const folder = useMemo(() => {
    if (!view || !snapshot) return undefined;
    return snapshot.folders.find((f) => f.id === view.active.folderId);
  }, [view, snapshot]);

  const icon = settings?.previewIconSize ?? 48;
  const showLabels = settings?.showLabels ?? true;

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => {
      toastTimer.current = 0;
      setToast(null);
    }, 2600);
  }, []);

  const clearTimers = useCallback(() => {
    window.clearTimeout(hideTimer.current);
    window.clearTimeout(closeTimer.current);
    if (hideRaf1.current) window.cancelAnimationFrame(hideRaf1.current);
    if (hideRaf2.current) window.cancelAnimationFrame(hideRaf2.current);
    hideTimer.current = 0;
    closeTimer.current = 0;
    hideRaf1.current = 0;
    hideRaf2.current = 0;
  }, []);

  useEffect(() => {
    return () => {
      clearTimers();
      window.clearTimeout(toastTimer.current);
    };
  }, [clearTimers]);

  // Initial load + state-changed listener + frontendReady
  useEffect(() => {
    let alive = true;
    api
      .getState()
      .then((s) => {
        if (alive) setSnapshot(s);
      })
      .catch(() => undefined);
    api.frontendReady().catch(() => undefined);

    let unlisten: (() => void) | undefined;
    let unMon: (() => void) | undefined;
    listen("state-changed", () => {
      api
        .getState()
        .then((s) => {
          if (alive) setSnapshot(s);
        })
        .catch(() => undefined);
    })
      .then((fn) => {
        if (alive) unlisten = fn;
        else fn();
      })
      .catch((err) => logListenErr("state-changed", err));

    listen<import("../types").MonitorInfo[]>("monitors-changed", (e) => {
      if (!alive || !Array.isArray(e.payload) || e.payload.length === 0) return;
      setSnapshot((prev) => (prev ? { ...prev, monitors: e.payload } : prev));
    })
      .then((fn) => {
        if (alive) unMon = fn;
        else fn();
      })
      .catch((err) => logListenErr("monitors-changed", err));

    return () => {
      alive = false;
      unlisten?.();
      unMon?.();
    };
  }, []);

  // Preload icons for ALL folders so every panel opens with warm decoded icons on frame 0.
  useEffect(() => {
    if (!snapshot) return;
    const allPaths: string[] = [];
    for (const f of snapshot.folders) {
      for (const it of f.items) {
        if (it.path) allPaths.push(it.path);
      }
    }
    if (allPaths.length) {
      preloadIcons(allPaths, snapshot.settings.previewIconSize);
    }
  }, [snapshot]);

  // Listen to backend panel-state updates
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let alive = true;
    listen<PanelStateEvent>("panel-state", (e) => {
      if (!alive) return;
      const p = e.payload;
      if (p.active) {
        window.clearTimeout(hideTimer.current);
        window.clearTimeout(closeTimer.current);
        if (hideRaf1.current) window.cancelAnimationFrame(hideRaf1.current);
        if (hideRaf2.current) window.cancelAnimationFrame(hideRaf2.current);
        hideTimer.current = 0;
        closeTimer.current = 0;
        hideRaf1.current = 0;
        hideRaf2.current = 0;
        setView({
          session: p.session,
          active: p.active,
          winX: p.winX ?? 0,
          winY: p.winY ?? 0,
          bufW: p.bufW ?? 780,
          bufH: p.bufH ?? 930,
          dpr: p.dpr ?? (window.devicePixelRatio || 1),
        });
        setClosing(false);
        setRenaming(false);
        setReordering(null);
        setDropIndex(null);
        panelDrag.current = null;
        wasDown.current = false;
      } else {
        window.clearTimeout(closeTimer.current);
        closeTimer.current = 0;
        setClosing(true);
        setRenaming(false);
        setReordering(null);
        setDropIndex(null);
        panelDrag.current = null;
        const collapseDur = Math.min(
          Math.max(ctxRef.current.settings?.collapseDuration ?? 150, 60),
          300,
        );
        window.clearTimeout(hideTimer.current);
        hideTimer.current = window.setTimeout(() => {
          hideTimer.current = 0;
          setView(null);
          setClosing(false);
          hideRaf1.current = window.requestAnimationFrame(() => {
            hideRaf1.current = 0;
            hideRaf2.current = window.requestAnimationFrame(() => {
              hideRaf2.current = 0;
              api.hidePanelIfIdle(p.session).catch(() => undefined);
            });
          });
        }, collapseDur + 12);
      }
    })
      .then((fn) => {
        if (alive) unlisten = fn;
        else fn();
      })
      .catch((err) => logListenErr("panel-state", err));
    return () => {
      alive = false;
      unlisten?.();
    };
  }, []);

  // Drag hint & files-dropped support
  useEffect(() => {
    let unHint: (() => void) | undefined;
    let unDrop: (() => void) | undefined;
    let alive = true;
    listen<boolean>("drag-hint", (e) => setDragHint(!!e.payload))
      .then((fn) => {
        if (alive) unHint = fn;
        else fn();
      })
      .catch((err) => logListenErr("drag-hint", err));
    listen<{ folder: string; paths: string[] }>("files-dropped", (e) => {
      if (!alive || !e.payload.paths.length) return;
      api
        .addItems(e.payload.folder, e.payload.paths)
        .then((s) => {
          setSnapshot(s);
          api.closePanel().catch(() => undefined);
        })
        .catch(() => undefined);
    })
      .then((fn) => {
        if (alive) unDrop = fn;
        else fn();
      })
      .catch((err) => logListenErr("files-dropped", err));
    return () => {
      alive = false;
      unHint?.();
      unDrop?.();
    };
  }, []);

  // Focusability ONLY for inline rename or AddPicker input
  useEffect(() => {
    const needFocus = !closing && (renaming || view?.active.mode === "adder");
    api.setFocusable(!!needFocus).catch(() => undefined);
  }, [closing, renaming, view?.active.mode]);

  // Report exact interactive hit rects whenever panel layout settles
  useEffect(() => {
    if (!view || closing || !folder) {
      api.setHitRects([]).catch(() => undefined);
      return;
    }
    const { active, winX, winY, dpr } = view;
    const emit = () => {
      const k = window.devicePixelRatio > 0 ? window.devicePixelRatio : dpr;
      const shapes: [number, number, number, number][] = [
        [active.panelX - winX, active.panelY - winY, active.panelW, active.panelH],
      ];
      if (active.mode === "panel") {
        // Also cover the exact gap selector if DOM exists so hover matches pixel-perfectly.
        const el = document.querySelector(".panel");
        if (el) {
          const r = el.getBoundingClientRect();
          if (r.width >= 1 && r.height >= 1) {
            shapes[0] = [r.left * k, r.top * k, r.width * k, r.height * k];
          }
        }
      } else {
        const el = document.querySelector(".adder");
        if (el) {
          const r = el.getBoundingClientRect();
          if (r.width >= 1 && r.height >= 1) {
            shapes[0] = [r.left * k, r.top * k, r.width * k, r.height * k];
          }
        }
      }
      api.setHitRects(shapes).catch(() => undefined);
    };
    const raf = window.requestAnimationFrame(emit);
    const t = window.setTimeout(emit, 100);
    return () => {
      window.cancelAnimationFrame(raf);
      window.clearTimeout(t);
    };
  }, [view, closing, folder]);

  const ctxRef = useRef({ view, folder, settings, closing, renaming });
  ctxRef.current = { view, folder, settings, closing, renaming };

  // Hover keep-open, outside click close, and in-panel reorder drag
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let alive = true;

    const onPointer = (p: Info) => {
      const { view: v, folder: f, settings: s, closing: isClosing, renaming: isRenaming } =
        ctxRef.current;
      if (!v || isClosing || !f) {
        wasDown.current = p.down;
        return;
      }

      const dpr = v.dpr || 1;
      const a = v.active;
      const slack = Math.round(2 * dpr);
      const cardRect: Rect = { x: a.cardX, y: a.cardY, w: a.cardW, h: a.cardH };
      const panelRect: Rect = { x: a.panelX, y: a.panelY, w: a.panelW, h: a.panelH };

      const cardHit = inside(cardRect, p.x, p.y, slack);
      const panelHit = inside(panelRect, p.x, p.y, slack);

      if (a.mode === "adder" || isRenaming || pickingRef.current) {
        window.clearTimeout(closeTimer.current);
        closeTimer.current = 0;
        if (isRenaming && p.down && !wasDown.current && !panelHit) {
          setRenaming(false);
        }
        if (
          a.mode === "adder" &&
          !pickingRef.current &&
          p.down &&
          !wasDown.current &&
          !panelHit &&
          !cardHit
        ) {
          api.closePanel().catch(() => undefined);
        }
        wasDown.current = p.down;
        return;
      }

      // Compute bridge between card and panel in physical pixels so diagonal travel never closes.
      const bx = Math.min(cardRect.x, panelRect.x);
      const by = Math.min(cardRect.y, panelRect.y);
      const bw = Math.max(cardRect.x + cardRect.w, panelRect.x + panelRect.w) - bx;
      const bh = Math.max(cardRect.y + cardRect.h, panelRect.y + panelRect.h) - by;
      const bridgeHit = inside({ x: bx, y: by, w: bw, h: bh }, p.x, p.y, Math.round(12 * dpr));
      const near = cardHit || panelHit || bridgeHit;

      if (!near && !panelDrag.current?.moved) {
        if (closeTimer.current === 0) {
          const after = s?.hoverCloseDelay ?? 320;
          closeTimer.current = window.setTimeout(() => {
            closeTimer.current = 0;
            api.closePanel().catch(() => undefined);
          }, after);
        }
      } else if (closeTimer.current !== 0) {
        window.clearTimeout(closeTimer.current);
        closeTimer.current = 0;
      }

      const localXCss = (p.x - panelRect.x) / dpr;
      const localYCss = (p.y - panelRect.y) / dpr;
      const panelEl = document.querySelector(".panel");
      const scrollTop = panelEl ? panelEl.scrollTop : 0;

      if (p.down) {
        if (!wasDown.current) {
          wasDown.current = true;
          if (!cardHit && !panelHit) {
            api.closePanel().catch(() => undefined);
            return;
          }
          if (panelHit) {
            const idx = panelIndexAt(localXCss, localYCss, f.items.length + 1, s, scrollTop);
            if (idx !== null && idx < f.items.length) {
              panelDrag.current = {
                id: f.items[idx].id,
                index: idx,
                fromX: p.x,
                fromY: p.y,
                moved: false,
              };
            }
          }
        } else if (panelDrag.current && !panelDrag.current.moved) {
          const pd = panelDrag.current;
          if (Math.hypot(p.x - pd.fromX, p.y - pd.fromY) > 6 * dpr) {
            pd.moved = true;
            suppressClickUntil.current = Number.POSITIVE_INFINITY;
            setReordering(pd.id);
          }
        }

        const pd = panelDrag.current;
        if (pd && pd.moved) {
          const to = panelIndexAt(localXCss, localYCss, f.items.length + 1, s, scrollTop);
          const clamped = to === null ? null : Math.min(to, f.items.length - 1);
          setDropIndex((prev) => (prev === clamped ? prev : clamped));
        }
        return;
      }

      if (panelDrag.current) {
        const pd = panelDrag.current;
        panelDrag.current = null;
        if (pd.moved) {
          const to = panelIndexAt(localXCss, localYCss, f.items.length + 1, s, scrollTop);
          if (to !== null && to !== pd.index && to < f.items.length) {
            api
              .reorderItem(f.id, pd.id, to)
              .then(setSnapshot)
              .catch(() => undefined);
          }
          setReordering(null);
          setDropIndex(null);
          suppressClickUntil.current = performance.now() + 260;
        }
      }
      if (wasDown.current) {
        wasDown.current = false;
        if (suppressClickUntil.current === Number.POSITIVE_INFINITY) {
          suppressClickUntil.current = 0;
        }
      }
    };

    listen<Info>("cursor-moved", (e) => onPointer(e.payload))
      .then((fn) => {
        if (alive) unlisten = fn;
        else fn();
      })
      .catch((err) => logListenErr("cursor-moved", err));
    return () => {
      alive = false;
      unlisten?.();
    };
  }, []);

  const launchItem = useCallback(
    (itemId: string) => {
      if (performance.now() < suppressClickUntil.current) return;
      const item = folder?.items.find((i) => i.id === itemId);
      if (!item) return;
      api
        .launch(item.path)
        .then(() => {
          api.closePanel().catch(() => undefined);
        })
        .catch((err) => {
          const text =
            typeof err === "string" && err.trim()
              ? err
              : "无法打开，原文件可能已被移动或删除";
          showToast(text.startsWith("找不到：") ? "原文件已移动或删除，无法打开" : text);
          api.getState(true).then(setSnapshot).catch(() => undefined);
        });
    },
    [folder, showToast],
  );

  const removeItem = useCallback(
    (itemId: string) => {
      if (!folder) return;
      api
        .removeItem(folder.id, itemId)
        .then(setSnapshot)
        .catch(() => undefined);
    },
    [folder],
  );

  const renameFolder = useCallback(
    (name: string) => {
      const clean = name.trim();
      if (!folder || !clean) return;
      api
        .renameFolder(folder.id, clean)
        .then(setSnapshot)
        .catch(() => undefined);
    },
    [folder],
  );

  const switchToAdder = useCallback(() => {
    if (!view || !folder) return;
    const a = view.active;
    const cardPhys: Rect = { x: a.cardX, y: a.cardY, w: a.cardW, h: a.cardH };
    const monitors = snapshot?.monitors?.length ? snapshot.monitors : fallbackMonitors();
    const mon = monitorForPoint(monitors, cardPhys.x + cardPhys.w / 2, cardPhys.y + cardPhys.h / 2);
    const adderPhys = placeAdderPhys(cardPhys, ADDER_W, ADDER_H, mon);
    api
      .openPanel({
        folderId: folder.id,
        mode: "adder",
        panelX: adderPhys.x,
        panelY: adderPhys.y,
        panelW: adderPhys.w,
        panelH: adderPhys.h,
        cardX: cardPhys.x,
        cardY: cardPhys.y,
        cardW: cardPhys.w,
        cardH: cardPhys.h,
        dir: "down",
      })
      .catch(() => undefined);
  }, [view, folder, snapshot?.monitors]);

  const submitAdd = useCallback(
    (paths: string[]) => {
      const clean = paths.map((p) => p.trim().replace(/^"|"$/g, "")).filter(Boolean);
      api.closePanel().catch(() => undefined);
      if (!folder || clean.length === 0) return;
      api
        .addItems(folder.id, clean)
        .then(setSnapshot)
        .catch(() => undefined);
    },
    [folder],
  );

  if (!view || !folder) {
    return <div className="stage" />;
  }

  const dpr = view.dpr || 1;
  const stageW = Math.round(view.bufW / dpr);
  const stageH = Math.round(view.bufH / dpr);
  const localLeft = Math.round((view.active.panelX - view.winX) / dpr);
  const localTop = Math.round((view.active.panelY - view.winY) / dpr);
  const maxPanelW = Math.round(view.active.panelW / dpr);
  const maxPanelH = Math.round(view.active.panelH / dpr);

  return (
    <div
      className="stage"
      data-drop={dragHint ? "1" : "0"}
      style={{ width: `${stageW}px`, height: `${stageH}px` }}
    >
      {view.active.mode === "panel" ? (
        <ExpandedPanel
          key={view.active.folderId}
          folder={folder}
          icon={icon}
          columns={settings?.iconColumns ?? 4}
          showLabels={showLabels}
          left={localLeft}
          top={localTop}
          maxWidth={maxPanelW}
          maxHeight={maxPanelH}
          duration={settings?.expandDuration ?? 180}
          collapseDuration={settings?.collapseDuration ?? 150}
          dragging={reordering}
          dropIndex={dropIndex}
          toast={toast}
          closing={closing}
          dir={view.active.dir}
          externalRenaming={renaming}
          onPick={launchItem}
          onRemove={removeItem}
          onAdd={switchToAdder}
          onRename={renameFolder}
          onRenamingChange={setRenaming}
        />
      ) : (
        <AddPicker
          key={view.active.folderId}
          folderName={folder.name}
          left={localLeft}
          top={localTop}
          dragHint={dragHint}
          onSubmit={submitAdd}
          onCancel={() => api.closePanel().catch(() => undefined)}
          onPickingChange={(picking) => {
            pickingRef.current = picking;
          }}
        />
      )}
    </div>
  );
}
