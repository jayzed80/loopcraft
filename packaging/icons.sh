#!/usr/bin/env bash
# Regenerate every app icon file from assets/app-icon/loopcraft.svg (the canonical vector).
#
# Needs: resvg (brew install resvg / cargo install resvg) and cargo. The .ico and .icns are
# packed by `cargo xtask ico` / `cargo xtask icns`, so this runs on any OS. The outputs are
# committed, so builds and packaging never need these tools.
#
#   packaging/icons.sh
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIR="$ROOT/assets/app-icon"
SVG="$DIR/loopcraft.svg"
ID="ai.storyteller.loopcraft"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

command -v resvg >/dev/null || { echo "error: resvg not found (cargo install resvg)" >&2; exit 1; }

render() { resvg -w "$2" -h "$2" "$1" "$3" </dev/null; }

# The tile fills its 512 viewBox edge to edge, which suits Windows and Linux. macOS icons keep
# Apple's grid instead: an 824 px body centred on a 1024 canvas with a transparent margin.
MAC="$TMP/mac.svg"
sed -e 's|<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512">|<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024"><g transform="translate(100 100) scale(1.609375)">|' \
  -e 's|</svg>[[:space:]]*$|</g></svg>|' "$SVG" >"$MAC"
grep -q 'viewBox="0 0 1024 1024"' "$MAC" || { echo "error: unexpected <svg> header in $SVG" >&2; exit 1; }

render "$SVG" 1024 "$DIR/loopcraft-1024.png"
# Runtime window/Dock icon on macOS (apps/loopcraft/src/main.rs embeds it).
render "$MAC" 512 "$DIR/loopcraft-macos-512.png"

# Linux hicolor theme (the 256 px one is also the runtime icon on Windows and Linux).
for s in 16 24 32 48 64 128 256 512; do
  mkdir -p "$DIR/hicolor/${s}x${s}/apps"
  render "$SVG" "$s" "$DIR/hicolor/${s}x${s}/apps/$ID.png"
done
mkdir -p "$DIR/hicolor/scalable/apps"
# QtSvg drops a path whose data is over roughly 250 KB. The traced -small.svg is one 310 KB ink
# path and renders as a flat silhouette in Qt-based launchers, so the scalable icon wraps the
# 512 px render instead.
png="$DIR/hicolor/512x512/apps/$ID.png"
b64="$(base64 <"$png" | tr -d '\n')"
# Qt 5.15's QtSvg reads xlink:href on <image>; newer renderers read href. Keep both.
printf '<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 512 512"><image width="512" height="512" href="data:image/png;base64,%s" xlink:href="data:image/png;base64,%s"/></svg>\n' "$b64" "$b64" \
  >"$DIR/hicolor/scalable/apps/$ID.svg"
# The web app's favicon (trunk copies it into the site): the lighter 1024 px trace, as the master is too heavy.
cp "$DIR/loopcraft-small.svg" "$ROOT/apps/loopcraft-web/favicon.svg"

# Windows .ico (edge to edge) and macOS .icns (Apple grid).
ICO_PNGS=()
for s in 16 20 24 32 40 48 64 128 256; do
  render "$SVG" "$s" "$TMP/ico-$s.png"
  ICO_PNGS+=("$TMP/ico-$s.png")
done
ICNS_PNGS=()
for s in 16 32 64 128 256 512 1024; do
  render "$MAC" "$s" "$TMP/icns-$s.png"
  ICNS_PNGS+=("$TMP/icns-$s.png")
done
# cygpath: a native Windows cargo needs Windows paths for the temp files (Git Bash).
native() { if command -v cygpath >/dev/null; then cygpath -w "$1"; else printf '%s\n' "$1"; fi; }
ICO_ARGS=("$(native "$DIR/loopcraft.ico")")
for p in "${ICO_PNGS[@]}"; do ICO_ARGS+=("$(native "$p")"); done
ICNS_ARGS=("$(native "$DIR/loopcraft.icns")")
for p in "${ICNS_PNGS[@]}"; do ICNS_ARGS+=("$(native "$p")"); done
(cd "$ROOT" && cargo run -q -p xtask -- ico "${ICO_ARGS[@]}" && cargo run -q -p xtask -- icns "${ICNS_ARGS[@]}")
echo "icons written to $DIR"
