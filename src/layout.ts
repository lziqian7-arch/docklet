/**
 * Pure geometry helpers in CSS logical pixels.
 *
 * Conversion to/from physical screen pixels (`* devicePixelRatio`) happens strictly at the
 * native boundary in `App.tsx` so card layout, panel placement, hit-testing, and pointer maths
 * always agree.
 */

import type { MonitorInfo } from "./types";

export type Rect = { x: number; y: number; w: number; h: number };

/** Transparent air around the card glass inside its own window (CSS px). */
export const CARD_PAD = 14;
/** Extra room below the card glass for the category badge + collection label (CSS px). */
export const CARD_PAD_BOTTOM = 30;
/** Spacing between tiles in the expanded panel (CSS px). */
export const PANEL_GAP = 4;
/** Fixed pre-warmed buffer size for the dedicated panel WebView2 window (CSS px). */
export const PANEL_BUF_W = 520;
export const PANEL_BUF_H = 620;

export type PanelDir = "left" | "right" | "down" | "up";

export function iconCell(icon: number): number {
  return icon + 8;
}

/**
 * Three cells inside the glass card: two member icons and an "all" tile (CSS px).
 * At `icon = 48, showLabels = true`, this is `176 x 80` CSS px.
 */
export function cardSize(icon: number, showLabels: boolean): { w: number; h: number } {
  const cell = iconCell(icon);
  return {
    w: 3 * cell + 8,
    h: cell + (showLabels ? 24 : 0),
  };
}

/** Columns and dimensions of the expanded panel in CSS px. */
export function panelShape(count: number, columns: number, cell: number, labels: boolean) {
  const cols = Math.max(1, Math.min(columns, 8, Math.max(1, count)));
  const rows = Math.ceil(Math.max(1, count) / cols);
  const rowH = cell + (labels ? 20 : 0);
  const chrome = 24; // 10px padding * 2 + 1px border * 2 + 2px breathing room
  const headerH = 26;
  return {
    cols,
    w: cols * cell + Math.max(0, cols - 1) * PANEL_GAP + chrome,
    h: rows * rowH + Math.max(0, rows - 1) * PANEL_GAP + chrome + headerH,
  };
}

/**
 * Place the expanded panel beside the card in CSS screen pixels:
 * right -> left -> below (clearing the card label) -> above, clamped into `work` and the
 * fixed pre-warmed panel buffer dimensions.
 */
export function placePanelWithDir(
  card: Rect,
  want: { w: number; h: number },
  work: Rect,
  margin = CARD_PAD,
): Rect & { dir: PanelDir } {
  const gap = 10;
  const maxW = Math.max(120, Math.min(work.w - 2 * margin, PANEL_BUF_W - 2 * margin));
  const maxH = Math.max(120, Math.min(work.h - 2 * margin, PANEL_BUF_H - 2 * margin));
  const box = {
    w: Math.min(want.w, maxW),
    h: Math.min(want.h, maxH),
  };
  const fits = (x: number, y: number) =>
    x >= work.x + margin &&
    y >= work.y + margin &&
    x + box.w <= work.x + work.w - margin &&
    y + box.h <= work.y + work.h - margin;

  const right = card.x + card.w + gap;
  const left = card.x - gap - box.w;
  const below = card.y + card.h + CARD_PAD_BOTTOM + 4;
  const above = card.y - gap - box.h;
  const clampX = (x: number) =>
    Math.max(work.x + margin, Math.min(x, work.x + work.w - margin - box.w));
  const clampY = (y: number) =>
    Math.max(work.y + margin, Math.min(y, work.y + work.h - margin - box.h));

  if (fits(right, card.y)) return { x: right, y: card.y, w: box.w, h: box.h, dir: "right" };
  if (fits(left, card.y)) return { x: left, y: card.y, w: box.w, h: box.h, dir: "left" };
  if (fits(card.x, below)) return { x: card.x, y: below, w: box.w, h: box.h, dir: "down" };
  if (fits(card.x, above)) return { x: card.x, y: above, w: box.w, h: box.h, dir: "up" };

  const spaceRight = work.x + work.w - margin - (card.x + card.w + gap);
  const spaceLeft = card.x - gap - (work.x + margin);
  const dir: PanelDir = spaceRight >= spaceLeft ? "right" : "left";
  return {
    x: clampX(dir === "right" ? right : left),
    y: clampY(card.y),
    w: box.w,
    h: box.h,
    dir,
  };
}

