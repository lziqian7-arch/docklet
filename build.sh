#!/usr/bin/env bash
# Build docklet-app reliably.
# Tauri caches the embedded frontend in target/release/build/<pkg>/out/tauri-codegen-assets
# and only regenerates it when build.rs re-runs; touching src/lib.rs alone rebuilds rust but
# keeps the *old* web bundle, which is extremely confusing while debugging the frontend.
set -e
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"

taskkill //F //IM docklet-app.exe >/dev/null 2>&1 || true

echo "[1/3] vite build"
npx tsc --noEmit
npm run build

echo "[2/3] drop cached embedded assets"
cd src-tauri
# Tauri keeps several layers of cached frontend state (tauri-codegen-assets, app-manifest,
# resource.lib, and the codegen out dir itself). Removing only the assets lets a stale
# manifest silently re-embed the *old* web bundle, which looks like "my Rust change does
# nothing". Wipe the whole build-script out dir and the fingerprint so build.rs must re-run.
rm -rf target/release/build/docklet-app-*/out \
       target/release/build/docklet-app-*/.fingerprint \
       target/release/.fingerprint/docklet-app-*
touch build.rs

echo "[3/3] cargo build --release"
cargo build --release 2>&1 | tail -2
ls -la --time-style=+%H:%M:%S target/release/docklet-app.exe
