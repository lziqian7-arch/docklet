import React from "react";
import ReactDOM from "react-dom/client";

import App from "./App";
import { invoke } from "./api";

import "./styles.css";

// Both page kinds are transparent: `main` (the orchestrator) never shows at all, and every
// collection window must let the wallpaper through. The window itself is created with
// `transparent(true)`, so this is real per-pixel transparency, not a painted fake.
document.documentElement.style.background = "transparent";
document.body.style.background = "transparent";

// A crash inside React used to leave an empty page with no trace; report it instead of vanishing.
function report(kind: string, detail: unknown) {
  const text = detail instanceof Error ? `${detail.message}\n${detail.stack ?? ""}` : String(detail);
  invoke("log_ui", { message: `${kind}: ${text}` }).catch(() => undefined);
}

window.addEventListener("error", (e) => report("window error", e.error ?? e.message));
window.addEventListener("unhandledrejection", (e) => report("unhandled rejection", e.reason));

try {
  ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
    <React.StrictMode>
      <App />
    </React.StrictMode>,
  );
} catch (e) {
  report("render failed", e);
}
