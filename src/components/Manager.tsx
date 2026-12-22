/**
 * The management page, shown in the `main` window (tray -> 打开设置).
 *
 * All rename, create, and delete actions use inline React controls rather than `window.prompt`
 * or `window.confirm` so Windows never shows `tauri.localhost` native browser modals.
 */

import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../api";
import { accentOf } from "../categories";
import type { Settings, Snapshot } from "../types";
import { AppIcon } from "./AppIcon";
import { CategoryPicker } from "./CategoryPicker";

type Props = {
  snapshot: Snapshot | null;
  onSnapshot: (s: Snapshot) => void;
  previewLeft: number;
  onPreview: () => void;
};

const PREVIEW_ICON = 32;

export function Manager({ snapshot, onSnapshot, previewLeft, onPreview }: Props) {
  const [busyIds, setBusyIds] = useState<Set<string>>(() => new Set());
  const [picking, setPicking] = useState(false);
  const [autostart, setAutostart] = useState(false);
  const [showSettings, setShowSettings] = useState(false);

  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameText, setRenameText] = useState("");
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);

  const [creating, setCreating] = useState(false);
  const [newName, setNewName] = useState("");
  const saveTimer = useRef<number>(0);

  useEffect(() => () => window.clearTimeout(saveTimer.current), []);

  const reload = useCallback(() => {
    api
      .getState(true)
      .then(onSnapshot)
      .catch(() => undefined);
  }, [onSnapshot]);

  useEffect(() => {
    let alive = true;
    let unlisten: (() => void) | undefined;
    api
      .autostartEnabled()
      .then((v) => {
        if (alive) setAutostart(v);
      })
      .catch(() => undefined);
    listen<boolean>("autostart-changed", (e) => {
      if (alive) setAutostart(!!e.payload);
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

  const isBusy = (id: string) => busyIds.has(id);

  const act = useCallback(
    (id: string, run: () => Promise<Snapshot>) => {
      setBusyIds((prev) => {
        const next = new Set(prev);
        next.add(id);
        return next;
      });
      run()
        .then(onSnapshot)
        .catch(() => undefined)
        .finally(() => {
          setBusyIds((prev) => {
            if (!prev.has(id)) return prev;
            const next = new Set(prev);
            next.delete(id);
            return next;
          });
        });
    },
    [onSnapshot],
  );

  const folders = snapshot?.folders ?? [];
  const settings = snapshot?.settings;

  const updateSettings = useCallback(
    (patch: Partial<Settings>, debounced = false) => {
      if (!snapshot) return;
      const next: Settings = { ...snapshot.settings, ...patch };
      onSnapshot({ ...snapshot, settings: next });
      window.clearTimeout(saveTimer.current);
      if (debounced) {
        saveTimer.current = window.setTimeout(() => {
          api.saveSettings(next).then(onSnapshot).catch(() => undefined);
        }, 120);
      } else {
        api.saveSettings(next).then(onSnapshot).catch(() => undefined);
      }
    },
    [snapshot, onSnapshot],
  );

  const submitRename = (id: string) => {
    const clean = renameText.trim();
    setRenamingId(null);
    if (clean) {
      act(id, () => api.renameFolder(id, clean));
    }
  };

  const submitCreate = () => {
    const clean = newName.trim();
    setCreating(false);
    setNewName("");
    if (clean) {
      act("new", () => api.createFolder(clean));
    }
  };

  return (
    <div className="mgr">
      <header className="mgr-head">
        <div>
          <h1>桌面集合</h1>
          <p>
            每个集合是桌面上的一张卡片：左边两个是你最常用的程序，第三格是「全部」。
            鼠标停在卡片上（或点一下）会展开完整列表，点图标直接打开程序。
          </p>
        </div>
        <div className="mgr-head-btns">
          <button
            className="mgr-head-btn"
            disabled={isBusy("arrange") || folders.length === 0}
            onClick={() => act("arrange", () => api.arrangeFolders())}
          >
            一键整理排版
          </button>
          <button className="mgr-preview" onClick={onPreview} disabled={previewLeft > 0}>
            {previewLeft > 0 ? `预览中… ${previewLeft}s` : "在桌面上预览"}
          </button>
        </div>
      </header>

      {settings && (
        <section className="mgr-settings-box">
          <button
            className="mgr-settings-toggle"
            onClick={() => setShowSettings((v) => !v)}
          >
            <span>外观与交互设置</span>
            <span className="mgr-settings-summary">
              图标 {settings.previewIconSize}px · {settings.iconColumns} 列 · 透明度{" "}
              {Math.round(settings.cardOpacity * 100)}% {showSettings ? "▾" : "▸"}
            </span>
          </button>
          {showSettings && (
            <div className="mgr-settings">
              <div className="mgr-setting-row">
                <span className="mgr-setting-label">卡片透明度</span>
                <input
                  type="range"
                  min={25}
                  max={95}
                  value={Math.round(settings.cardOpacity * 100)}
                  onChange={(e) =>
                    updateSettings({ cardOpacity: Number(e.target.value) / 100 }, true)
                  }
                />
                <span className="mgr-setting-val">
                  {Math.round(settings.cardOpacity * 100)}%
                </span>
              </div>
              <div className="mgr-setting-row">
                <span className="mgr-setting-label">卡片圆角</span>
                <input
                  type="range"
                  min={8}
                  max={28}
                  value={Math.round(settings.cardRadius)}
                  onChange={(e) =>
                    updateSettings({ cardRadius: Number(e.target.value) }, true)
                  }
                />
                <span className="mgr-setting-val">{Math.round(settings.cardRadius)}px</span>
              </div>
              <div className="mgr-setting-row">
                <span className="mgr-setting-label">图标尺寸</span>
                <div className="mgr-seg">
                  {[40, 48, 56].map((sz) => (
                    <button
                      key={sz}
                      className={settings.previewIconSize === sz ? "on" : ""}
                      onClick={() => updateSettings({ previewIconSize: sz })}
                    >
                      {sz}px
                    </button>
                  ))}
                </div>
              </div>
              <div className="mgr-setting-row">
                <span className="mgr-setting-label">展开列数</span>
                <div className="mgr-seg">
                  {[3, 4, 5, 6].map((cols) => (
                    <button
                      key={cols}
                      className={settings.iconColumns === cols ? "on" : ""}
                      onClick={() => updateSettings({ iconColumns: cols })}
                    >
                      {cols} 列
                    </button>
                  ))}
                </div>
              </div>
              <div className="mgr-setting-row">
                <span className="mgr-setting-label">悬停展开延迟</span>
                <div className="mgr-seg">
                  {[120, 220, 350, 500].map((ms) => (
                    <button
                      key={ms}
                      className={settings.hoverOpenDelay === ms ? "on" : ""}
                      onClick={() => updateSettings({ hoverOpenDelay: ms })}
                    >
                      {ms}ms
                    </button>
                  ))}
                </div>
              </div>
              <div className="mgr-setting-row">
                <span className="mgr-setting-label">图标名称标签</span>
                <label className="mgr-check">
                  <input
                    type="checkbox"
                    checked={settings.showLabels}
                    onChange={(e) => updateSettings({ showLabels: e.target.checked })}
                  />
                  显示程序名称
                </label>
              </div>
            </div>
          )}
        </section>
      )}

      <div className="mgr-list">
        {folders.length === 0 && (
          <div className="mgr-empty">
            还没有集合。点下面的「新建集合」建一个，然后把程序拖进它的添加框。
          </div>
        )}
        {folders.map((f) => (
          <section className="mgr-card" key={f.id}>
            <div className="mgr-card-head">
              {renamingId === f.id ? (
                <div className="mgr-inline-form">
                  <input
                    className="mgr-inline-input"
                    value={renameText}
                    autoFocus
                    onChange={(e) => setRenameText(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && !e.nativeEvent.isComposing) submitRename(f.id);
                      else if (e.key === "Escape") setRenamingId(null);
                    }}
                  />
                  <button
                    className="primary-sm"
                    disabled={!renameText.trim() || isBusy(f.id)}
                    onClick={() => submitRename(f.id)}
                  >
                    保存
                  </button>
                  <button onClick={() => setRenamingId(null)}>取消</button>
                </div>
              ) : (
                <span
                  className="mgr-name clickable"
                  onDoubleClick={() => {
                    setConfirmDeleteId(null);
                    setRenamingId(f.id);
                    setRenameText(f.name);
                  }}
                >
                  {f.glyph && (
                    <span className="mgr-badge" style={{ background: accentOf(f.accent) }}>
                      {f.glyph}
                    </span>
                  )}
                  {f.name}
                  <span className="mgr-count">{f.items.length} 个程序</span>
                </span>
              )}
              <span className="mgr-pos">
                位置 {Math.round(f.x)}, {Math.round(f.y)}
              </span>
            </div>

            <div className="mgr-items">
              {f.items.length === 0 && <span className="mgr-none">这个集合还是空的</span>}
              {f.items.map((it) => (
                <span
                  className={"mgr-item" + (it.missing ? " missing" : "")}
                  key={it.id}
                >
                  <AppIcon path={it.path} size={PREVIEW_ICON} className="mgr-icon" />
                  <span className="mgr-item-name">{it.name}</span>
                  {it.missing && <span className="mgr-missing-tag">已失效</span>}
                  <button
                    className="mgr-item-remove"
                    aria-label={`移除 ${it.name}`}
                    disabled={isBusy(f.id)}
                    onClick={() => act(f.id, () => api.removeItem(f.id, it.id))}
                  >
                    ×
                  </button>
                </span>
              ))}
            </div>

            <CategoryPicker
              glyph={f.glyph}
              accent={f.accent}
              disabled={isBusy(f.id)}
              onPick={(glyph, accent) => act(f.id, () => api.setCategory(f.id, glyph, accent))}
            />

            <div className="mgr-actions">
              <button
                disabled={isBusy(f.id) || picking}
                onClick={() => {
                  if (picking) return;
                  setPicking(true);
                  api
                    .pickFiles()
                    .then((paths) => {
                      if (paths.length) act(f.id, () => api.addItems(f.id, paths));
                    })
                    .catch(() => undefined)
                    .finally(() => setPicking(false));
                }}
              >
                {picking ? "选择中…" : "+ 添加程序"}
              </button>
              <button
                disabled={isBusy(f.id)}
                onClick={() => {
                  setConfirmDeleteId(null);
                  setRenamingId(f.id);
                  setRenameText(f.name);
                }}
              >
                重命名
              </button>
              {(() => {
                const missingCount = f.items.filter((i) => i.missing).length;
                return missingCount > 0 ? (
                  <button
                    className="warn"
                    disabled={isBusy(f.id)}
                    onClick={() => act(f.id, () => api.removeMissingItems(f.id))}
                  >
                    清理失效项 ({missingCount})
                  </button>
                ) : null;
              })()}
              {confirmDeleteId === f.id ? (
                <span className="mgr-inline-form">
                  <span className="mgr-confirm-text">确认删除「{f.name}」？（不删原程序）</span>
                  <button
                    className="danger"
                    disabled={isBusy(f.id)}
                    onClick={() => {
                      setConfirmDeleteId(null);
                      act(f.id, () => api.deleteFolder(f.id));
                    }}
                  >
                    确认删除
                  </button>
                  <button onClick={() => setConfirmDeleteId(null)}>取消</button>
                </span>
              ) : (
                <button
                  className="danger"
                  disabled={isBusy(f.id)}
                  onClick={() => {
                    setRenamingId(null);
                    setConfirmDeleteId(f.id);
                  }}
                >
                  删除集合
                </button>
              )}
            </div>
          </section>
        ))}
      </div>

      <footer className="mgr-foot">
        {creating ? (
          <div className="mgr-inline-form">
            <input
              className="mgr-inline-input"
              value={newName}
              placeholder="输入集合名称"
              autoFocus
              onChange={(e) => setNewName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.nativeEvent.isComposing) submitCreate();
                else if (e.key === "Escape") setCreating(false);
              }}
            />
            <button
              className="primary"
              disabled={!newName.trim() || isBusy("new")}
              onClick={submitCreate}
            >
              创建
            </button>
            <button onClick={() => setCreating(false)}>取消</button>
          </div>
        ) : (
          <button
            className="primary"
            onClick={() => {
              setNewName(`集合 ${folders.length + 1}`);
              setCreating(true);
            }}
          >
            新建集合
          </button>
        )}
        <button onClick={reload}>刷新</button>
        <label className="mgr-check">
          <input
            type="checkbox"
            checked={autostart}
            onChange={(e) => {
              const on = e.target.checked;
              api
                .setAutostart(on)
                .then(setAutostart)
                .catch(() => setAutostart(!on));
            }}
          />
          开机自动启动
        </label>
        <span className="mgr-hint">
          添加程序：把 exe 或快捷方式直接拖进卡片，或点空位 / 「+」。
        </span>
      </footer>
    </div>
  );
}
