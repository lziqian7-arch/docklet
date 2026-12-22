/**
 * The "add an item" surface of a collection.
 *
 * It replaces `window.prompt`, whose dialog is titled with the page origin ("tauri.localhost") and
 * looks like a browser error box sitting on the desktop. This is a normal part of the widget: the
 * same acrylic sheet as the panel, an input that is focused as soon as it appears, and the same
 * keyboard contract as Explorer (Enter / Esc).
 *
 * It is positioned by the parent inside the card's own window, which reserves room for it - a
 * sheet anchored on `<body>` would be clipped by the window edge on a card near the screen border.
 *
 * Accepts anything a collection can hold - a program, a file or a folder - plus a quoted path,
 * which is what Explorer puts on the clipboard ("Copy as path").
 */

import { useEffect, useRef, useState } from "react";
import { api } from "../api";

type Props = {
  folderName: string;
  /** Window-local position; the card's window reserves this space. */
  left: number;
  top: number;
  dragHint?: boolean;
  onSubmit: (paths: string[]) => void;
  onCancel: () => void;
  onPickingChange?: (picking: boolean) => void;
};

export function AddPicker({
  folderName,
  left,
  top,
  dragHint = false,
  onSubmit,
  onCancel,
  onPickingChange,
}: Props) {
  const [value, setValue] = useState("");
  const [over, setOver] = useState(false);
  const [picking, setPicking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const input = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    // The widget is a tool window that never takes focus on its own, so the field cannot rely on
    // the OS to focus it: do it explicitly, after the first paint.
    const t1 = window.setTimeout(() => input.current?.focus(), 20);
    const t2 = window.setTimeout(() => input.current?.focus(), 90);
    return () => {
      window.clearTimeout(t1);
      window.clearTimeout(t2);
    };
  }, []);

  const submit = async () => {
    const clean = value.trim().replace(/^"|"$/g, "");
    if (!clean) return;
    try {
      const info = await api.resolvePath(clean);
      if (!info.exists) {
        setError("找不到该路径，请检查是否输入正确");
        return;
      }
    } catch {
      // Fall through if resolvePath fails unexpectedly.
    }
    setError(null);
    onSubmit([clean]);
  };

  /** Add whatever was dropped / pasted, then close: that is the whole point of the sheet. */
  const addPaths = (paths: string[]) => {
    if (!paths.length) return;
    setError(null);
    onSubmit(paths);
  };

  const highlight = over || dragHint;

  return (
    <div
      className={"adder" + (highlight ? " over" : "")}
      style={{ left, top }}
      onDragOver={(e) => {
        // Accept files dragged out of Explorer. Without preventDefault here the drop never fires
        // (this window is not the drop target), and the drop also must not fall through to the
        // desktop underneath and move the file.
        const hasFiles = Array.from(e.dataTransfer?.types ?? []).includes("Files");
        if (!hasFiles) return;
        e.preventDefault();
        e.dataTransfer.dropEffect = "copy";
        if (!over) setOver(true);
      }}
      onDragLeave={(e) => {
        if (e.currentTarget.contains(e.relatedTarget as Node | null)) return;
        setOver(false);
      }}
      onDrop={(e) => {
        const files = Array.from(e.dataTransfer?.files ?? []);
        const paths = files
          .map((f) => (f as File & { path?: string }).path)
          .filter((p): p is string => !!p);
        // Stop the drop reaching the desktop: dropping a *move*-dragged file there would relocate
        // the user's file, which this widget must never do.
        e.preventDefault();
        e.stopPropagation();
        setOver(false);
        addPaths(paths);
      }}
      onKeyDown={(e) => {
        if (e.key === "Enter") submit();
        else if (e.key === "Escape") onCancel();
        // Keep Escape/Enter away from the panel's own shortcuts while the sheet is up.
        e.stopPropagation();
      }}
    >
      <div className="adder-head">添加到「{folderName}」</div>
      <input
        ref={input}
        className="adder-input"
        value={value}
        spellCheck={false}
        placeholder={"C:\\Windows\\System32\\notepad.exe"}
        onChange={(e) => {
          setValue(e.target.value);
          if (error) setError(null);
        }}
        onPaste={(e) => {
          // Pasting copied files (Explorer "Copy", or Ctrl+C on a desktop icon) puts CF_HDROP
          // on the Windows clipboard; WebView2 File objects do not expose `.path`, so query the
          // native Win32 clipboard via Rust when files are present or plain text is empty.
          const files = Array.from(e.clipboardData?.files ?? []);
          const text = e.clipboardData?.getData("text/plain") ?? "";
          if (files.length > 0 || !text.trim()) {
            const directPaths = files
              .map((f) => (f as File & { path?: string }).path)
              .filter((p): p is string => !!p);
            if (directPaths.length) {
              e.preventDefault();
              addPaths(directPaths);
              return;
            }
            if (files.length > 0 || !text) {
              e.preventDefault();
              api
                .readClipboardFiles()
                .then((clipPaths) => {
                  if (clipPaths.length) addPaths(clipPaths);
                })
                .catch(() => undefined);
            }
          }
        }}
      />
      {error ? (
        <div className="adder-err" role="alert">
          {error}
        </div>
      ) : (
        <div className="adder-hint">
          把程序 / 文件从资源管理器拖进来，或粘贴、直接填路径。
        </div>
      )}
      <div className="adder-drop">
        <span className="adder-drop-hint">拖到这里也可以</span>
      </div>
      <div className="adder-actions">
        <button
          className="adder-btn browse"
          disabled={picking}
          onClick={() => {
            if (picking) return;
            setPicking(true);
            onPickingChange?.(true);
            api
              .pickFiles()
              .then((paths) => {
                if (paths.length) onSubmit(paths);
              })
              .catch(() => undefined)
              .finally(() => {
                setPicking(false);
                onPickingChange?.(false);
              });
          }}
        >
          {picking ? "选择中…" : "浏览文件…"}
        </button>
        <button className="adder-btn" onClick={onCancel}>
          取消
        </button>
        <button className="adder-btn primary" disabled={!value.trim()} onClick={submit}>
          添加
        </button>
      </div>
    </div>
  );
}
