/**
 * Desktop widget orchestrator and card window renderer.
 *
 * Window roles:
 *  - `main` (no query): Settings manager window.
 *  - `role=panel`: Pre-warmed fixed-size GPU panel window (`PanelHost`).
 *  - `folder=<id>`: Ultra-light card window (`FolderCard`).
 *
 * All screen positioning, monitor detection, hit-testing, and cross-monitor dragging run purely in
 * **physical virtual-screen pixels** using per-monitor DPI metadata from `window_layer::all_monitors`,
 * so cards glide seamlessly between monitors even with mixed scaling (e.g., 150% + 200%).
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, type MonitorInfo } from "./api";
import type { Settings, Snapshot } from "./types";
import {
  CARD_PAD,
  CARD_PAD_BOTTOM,
  cardSize,
  cardWindowBoundsPhys,
  clampCardDragPhys,
  clampCardRestPhys,
  fallbackMonitors,
  iconCell,
  inside,
  monitorForPoint,
  panelShape,
  placeAdderPhys,
  placePanelPhys,
  type Rect,
} from "./layout";
import { preloadIcons } from "./iconStore";
import { FolderCard } from "./components/FolderCard";
import { PanelHost } from "./components/PanelHost";
import { Manager } from "./components/Manager";

type Info = { x: number; y: number; s: number; down: boolean; held?: number; t: number };

const ADDER_W = 340;
const ADDER_H = 212;

export default function App() {
  const { role, cardId } = useMemo(() => {
    try {
      const qs = new URLSearchParams(window.location.search);
      return { role: qs.get("role"), cardId: qs.get("folder") };
    } catch {
      return { role: null, cardId: null };
    }
  }, []);

  if (role === "panel") {
    return <PanelHost />;
  }

  return <CardOrManager cardId={cardId} />;
}

function CardOrManager({ cardId }: { cardId: string | null }) {
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [monitors, setMonitors] = useState<MonitorInfo[]>(() => fallbackMonitors());
  const [ready, setReady] = useState(false);
  const [activePanelFolderId, setActivePanelFolderId] = useState<string | null>(null);
  const [overAll, setOverAll] = useState(false);
  const [dragHint, setDragHint] = useState(false);
  const [isDragging, setIsDragging] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const [previewLeft, setPreviewLeft] = useState(0);
  const [toast, setToast] = useState<string | null>(null);
  const toastTimer = useRef<number>(0);
  const previewTimer = useRef<number>(0);

  useEffect(() => {
    return () => {
      window.clearTimeout(toastTimer.current);
      window.clearInterval(previewTimer.current);
    };
  }, []);

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => {
      toastTimer.current = 0;
      setToast(null);
    }, 2600);
  }, []);

  const refreshMonitors = useCallback(() => {
    api
      .getMonitors()
      .then((list) => {
        if (Array.isArray(list) && list.length > 0) {
          setMonitors(list);
        }
      })
      .catch(() => undefined);
  }, []);

  useEffect(() => {
    if (snapshot?.monitors && snapshot.monitors.length > 0) {
      setMonitors(snapshot.monitors);
    }
  }, [snapshot?.monitors]);

  useEffect(() => {
    window.addEventListener("resize", refreshMonitors);
    let unlisten: (() => void) | undefined;
    let alive = true;
    listen<MonitorInfo[]>("monitors-changed", (e) => {
      if (alive && Array.isArray(e.payload) && e.payload.length > 0) {
        setMonitors(e.payload);
      }
    })
      .then((fn) => {
        if (alive) unlisten = fn;
        else fn();
      })
      .catch(() => undefined);
    return () => {
      alive = false;
      window.removeEventListener("resize", refreshMonitors);
      unlisten?.();
    };
  }, [refreshMonitors]);

  const settings: Settings | undefined = snapshot?.settings;
  const folders = snapshot?.folders ?? [];
  const folder = useMemo(
    () => (cardId ? folders.find((f) => f.id === cardId) : undefined),
    [folders, cardId],
  );
  const folderId = folder?.id ?? null;

  const icon = settings?.previewIconSize ?? 48;
  const showLabels = settings?.showLabels ?? true;
  const cardCssSize = useMemo(() => cardSize(icon, showLabels), [icon, showLabels]);

  const cardPlacement = useMemo(() => {
    if (!folder) return null;
    return clampCardRestPhys(folder.x, folder.y, cardCssSize, monitors);
  }, [folder, cardCssSize, monitors]);

  const open = !!folder && activePanelFolderId === folder.id;

  const winPhys: Rect | null = useMemo(() => {
    if (!cardPlacement) return null;
    return cardWindowBoundsPhys(cardPlacement, cardPlacement.mon.dpr);
  }, [cardPlacement]);

  const stageCssW = cardCssSize.w + 2 * CARD_PAD;
  const stageCssH = cardCssSize.h + CARD_PAD + CARD_PAD_BOTTOM;

  // ---------------------------------------------------------------------------------------------
  // Orchestrator (`main`): ensure any newly created collection gets a card window.
  // ---------------------------------------------------------------------------------------------
  useEffect(() => {
    if (cardId || !snapshot) return;
    const mons = snapshot.monitors?.length ? snapshot.monitors : monitors;
    for (const f of snapshot.folders) {
      const placed = clampCardRestPhys(f.x, f.y, cardCssSize, mons);
      const box = cardWindowBoundsPhys(placed, placed.mon.dpr);
      api.ensureCardWindow(f.id, box.x, box.y, box.w, box.h).catch(() => undefined);
    }
  }, [cardId, snapshot, cardCssSize, monitors]);

  // ---------------------------------------------------------------------------------------------
  // Card window: fixed-size positioning on its monitor (resizes only on DPI / icon size change).
  // ---------------------------------------------------------------------------------------------
  const lastAppliedPhys = useRef<Rect | null>(null);

  useEffect(() => {
    if (!cardId || !ready) return;
    if (!folder || !winPhys) {
      lastAppliedPhys.current = null;
      api.hideSelf().catch(() => undefined);
      return;
    }
    if (isDragging || drag.current?.moved) return;
    const prev = lastAppliedPhys.current;
    if (
      prev &&
      prev.x === winPhys.x &&
      prev.y === winPhys.y &&
      prev.w === winPhys.w &&
      prev.h === winPhys.h
    ) {
      return;
    }
    const sizeChanged = !prev || prev.w !== winPhys.w || prev.h !== winPhys.h;
    lastAppliedPhys.current = winPhys;
    if (sizeChanged) {
      api
        .restateCard(winPhys.x, winPhys.y, winPhys.w, winPhys.h, true, false)
        .catch(() => undefined);
    } else {
      api.fitWindow(winPhys.x, winPhys.y, winPhys.w, winPhys.h).catch(() => undefined);
    }
  }, [cardId, ready, folder, isDragging, winPhys?.x, winPhys?.y, winPhys?.w, winPhys?.h]);

  // Allow keyboard focus ONLY while renaming the card label inline.
  useEffect(() => {
    if (!cardId || !ready) return;
    api.setFocusable(renaming).catch(() => undefined);
  }, [cardId, ready, renaming]);

  // ---------------------------------------------------------------------------------------------
  // Loading + push events
  // ---------------------------------------------------------------------------------------------
  useEffect(() => {
    let alive = true;
    api
      .getState()
      .then((s) => {
        if (alive) setSnapshot(s);
      })
      .catch(() => undefined)
      .finally(() => {
        if (alive) setReady(true);
      });
    return () => {
      alive = false;
    };
  }, []);

  useEffect(() => {
    if (!cardId) return;
    let unlisten: (() => void) | undefined;
    let alive = true;
    listen<string | null>("active-panel-changed", (e) => {
      if (alive) setActivePanelFolderId(e.payload ?? null);
    })
      .then((fn) => {
        if (alive) unlisten = fn;
        else fn();
      })
      .catch(() => undefined);
    return () => {
      alive = false;
      unlisten?.();
    };
  }, [cardId]);

  useEffect(() => {
    if (!cardId || !folderId) return;
    let unlisten: (() => void) | undefined;
    let alive = true;
    listen<{ folder: string; paths: string[] }>("files-dropped", (e) => {
      if (!alive || e.payload.folder !== cardId || !e.payload.paths.length) return;
      api
        .addItems(cardId, e.payload.paths)
        .then(setSnapshot)
        .catch(() => undefined);
    })
      .then((fn) => {
        if (alive) unlisten = fn;
        else fn();
      })
      .catch(() => undefined);
    return () => {
      alive = false;
      unlisten?.();
    };
  }, [cardId, folderId]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    listen<boolean>("drag-hint", (e) => setDragHint(!!e.payload))
      .then((fn) => {
        unlisten = fn;
      })
      .catch(() => undefined);
    return () => unlisten?.();
  }, []);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let alive = true;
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
      .catch(() => undefined);
    return () => {
      alive = false;
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    api.frontendReady().catch(() => undefined);
  }, []);

  // Preload card & mini-grid icons immediately.
  useEffect(() => {
    if (!cardId || !folder || !folder.items.length) return;
    preloadIcons(
      folder.items.slice(0, 6).map((i) => i.path),
      icon,
    );
  }, [cardId, folder?.items, icon]);

  // ---------------------------------------------------------------------------------------------
  // Per-pixel hit-test rects (physical client pixels for WM_NCHITTEST)
  // ---------------------------------------------------------------------------------------------
  useEffect(() => {
    if (!cardId || !ready) return;
    let alive = true;
    const emit = () => {
      if (!alive) return;
      if (!folder) {
        api.setHitRects([]).catch(() => undefined);
        return;
      }
      const k = window.devicePixelRatio > 0 ? window.devicePixelRatio : cardPlacement?.mon.dpr ?? 1;
      const shapes: [number, number, number, number][] = [];
      for (const selector of [".folder", ".card-label"]) {
        const el = document.querySelector(selector);
        if (!el) continue;
        const r = el.getBoundingClientRect();
        if (r.width >= 1 && r.height >= 1) {
          shapes.push([r.left * k, r.top * k, r.width * k, r.height * k]);
        }
      }
      api.setHitRects(shapes).catch(() => undefined);
    };
    const frame = window.requestAnimationFrame(emit);
    const settle = window.setTimeout(emit, 120);
    return () => {
      alive = false;
      window.cancelAnimationFrame(frame);
      window.clearTimeout(settle);
    };
  }, [cardId, ready, folder, renaming, cardPlacement?.mon.dpr, winPhys?.w, winPhys?.h]);

  // ---------------------------------------------------------------------------------------------
  // Hover + pure physical multi-monitor 240 FPS card drag driven by OS cursor stream
  // ---------------------------------------------------------------------------------------------
  const folderRef = useRef(folder);
  folderRef.current = folder;

  const openTimer = useRef<number>(0);
  const wasDown = useRef(false);
  const lastHit = useRef(false);
  const clickLock = useRef(false);
  const dragPauseUntil = useRef(0);
  const suppressClickUntil = useRef(0);

  const drag = useRef<{
    grabFracX: number;
    grabFracY: number;
    fromX: number;
    fromY: number;
    moved: boolean;
    lastPhysX: number;
    lastPhysY: number;
    lastCardW: number;
    lastCardH: number;
  } | null>(null);
  const dragRaf = useRef<number>(0);
  const pendingDragWin = useRef<Rect | null>(null);

  const clearTimers = useCallback(() => {
    window.clearTimeout(openTimer.current);
    openTimer.current = 0;
  }, []);

  const pointerContextRef = useRef({
    folder,
    folders,
    monitors,
    open,
    renaming,
    icon,
    showLabels,
    settings,
    cardCssSize,
    cardPlacement,
  });
  pointerContextRef.current = {
    folder,
    folders,
    monitors,
    open,
    renaming,
    icon,
    showLabels,
    settings,
    cardCssSize,
    cardPlacement,
  };

  const openPanel = useCallback(() => {
    const ctx = pointerContextRef.current;
    const f = ctx.folder;
    const cp = ctx.cardPlacement;
    if (!f || !cp) return;
    const shape = panelShape(
      f.items.length + 1,
      ctx.settings?.iconColumns ?? 4,
      iconCell(ctx.icon),
      ctx.showLabels,
    );
    const placed = placePanelPhys(cp, shape, cp.mon);
    api
      .openPanel({
        folderId: f.id,
        mode: "panel",
        panelX: placed.x,
        panelY: placed.y,
        panelW: placed.w,
        panelH: placed.h,
        cardX: cp.x,
        cardY: cp.y,
        cardW: cp.w,
        cardH: cp.h,
        dir: placed.dir,
      })
      .catch(() => undefined);
  }, []);

  const closePanel = useCallback((byClick = false) => {
    window.clearTimeout(openTimer.current);
    openTimer.current = 0;
    lastHit.current = false;
    clickLock.current = byClick;
    api.closePanel().catch(() => undefined);
    setOverAll(false);
  }, []);

  const openAdder = useCallback(() => {
    if (performance.now() < suppressClickUntil.current) return;
    clearTimers();
    const ctx = pointerContextRef.current;
    const f = ctx.folder;
    const cp = ctx.cardPlacement;
    if (!f || !cp) return;
    const placed = placeAdderPhys(cp, ADDER_W, ADDER_H, cp.mon);
    api
      .openPanel({
        folderId: f.id,
        mode: "adder",
        panelX: placed.x,
        panelY: placed.y,
        panelW: placed.w,
        panelH: placed.h,
        cardX: cp.x,
        cardY: cp.y,
        cardW: cp.w,
        cardH: cp.h,
        dir: "down",
      })
      .catch(() => undefined);
  }, [clearTimers]);

  const launchItem = useCallback(
    (itemId: string) => {
      if (performance.now() < suppressClickUntil.current) return;
      const f = folderRef.current;
      const item = f?.items.find((i) => i.id === itemId);
      if (!item) return;
      api
        .launch(item.path)
        .then(() => {
          if (pointerContextRef.current.open) {
            closePanel(true);
          }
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
    [showToast, closePanel],
  );

  const renameCurrentFolder = useCallback((newName: string) => {
    const f = folderRef.current;
    const clean = newName.trim();
    if (!f || !clean) return;
    api
      .renameFolder(f.id, clean)
      .then(setSnapshot)
      .catch(() => undefined);
  }, []);

  useEffect(() => {
    if (!cardId || !folderId) return;
    let unlisten: (() => void) | undefined;
    let alive = true;

    const flushDragMove = () => {
      dragRaf.current = 0;
      const box = pendingDragWin.current;
      if (!box) return;
      pendingDragWin.current = null;
      lastAppliedPhys.current = box;
      api.moveWindowFast(box.x, box.y, box.w, box.h);
    };

    const onPointer = (p: Info) => {
      const ctx = pointerContextRef.current;
      const f = ctx.folder;
      const cp = ctx.cardPlacement;
      if (!f || !cp) {
        wasDown.current = p.down;
        return;
      }

      const dpr = cp.mon.dpr || 1;
      const cardHit = inside(cp, p.x, p.y, Math.round(2 * dpr));

      if (ctx.renaming) {
        clearTimers();
        const labelRect: Rect = {
          x: cp.x,
          y: cp.y + cp.h,
          w: cp.w,
          h: Math.round(CARD_PAD_BOTTOM * dpr),
        };
        const labelHit = inside(labelRect, p.x, p.y, Math.round(4 * dpr));
        if (p.down && !wasDown.current && !cardHit && !labelHit) {
          setRenaming(false);
        }
        wasDown.current = p.down;
        return;
      }

      const allX = cp.x + Math.round((4 + 2 * iconCell(ctx.icon)) * dpr);
      const onAll = cardHit && p.x >= allX;
      setOverAll((prev) => (prev === onAll ? prev : onAll));

      if (!ctx.open) {
        if (!cardHit) {
          clickLock.current = false;
          if (openTimer.current !== 0) {
            window.clearTimeout(openTimer.current);
            openTimer.current = 0;
          }
          lastHit.current = false;
        } else if (clickLock.current || performance.now() < dragPauseUntil.current) {
          lastHit.current = true;
        } else if (!lastHit.current && !p.down) {
          lastHit.current = true;
          const delay = ctx.settings?.hoverOpenDelay ?? 220;
          openTimer.current = window.setTimeout(() => {
            openTimer.current = 0;
            openPanel();
          }, delay);
        }
      }

      if (p.down) {
        if (openTimer.current !== 0) {
          window.clearTimeout(openTimer.current);
          openTimer.current = 0;
        }
        if (!wasDown.current) {
          wasDown.current = true;
          if (cardHit && !onAll) {
            refreshMonitors();
            const grabFracX = Math.min(Math.max((p.x - cp.x) / cp.w, 0), 1);
            const grabFracY = Math.min(Math.max((p.y - cp.y) / cp.h, 0), 1);
            drag.current = {
              grabFracX,
              grabFracY,
              fromX: p.x,
              fromY: p.y,
              moved: false,
              lastPhysX: cp.x,
              lastPhysY: cp.y,
              lastCardW: cp.w,
              lastCardH: cp.h,
            };
          }
        } else if (drag.current && !drag.current.moved) {
          const d = drag.current;
          const dist = Math.hypot(p.x - d.fromX, p.y - d.fromY);
          const holdDelay = ctx.settings?.dragHoldDelay ?? 220;
          if (dist > 14 * dpr || (dist > 5 * dpr && (p.held ?? 0) >= holdDelay)) {
            d.moved = true;
            suppressClickUntil.current = Number.POSITIVE_INFINITY;
            clearTimers();
            if (ctx.open) closePanel(true);
            setIsDragging(true);
          }
        }

        const d = drag.current;
        if (d && d.moved) {
          const curMon = monitorForPoint(ctx.monitors, p.x, p.y);
          const estW = Math.round(ctx.cardCssSize.w * (curMon.dpr || 1));
          const estH = Math.round(ctx.cardCssSize.h * (curMon.dpr || 1));
          const estX = p.x - d.grabFracX * estW;
          const estY = p.y - d.grabFracY * estH;
          const sizeMon = monitorForPoint(ctx.monitors, estX + estW * 0.5, estY + estH * 0.5);
          const sizeDpr = sizeMon.dpr || 1;
          const cardW = Math.round(ctx.cardCssSize.w * sizeDpr);
          const cardH = Math.round(ctx.cardCssSize.h * sizeDpr);
          const pad = Math.round(CARD_PAD * sizeDpr);
          const padBot = Math.round(CARD_PAD_BOTTOM * sizeDpr);
          const wantX = Math.round(p.x - d.grabFracX * cardW);
          const wantY = Math.round(p.y - d.grabFracY * cardH);
          const clamped = clampCardDragPhys(
            wantX,
            wantY,
            cardW,
            cardH,
            curMon,
            ctx.monitors,
            pad,
            padBot,
          );
          const snapPhys = Math.round(8 * sizeDpr);
          for (const other of ctx.folders) {
            if (other.id === f.id) continue;
            const o = clampCardRestPhys(other.x, other.y, ctx.cardCssSize, ctx.monitors);
            if (Math.abs(clamped.x - o.x) <= snapPhys) clamped.x = o.x;
            if (Math.abs(clamped.y - o.y) <= snapPhys) clamped.y = o.y;
          }
          d.lastPhysX = clamped.x;
          d.lastPhysY = clamped.y;
          d.lastCardW = cardW;
          d.lastCardH = cardH;
          const winBox = cardWindowBoundsPhys(
            { x: clamped.x, y: clamped.y, w: cardW, h: cardH },
            sizeDpr,
          );
          pendingDragWin.current = winBox;
          if (dragRaf.current === 0) {
            dragRaf.current = window.requestAnimationFrame(flushDragMove);
          }
        }
        return;
      }

      if (wasDown.current) {
        wasDown.current = false;
        const d = drag.current;
        drag.current = null;
        if (d && d.moved) {
          if (dragRaf.current) {
            window.cancelAnimationFrame(dragRaf.current);
            dragRaf.current = 0;
          }
          pendingDragWin.current = null;
          const finalPlaced = clampCardRestPhys(
            d.lastPhysX,
            d.lastPhysY,
            ctx.cardCssSize,
            ctx.monitors,
          );
          const finalBox = cardWindowBoundsPhys(finalPlaced, finalPlaced.mon.dpr);
          const prev = lastAppliedPhys.current;
          lastAppliedPhys.current = finalBox;
          if (!prev || prev.w !== finalBox.w || prev.h !== finalBox.h) {
            api
              .restateCard(finalBox.x, finalBox.y, finalBox.w, finalBox.h, true, false)
              .catch(() => undefined);
          } else {
            api.moveWindowFast(finalBox.x, finalBox.y, finalBox.w, finalBox.h);
          }
          suppressClickUntil.current = performance.now() + 300;
          setSnapshot((prevSnap) =>
            prevSnap
              ? {
                  ...prevSnap,
                  folders: prevSnap.folders.map((item) =>
                    item.id === f.id ? { ...item, x: finalPlaced.x, y: finalPlaced.y } : item,
                  ),
                }
              : prevSnap,
          );
          setIsDragging(false);
          api
            .moveFolder(f.id, finalPlaced.x, finalPlaced.y)
            .then(setSnapshot)
            .catch(() => undefined);
          clickLock.current = true;
          lastHit.current = true;
          dragPauseUntil.current = performance.now() + 500;
          clearTimers();
        } else if (suppressClickUntil.current === Number.POSITIVE_INFINITY) {
          suppressClickUntil.current = 0;
        }
      }
    };

    listen<Info>("cursor-moved", (e) => onPointer(e.payload))
      .then((fn) => {
        if (alive) unlisten = fn;
        else fn();
      })
      .catch(() => undefined);

    return () => {
      alive = false;
      if (dragRaf.current) window.cancelAnimationFrame(dragRaf.current);
      unlisten?.();
      clearTimers();
    };
  }, [cardId, folderId, openPanel, closePanel, clearTimers, refreshMonitors]);

  // ---------------------------------------------------------------------------------------------
  // Manager window (`main`)
  // ---------------------------------------------------------------------------------------------
  const startPreview = useCallback(() => {
    api
      .startPreview()
      .then((secs) => {
        window.clearInterval(previewTimer.current);
        setPreviewLeft(secs);
        previewTimer.current = window.setInterval(() => {
          setPreviewLeft((left) => {
            if (left <= 1) {
              window.clearInterval(previewTimer.current);
              previewTimer.current = 0;
            }
            return Math.max(0, left - 1);
          });
        }, 1000);
      })
      .catch(() => undefined);
  }, []);

  if (!ready) return <div className="stage" />;
  if (!cardId) {
    return (
      <Manager
        snapshot={snapshot}
        onSnapshot={setSnapshot}
        previewLeft={previewLeft}
        onPreview={startPreview}
      />
    );
  }
  if (!folder || !cardPlacement || !winPhys) {
    return <div className="stage" />;
  }

  return (
    <div className="stage" style={{ width: `${stageCssW}px`, height: `${stageCssH}px` }}>
      <FolderCard
        folder={folder}
        icon={icon}
        showLabels={showLabels}
        left={CARD_PAD}
        top={CARD_PAD}
        opacity={settings?.cardOpacity ?? 0.72}
        radius={settings?.cardRadius ?? 20}
        state={open ? "open" : overAll ? "hover" : "closed"}
        overAll={overAll}
        dragging={isDragging}
        dropTarget={dragHint}
        toast={!open ? toast : null}
        onClickCard={() => {
          if (performance.now() < suppressClickUntil.current) return;
          if (open) closePanel(true);
          else openPanel();
        }}
        onClickAll={() => {
          if (performance.now() < suppressClickUntil.current) return;
          if (open) closePanel(true);
          else openPanel();
        }}
        onClickItem={launchItem}
        onClickEmpty={openAdder}
        onRename={renameCurrentFolder}
        externalRenaming={renaming}
        onRenamingChange={setRenaming}
      />
    </div>
  );
}
