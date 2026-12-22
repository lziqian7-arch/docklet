/**
 * The category picker of one collection: a preset row plus a custom glyph field.
 */

import { useEffect, useState } from "react";
import { CATEGORY_PRESETS, accentOf } from "../categories";

type Props = {
  glyph: string;
  accent: string;
  disabled?: boolean;
  onPick: (glyph: string, accent: string) => void;
};

export function CategoryPicker({ glyph, accent, disabled, onPick }: Props) {
  const [custom, setCustom] = useState(glyph);

  useEffect(() => {
    setCustom(glyph);
  }, [glyph]);

  return (
    <div className="cat">
      <div className="cat-row">
        {CATEGORY_PRESETS.map((p) => {
          const on = p.glyph === glyph && p.accent === accent;
          return (
            <button
              key={p.key}
              className={on ? "cat-chip on" : "cat-chip"}
              disabled={disabled}
              style={{ borderColor: p.accent, color: on ? "#fff" : p.accent }}
              onClick={() => {
                setCustom(p.glyph);
                onPick(p.glyph, p.accent);
              }}
            >
              <span className="cat-glyph" style={{ background: p.accent }}>
                {p.glyph}
              </span>
              {p.label}
            </button>
          );
        })}
      </div>
      <div className="cat-custom">
        <span className="cat-preview" style={{ background: accentOf(accent) }}>
          {glyph || "·"}
        </span>
        <input
          className="cat-input"
          value={custom}
          maxLength={4}
          placeholder="自定义徽标，如 ⌘ 或 影"
          disabled={disabled}
          onChange={(e) => setCustom(e.target.value)}
          onBlur={() => {
            if (custom !== glyph) onPick(custom, accent);
          }}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              (e.target as HTMLInputElement).blur();
            }
          }}
        />
        {(glyph || accent) && (
          <button
            className="cat-clear"
            disabled={disabled}
            onClick={() => {
              setCustom("");
              onPick("", "");
            }}
          >
            清除徽标
          </button>
        )}
      </div>
    </div>
  );
}
