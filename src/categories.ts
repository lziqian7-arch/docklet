/**
 * The built-in category presets.
 *
 * Windows 11's "category" view in the Start menu sorts apps with a private database inside the
 * StartMenuExperienceHost appx package; it is not exposed to any API, so we cannot borrow its
 * grouping. What *is* borrowable is the idea: every collection carries a glyph and an accent, so a
 * wall of cards reads as a set of categories at a glance. These presets are the vocabulary the
 * user starts from; nothing stops them typing their own glyph.
 */

export type CategoryPreset = {
  /** Stable key; also used to keep the picker's selection in sync. */
  key: string;
  label: string;
  glyph: string;
  accent: string;
};

export const CATEGORY_PRESETS: CategoryPreset[] = [
  { key: "dev", label: "开发工具", glyph: "⌘", accent: "#4f7cff" },
  { key: "office", label: "办公", glyph: "▤", accent: "#2f9e6e" },
  { key: "chat", label: "社交", glyph: "◍", accent: "#22a3c4" },
  { key: "fun", label: "娱乐", glyph: "▶", accent: "#c4553f" },
  { key: "design", label: "设计", glyph: "◈", accent: "#9a5cd0" },
  { key: "tools", label: "工具", glyph: "⚙", accent: "#8a8f9c" },
  { key: "study", label: "学习", glyph: "✦", accent: "#c99a2e" },
  { key: "media", label: "影音", glyph: "♪", accent: "#d0568f" },
  { key: "game", label: "游戏", glyph: "◆", accent: "#5b8f2e" },
  { key: "other", label: "其他", glyph: "⋯", accent: "#6d7280" },
];

/** Accent the card falls back to when the collection has none of its own. */
export const DEFAULT_ACCENT = "#4f7cff";

/** Accent used by the badge/ring, tolerating an empty setting. */
export function accentOf(accent: string | undefined): string {
  return accent && /^#[0-9a-fA-F]{6}$/.test(accent) ? accent : DEFAULT_ACCENT;
}

/** `#rrggbb` → `rgba(r, g, b, a)`, for the tinted halo behind a badge. */
export function withAlpha(hex: string, alpha: number): string {
  const h = accentOf(hex);
  const r = parseInt(h.slice(1, 3), 16);
  const g = parseInt(h.slice(3, 5), 16);
  const b = parseInt(h.slice(5, 7), 16);
  return `rgba(${r}, ${g}, ${b}, ${alpha})`;
}
