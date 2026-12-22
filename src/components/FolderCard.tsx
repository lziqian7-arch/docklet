/**
 * One collection on the desktop: two member icons and an "all" cell, on a glass card.
 * Double-click the collection label below the card to rename it directly in place.
 */

import { useCallback, useEffect, useRef, useState } from "react";
import { accentOf, withAlpha } from "../categories";
import { cardSize, iconCell } from "../layout";
import type { Folder } from "../types";
import { AppIcon } from "./AppIcon";

type Props = {
  folder: Folder;
  icon: number;
  showLabels: boolean;
  left: number;
  top: number;
  opacity: number;
  radius: number;
  state: "closed" | "hover" | "open";
  overAll: boolean;
  dragging: boolean;
  dropTarget: boolean;
  toast?: string | null;
  onClickCard: () => void;
  onClickAll: () => void;
  onClickItem: (itemId: string) => void;
  onClickEmpty: () => void;
  onRename: (name: string) => void;
  externalRenaming?: boolean;
  onRenamingChange: (active: boolean) => void;
};

export function FolderCard({
  folder,
  icon,
  showLabels,
  left,
  top,
  opacity,
  radius,
  state,
  overAll,
  dragging,
  dropTarget,
  toast,
  onClickCard,
  onClickAll,
  onClickItem,
  onClickEmpty,
  onRename,
  externalRenaming,
  onRenamingChange,
}: Props) {
  const size = cardSize(icon, showLabels);
  const cell = iconCell(icon);
  const [pressed, setPressed] = useState(false);
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(folder.name);
  const composing = useRef(false);
  const editingRef = useRef(false);
  editingRef.current = editing;
  const inputRef = useRef<HTMLInputElement | null>(null);
  const pressTimer = useRef<number>(0);
  const focusTimers = useRef<number[]>([]);

  const flash = useCallback(() => {
    setPressed(true);
    window.clearTimeout(pressTimer.current);
    pressTimer.current = window.setTimeout(() => setPressed(false), 90);
  }, []);

  useEffect(
    () => () => {
      window.clearTimeout(pressTimer.current);
      for (const id of focusTimers.current) window.clearTimeout(id);
    },
    [],
  );

  useEffect(() => {
    if (!editing) setDraft(folder.name);
  }, [folder.name, editing]);

  const startEdit = useCallback(() => {
    setDraft(folder.name);
    setEditing(true);
    onRenamingChange(true);
    for (const id of focusTimers.current) window.clearTimeout(id);
    const tryFocus = () => {
      if (!editingRef.current) return;
      const el = inputRef.current;
      if (el && document.activeElement !== el) {
        el.focus();
        el.select();
      }
    };
    focusTimers.current = [
      window.setTimeout(tryFocus, 20),
      window.setTimeout(tryFocus, 90),
    ];
  }, [folder.name, onRenamingChange]);

  const commitEdit = useCallback(() => {
    const clean = draft.trim();
    setEditing(false);
    onRenamingChange(false);
    if (clean && clean !== folder.name) {
      onRename(clean);
    } else {
      setDraft(folder.name);
    }
  }, [draft, folder.name, onRename, onRenamingChange]);

  useEffect(() => {
    if (externalRenaming === false && editing) {
      commitEdit();
    }
  }, [externalRenaming, editing, commitEdit]);

  const cancelEdit = useCallback(() => {
    setEditing(false);
    setDraft(folder.name);
    onRenamingChange(false);
  }, [folder.name, onRenamingChange]);

  const shown = folder.items.slice(0, 2);
  const extra = folder.items.slice(2, 6);
  const miniSize = Math.max(14, Math.floor((icon - 6) / 2));
  const total = folder.items.length;

  const glass = 0.22 + 0.44 * Math.max(0, Math.min(1, opacity));
  const style: React.CSSProperties = {
    left,
    top,
    width: size.w,
    height: size.h,
    borderRadius: radius,
    ["--glass" as string]: glass.toFixed(3),
    ["--glass-hover" as string]: (glass + 0.09).toFixed(3),
    ...(folder.accent
      ? { ["--card-accent-ring" as string]: withAlpha(folder.accent, 0.45) }
      : {}),
  } as unknown as React.CSSProperties;

  const cellStyle = (i: number): React.CSSProperties => ({
    width: cell,
    height: size.h - 10,
    left: 4 + i * cell,
  });

  return (
    <div
      className="folder"
      data-state={state}
      data-pressed={pressed ? "1" : "0"}
      data-dragging={dragging ? "1" : "0"}
      data-drop={dropTarget ? "1" : "0"}
      style={style}
      onClick={(e) => {
        if (dragging || e.target !== e.currentTarget) return;
        onClickCard();
      }}
    >
      {shown.map((item, i) => (
        <div
          key={item.id}
          className={"cell" + (item.missing ? " missing" : "")}
          style={cellStyle(i)}
          onClick={(e) => {
            e.stopPropagation();
            if (dragging) return;
            flash();
            onClickItem(item.id);
          }}
        >
          <AppIcon path={item.path} size={icon} className="cell-icon" />
          {item.missing && (
            <span className="missing-dot" aria-hidden>
              !
            </span>
          )}
          {showLabels && <span className="cell-label">{item.name}</span>}
        </div>
      ))}
      {Array.from({ length: Math.max(0, 2 - shown.length) }, (_, idx) => {
        const slot = shown.length + idx;
        return (
          <div
            key={`empty-${slot}`}
            className="cell empty"
            style={cellStyle(slot)}
            onClick={(e) => {
              e.stopPropagation();
              if (dragging) return;
              onClickEmpty();
            }}
          >
            <span className="cell-hint">空</span>
          </div>
        );
      })}
      <div
        className={"cell all" + (overAll ? " active" : "")}
        style={cellStyle(2)}
        onClick={(e) => {
          e.stopPropagation();
          if (dragging) return;
          onClickAll();
        }}
      >
        {extra.length > 0 ? (
          <div className="all-mini-grid" style={{ width: icon, height: icon }} aria-hidden>
            {extra.map((it) => (
              <AppIcon key={it.id} path={it.path} size={miniSize} className="mini-icon" />
            ))}
            {total > 6 && <span className="all-more-pill">+{total - 6}</span>}
          </div>
        ) : (
          <span className="all-glyph" style={{ height: icon }} aria-hidden>
            ⋯
          </span>
        )}
        {showLabels && <span className="cell-label">{total === 0 ? "空" : "全部"}</span>}
      </div>
      {editing ? (
        <div className="card-label editing" onClick={(e) => e.stopPropagation()}>
          <input
            ref={inputRef}
            className="card-label-input"
            value={draft}
            maxLength={24}
            onChange={(e) => setDraft(e.target.value)}
            onCompositionStart={() => {
              composing.current = true;
            }}
            onCompositionEnd={() => {
              composing.current = false;
            }}
            onBlur={commitEdit}
            onKeyDown={(e) => {
              e.stopPropagation();
              if (e.key === "Enter" && !composing.current && !e.nativeEvent.isComposing) {
                commitEdit();
              } else if (e.key === "Escape") {
                cancelEdit();
              }
            }}
          />
        </div>
      ) : (
        <span
          className="card-label"
          onClick={(e) => e.stopPropagation()}
          onDoubleClick={(e) => {
            e.stopPropagation();
            startEdit();
          }}
        >
          {folder.glyph && (
            <span
              className="card-badge"
              style={{ background: accentOf(folder.accent) }}
              aria-hidden
            >
              {folder.glyph}
            </span>
          )}
          {folder.name}
        </span>
      )}
      {toast && (
        <div className="card-toast" role="status">
          {toast}
        </div>
      )}
    </div>
  );
}