export function placePanel(
  card: Rect,
  want: { w: number; h: number },
  work: Rect,
  margin = CARD_PAD,
): Rect {
  const { x, y, w, h } = placePanelWithDir(card, want, work, margin);
  return { x, y, w, h };
}

export function inside(r: Rect, x: number, y: number, slack = 0): boolean {
  return x >= r.x - slack && x <= r.x + r.w + slack && y >= r.y - slack && y <= r.y + r.h + slack;
}

export function fallbackMonitors(): MonitorInfo[] {
  const scr = window.screen as Screen & { availLeft?: number; availTop?: number };
  const dpr = window.devicePixelRatio > 0 ? window.devicePixelRatio : 1;
  const x = Math.round((scr?.availLeft ?? 0) * dpr);
  const y = Math.round((scr?.availTop ?? 0) * dpr);
  const w = Math.round((scr?.availWidth || 1706) * dpr);
  const h = Math.round((scr?.availHeight || 1020) * dpr);
  return [{ x, y, w, h, monX: x, monY: y, monW: w, monH: h, dpr, primary: true }];
}

export function monitorForPoint(monitors: MonitorInfo[], px: number, py: number): MonitorInfo {
  const list = monitors.length ? monitors : fallbackMonitors();
  for (const m of list) {
    if (px >= m.monX && px < m.monX + m.monW && py >= m.monY && py < m.monY + m.monH) {
      return m;
    }
  }
  let best = list[0];
  let bestDist = Number.POSITIVE_INFINITY;
  for (const m of list) {
    const cx = Math.min(Math.max(px, m.x), m.x + m.w);
    const cy = Math.min(Math.max(py, m.y), m.y + m.h);
    const d2 = (px - cx) * (px - cx) + (py - cy) * (py - cy);
    if (d2 < bestDist) {
      bestDist = d2;
      best = m;
    }
  }
  return best;
}

export function clampCardRestPhys(
  rawX: number,
  rawY: number,
  cardCss: { w: number; h: number },
  monitors: MonitorInfo[],
): Rect & { mon: MonitorInfo } {
  const m0 = monitorForPoint(monitors, rawX + 1, rawY + 1);
  const mon = monitorForPoint(
    monitors,
    rawX + (cardCss.w * m0.dpr) / 2,
    rawY + (cardCss.h * m0.dpr) / 2,
  );
  const w = Math.round(cardCss.w * mon.dpr);
  const h = Math.round(cardCss.h * mon.dpr);
  const pad = Math.round(CARD_PAD * mon.dpr);
  const padBot = Math.round(CARD_PAD_BOTTOM * mon.dpr);
  const minX = mon.x + pad;
  const maxX = Math.max(minX, mon.x + mon.w - w - pad);
  const minY = mon.y + pad;
  const maxY = Math.max(minY, mon.y + mon.h - h - padBot);
  return {
    x: Math.round(Math.min(Math.max(rawX, minX), maxX)),
    y: Math.round(Math.min(Math.max(rawY, minY), maxY)),
    w,
    h,
    mon,
  };
}

