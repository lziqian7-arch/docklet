/** Shared types mirroring the Rust snapshot. */

export type Item = {
  id: string;
  name: string;
  path: string;
  missing?: boolean;
};

export type Folder = {
  id: string;
  name: string;
  x: number;
  y: number;
  items: Item[];
  /** Emoji/short text badge on the card, like the glyph of a Start-menu category. */
  glyph: string;
  /** `#rrggbb` accent for the badge and the card's hover ring; empty = default. */
  accent: string;
};

export type Settings = {
  previewIconSize: number;
  showLabels: boolean;
  iconColumns: number;
  hoverOpenDelay: number;
  hoverCloseDelay: number;
  dragHoldDelay: number;
  expandDuration: number;
  collapseDuration: number;
  cardOpacity: number;
  cardRadius: number;
};

export type MonitorInfo = {
  x: number;
  y: number;
  w: number;
  h: number;
  monX: number;
  monY: number;
  monW: number;
  monH: number;
  dpr: number;
  primary: boolean;
};

export type Snapshot = {
  folders: Folder[];
  settings: Settings;
  monitors?: MonitorInfo[];
};

export type PathInfo = {
  path: string;
  name: string;
  kind: string;
  exists: boolean;
  shortcutTarget?: string | null;
  shortcutArgs?: string | null;
};
