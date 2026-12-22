/** A shell icon for one path, resolved asynchronously and cached for the page's lifetime. */

import { useEffect, useState } from "react";
import { peekIcon, requestIcon } from "../iconStore";

type Props = {
  path: string;
  size: number;
  className?: string;
};

export function AppIcon({ path, size, className }: Props) {
  const initial = peekIcon(path, size);
  const [url, setUrl] = useState<string | null | undefined>(initial);

  useEffect(() => {
    if (!path) {
      setUrl(null);
      return;
    }
    const cached = peekIcon(path, size);
    if (cached !== undefined) {
      setUrl(cached);
      return;
    }
    let alive = true;
    setUrl(undefined);
    requestIcon(path, size, (next) => {
      if (alive) setUrl(next);
    });
    return () => {
      alive = false;
    };
  }, [path, size]);

  if (url) {
    return (
      <img
        className={className}
        src={url}
        width={size}
        height={size}
        alt=""
        draggable={false}
        decoding="sync"
        style={{ width: size, height: size, imageRendering: "-webkit-optimize-contrast" }}
      />
    );
  }

  if (url === null) {
    const file = path.split(/[\\/]/).pop() ?? "";
    const stem = file.replace(/\.[^.]+$/, "").trim();
    const glyph = stem ? stem.charAt(0).toUpperCase() : "?";
    return (
      <span
        className={`${className ?? ""} icon-fallback`}
        style={{
          width: size,
          height: size,
          borderRadius: Math.round(size * 0.22),
          fontSize: Math.max(10, Math.round(size * 0.42)),
        }}
        aria-hidden
      >
        {glyph}
      </span>
    );
  }

  // A quiet placeholder keeps the layout from jumping while the shell answers.
  return (
    <span
      className={`${className ?? ""} icon-placeholder`}
      style={{ width: size, height: size, borderRadius: Math.round(size * 0.22) }}
      aria-hidden
    />
  );
}
