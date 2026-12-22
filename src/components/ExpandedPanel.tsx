/**
 * The panel that opens beside a collection: every member in a grid, plus inline title renaming.
 */

import { useCallback, useEffect, useRef, useState } from "react";
import type { Folder } from "../types";
import { iconCell, panelShape, type PanelDir } from "../layout";
import { AppIcon } from "./AppIcon";

type Props = {
  folder: Folder;
  icon: number;
  columns: number;
  showLabels: boolean;
  left: number;
  top: number;
  maxWidth?: number;
  maxHeight?: number;
  duration: number;
  collapseDuration?: number;
  dragging: string | null;
  dropIndex: number | null;
  toast?: string | null;
  closing?: boolean;
  dir?: PanelDir;
  externalRenaming?: boolean;
  onPick: (itemId: string) => void;
  onRemove: (itemId: string) => void;
  onAdd: () => void;
  onRename: (name: string) => void;
  onRenamingChange: (active: boolean) => void;
};

export function ExpandedPanel({
  folder,
  icon,
  columns,
  showLabels,
  left,
  top,
  maxWidth,
  maxHeight,
  duration,
  collapseDuration = 150,
  dragging,
  dropIndex,
  toast,
  closing = false,
  dir = "right",
  externalRenaming,
  onPick,
  onRemove,
  onAdd,
  onRename,
  onRenamingChange,
}: Props) {
  const cell = iconCell(icon);
  const count = folder.items.length;
  const shape = panelShape(count + 1, columns, cell, showLabels);
  const cols = shape.cols;
  const track = cell;
  const boxW = maxWidth ? Math.min(shape.w, maxWidth) : shape.w;
  const boxH = maxHeight ? Math.min(shape.h, maxHeight) : shape.h;

  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(folder.name);
  const composing = useRef(false);
  const editingRef = useRef(false);
  editingRef.current = editing;
  const inputRef = useRef<HTMLInputElement | null>(null);
  const focusTimers = useRef<number[]>([]);

  useEffect(
    () => () => {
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

  const enterX = dir === "left" ? "8px" : dir === "right" ? "-8px" : "0px";
  const enterY = dir === "down" ? "-6px" : dir === "up" ? "6px" : "0px";

  return (
    <div
      className="panel"
      data-state={closing ? "closing" : "open"}
      style={
        {
          left,
          top,
          width: boxW,
          height: boxH,
          ["--dur" as string]: Math.min(Math.max(duration, 60), 400) + "ms",
          ["--close-dur" as string]: Math.min(Math.max(collapseDuration, 60), 300) + "ms",
          ["--enter-x" as string]: enterX,
          ["--enter-y" as string]: enterY,
          ["--icon-size" as string]: icon + "px",
        } as unknown as React.CSSProperties
      }
    >
      <div className="panel-head">
        {editing ? (
          <input
            ref={inputRef}
            className="panel-title-input"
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
        ) : (
          <div className="panel-title-wrap" onDoubleClick={startEdit}>
            <span className="panel-title">{folder.name}</span>
            <button
              className="panel-rename-btn"
              onClick={(e) => {
                e.stopPropagation();
                startEdit();
              }}
              aria-label="重命名集合"
            >
              ✎
            </button>
          </div>
        )}
        <span className="panel-count">{count} 项</span>
      </div>
      <div
        className="panel-grid"
        style={{ gridTemplateColumns: `repeat(${cols}, ${track}px)` }}
      >
        {folder.items.map((item, i) => (
          <button
            key={item.id}
            className={
              "panel-item" +
              (item.missing ? " missing" : "") +
              (dragging === item.id ? " dragging" : "") +
              (dropIndex === i && dragging !== item.id ? " drop-target" : "")
            }
            onClick={() => onPick(item.id)}
            onContextMenu={(e) => {
              e.preventDefault();
            }}
          >
            <AppIcon path={item.path} size={icon} className="panel-icon" />
            {item.missing && (
              <span className="missing-dot" aria-hidden>
                !
              </span>
            )}
            {showLabels && <span className="panel-label">{item.name}</span>}
            <span
              role="button"
              className="panel-remove"
              aria-label="从集合移除"
              onClick={(e) => {
                e.stopPropagation();
                onRemove(item.id);
              }}
            >
              ×
            </span>
          </button>
        ))}
        <button className="panel-item add" onClick={onAdd}>
          <span className="add-glyph" aria-hidden>
            +
          </span>
          {showLabels && <span className="panel-label">添加</span>}
        </button>
      </div>
      {toast && (
        <div className="panel-toast" role="status">
          {toast}
        </div>
      )}
    </div>
  );
}