export function clampCardDragPhys(
  wantX: number,
  wantY: number,
  cardW: number,
  cardH: number,
  curMon: MonitorInfo,
  monitors: MonitorInfo[],
  pad: number,
  padBot: number,
): { x: number; y: number } {
  const seamTol = 16;
  const y0 = wantY;
  const y1 = wantY + cardH;
  const x0 = wantX;
  const x1 = wantX + cardW;

  let openLeft = false;
  let openRight = false;
  let openTop = false;
  let openBottom = false;

  for (const o of monitors) {
    if (o === curMon) continue;
    const overlapY = Math.min(y1, o.monY + o.monH) > Math.max(y0, o.monY);
    const overlapX = Math.min(x1, o.monX + o.monW) > Math.max(x0, o.monX);
    if (overlapY && Math.abs(o.monX + o.monW - curMon.monX) <= seamTol) openLeft = true;
    if (overlapY && Math.abs(o.monX - (curMon.monX + curMon.monW)) <= seamTol) openRight = true;
    if (overlapX && Math.abs(o.monY + o.monH - curMon.monY) <= seamTol) openTop = true;
    if (overlapX && Math.abs(o.monY - (curMon.monY + curMon.monH)) <= seamTol) openBottom = true;
  }

  let x = wantX;
  let y = wantY;
  if (!openLeft) x = Math.max(x, curMon.x + pad);
  if (!openRight) x = Math.min(x, Math.max(curMon.x + pad, curMon.x + curMon.w - cardW - pad));
  if (!openTop) y = Math.max(y, curMon.y + pad);
  if (!openBottom) y = Math.min(y, Math.max(curMon.y + pad, curMon.y + curMon.h - cardH - padBot));
  return { x: Math.round(x), y: Math.round(y) };
}

export function cardWindowBoundsPhys(cardPhys: Rect, dpr: number): Rect {
  const pad = Math.round(CARD_PAD * dpr);
  const padBot = Math.round(CARD_PAD_BOTTOM * dpr);
  return {
    x: cardPhys.x - pad,
    y: cardPhys.y - pad,
    w: cardPhys.w + 2 * pad,
    h: cardPhys.h + pad + padBot,
  };
}

export function placePanelPhys(
  cardPhys: Rect,
  wantCss: { w: number; h: number },
  mon: MonitorInfo,
): Rect & { dir: PanelDir } {
  const dpr = mon.dpr || 1;
  const relCard: Rect = {
    x: (cardPhys.x - mon.x) / dpr,
    y: (cardPhys.y - mon.y) / dpr,
    w: cardPhys.w / dpr,
    h: cardPhys.h / dpr,
  };
  const relWork: Rect = { x: 0, y: 0, w: mon.w / dpr, h: mon.h / dpr };
  const placed = placePanelWithDir(relCard, wantCss, relWork, CARD_PAD);
  return {
    x: Math.round(mon.x + placed.x * dpr),
    y: Math.round(mon.y + placed.y * dpr),
    w: Math.round(placed.w * dpr),
    h: Math.round(placed.h * dpr),
    dir: placed.dir,
  };
}

export function placeAdderPhys(
  cardPhys: Rect,
  adderW: number,
  adderH: number,
  mon: MonitorInfo,
): Rect {
  const dpr = mon.dpr || 1;
  const relCard: Rect = {
    x: (cardPhys.x - mon.x) / dpr,
    y: (cardPhys.y - mon.y) / dpr,
    w: cardPhys.w / dpr,
    h: cardPhys.h / dpr,
  };
  const workW = mon.w / dpr;
  const workH = mon.h / dpr;
  const belowY = relCard.y + relCard.h + CARD_PAD_BOTTOM + 4;
  const aboveY = relCard.y - adderH - 10;
  const y = belowY + adderH <= workH - CARD_PAD ? belowY : Math.max(CARD_PAD, aboveY);
  const x = Math.min(
    Math.max(relCard.x, CARD_PAD),
    Math.max(CARD_PAD, workW - CARD_PAD - adderW),
  );
  return {
    x: Math.round(mon.x + x * dpr),
    y: Math.round(mon.y + y * dpr),
    w: Math.round(adderW * dpr),
    h: Math.round(adderH * dpr),
  };
}
