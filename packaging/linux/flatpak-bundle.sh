#!/usr/bin/env bash
# Repackage a LoopCraft Linux tarball as a single-file Flatpak bundle:
#
#   $DIST/loopcraft-<version>-linux-<arch>.flatpak
#
# Usage: packaging/linux/flatpak-bundle.sh [--no-test] [--oci] [TARBALL]
#
# Uses flatpak-builder when available, or falls back to native `flatpak build-finish` +
# `flatpak build-export` + `flatpak build-bundle` when flatpak-builder is not installed on the host.
set -euo pipefail
# shellcheck source=../env.sh
. "$(dirname "${BASH_SOURCE[0]}")/../env.sh"
HERE="$ROOT/packaging/linux"
APP_ID=ai.storyteller.loopcraft
FLATPAK_ID="$APP_ID"
# The remote indexes both app IDs on the stable ref branch; IDs isolate installations.
FLATPAK_BRANCH=stable
if [[ "${LOOPCRAFT_BUILD_CHANNEL:-}" == nightly-v1 || "$VERSION" == *-nightly* ]]; then
  FLATPAK_ID="$APP_ID.nightly"
fi
FLATHUB=https://dl.flathub.org/repo/flathub.flatpakrepo

TEST=1
OCI=0
TARBALL=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --no-test) TEST=0; shift ;;
    --oci) OCI=1; shift ;;
    -h | --help) sed -n '2,10p' "$0"; exit 0 ;;
    -*) echo "unknown argument: $1" >&2; exit 2 ;;
    *) TARBALL="$1"; shift ;;
  esac
done

ARCH="$(uname -m)"
case "$ARCH" in
  x86_64) ;;
  aarch64 | arm64) ARCH=aarch64 ;;
  *) echo "unsupported architecture $ARCH" >&2; exit 2 ;;
esac
BASENAME="loopcraft-$VERSION-linux-$ARCH"
TARBALL="${TARBALL:-$DIST/$BASENAME.tar.gz}"
[[ -f "$TARBALL" ]] || { echo "error: $TARBALL not found (run packaging/linux/package.sh --formats tar first)" >&2; exit 1; }
command -v flatpak >/dev/null || { echo "error: flatpak not found" >&2; exit 1; }

echo "==> LoopCraft $VERSION Flatpak bundle for $ARCH from $(basename "$TARBALL")"

WORK="${WORK:-$CARGO_TARGET_DIR/flatpak-bundle}"
rm -rf "$WORK"
mkdir -p "$WORK/stage"
tar -xzf "$TARBALL" -C "$WORK/stage" --strip-components=1
[[ -x "$WORK/stage/bin/loopcraft" ]] || { echo "error: $TARBALL has no bin/loopcraft" >&2; exit 1; }
if [[ "$FLATPAK_ID" != "$APP_ID" ]]; then
  mv "$WORK/stage/bin/loopcraft" "$WORK/stage/bin/loopcraft-bin"
  cat >"$WORK/stage/bin/loopcraft" <<'WRAPPER'
#!/bin/sh
# Start the compiled nightly-v1 flavor inside the sandbox. The profile is the Launcher's protocol
# and stays in this bundle's own per-app home (ai.storyteller.loopcraft.nightly), never the
# stable bundle's folder; the app refuses a LOOPCRAFT_CONFIG_DIR override.
set -eu
real_bin=/app/libexec/loopcraft
if [ "${1:-}" = "--launch-profile" ] || [ "${1:-}" = "--profile-root" ]; then
  # The Launcher already supplied the protocol: pass its command line through untouched.
  exec "$real_bin" "$@"
fi
if [ "${1:-}" = "--version" ] || [ "${1:-}" = "-V" ]; then
  exec "$real_bin" "$@"
fi
profile_root="${XDG_DATA_HOME:-${HOME:?HOME is required}/.local/share}/loopcraft-nightly"
if [ "${1:-}" = "--" ]; then
  # The caller's own separator stays the only one.
  exec "$real_bin" --launch-profile nightly-v1 --profile-root "$profile_root" "$@"
fi
exec "$real_bin" --launch-profile nightly-v1 --profile-root "$profile_root" -- "$@"
WRAPPER
  chmod 755 "$WORK/stage/bin/loopcraft"
  sed -e "s|^Icon=$APP_ID$|Icon=$FLATPAK_ID|" \
      -e "s|^Name=LoopCraft$|Name=LoopCraft Nightly|" \
      -e 's|^StartupWMClass=.*|StartupWMClass=ai.storyteller.loopcraft.nightly-v1|' \
      -e '/^MimeType=/d' \
      "$WORK/stage/share/applications/$APP_ID.desktop" >"$WORK/stage/share/applications/$FLATPAK_ID.desktop"
  rm -f "$WORK/stage/share/applications/$APP_ID.desktop"
  sed -e "s|<id>$APP_ID</id>|<id>$FLATPAK_ID</id>|g" \
      -e "s|<name>LoopCraft</name>|<name>LoopCraft Nightly</name>|g" \
      -e "s|<launchable type=\"desktop-id\">$APP_ID.desktop</launchable>|<launchable type=\"desktop-id\">$FLATPAK_ID.desktop</launchable>|g" \
      -e "s|<icon type=\"stock\">$APP_ID</icon>|<icon type=\"stock\">$FLATPAK_ID</icon>|g" \
      "$WORK/stage/share/metainfo/$APP_ID.metainfo.xml" >"$WORK/stage/share/metainfo/$FLATPAK_ID.metainfo.xml"
  rm -f "$WORK/stage/share/metainfo/$APP_ID.metainfo.xml"
  mv "$WORK/stage/share/mime/packages/$APP_ID.xml" "$WORK/stage/share/mime/packages/$FLATPAK_ID.xml"
  NIGHTLY_ICON="$ROOT/assets/app-icon/loopcraft-nightly.png"
  if [[ ! -f "$NIGHTLY_ICON" ]]; then
    NIGHTLY_ICON="$ROOT/assets/app-icon/hicolor/256x256/apps/$APP_ID.png"
  fi
  rm -rf "$WORK/stage/share/icons/hicolor"
  install -Dm644 "$NIGHTLY_ICON" \
    "$WORK/stage/share/icons/hicolor/256x256/apps/$FLATPAK_ID.png"
  sed -e "s|ai\.storyteller\.loopcraft|$FLATPAK_ID|g" \
      -e 's|- install -Dm755 bin/loopcraft /app/bin/loopcraft|- install -Dm755 bin/loopcraft-bin /app/libexec/loopcraft\n      - install -Dm755 bin/loopcraft /app/bin/loopcraft|' \
      "$HERE/flatpak/$APP_ID.bundle.yml" >"$WORK/$FLATPAK_ID.yml"
else
  cp "$HERE/flatpak/$APP_ID.bundle.yml" "$WORK/$FLATPAK_ID.yml"
fi

flatpak remote-add --user --if-not-exists flathub "$FLATHUB" 2>/dev/null || true

if command -v flatpak-builder >/dev/null; then
  flatpak-builder --user --install-deps-from=flathub --disable-rofiles-fuse --force-clean \
    --default-branch="$FLATPAK_BRANCH" --repo="$WORK/repo" --state-dir="$WORK/state" "$WORK/build" "$WORK/$FLATPAK_ID.yml"
else
  echo "==> flatpak-builder not found; building Flatpak directory & OSTree repo natively via flatpak"
  BUILD_DIR="$WORK/build"
  rm -rf "$BUILD_DIR"
  flatpak build-init "$BUILD_DIR" "$FLATPAK_ID" org.freedesktop.Platform org.freedesktop.Platform 26.08
  if [[ "$FLATPAK_ID" != "$APP_ID" ]]; then
    install -Dm755 "$WORK/stage/bin/loopcraft-bin" "$BUILD_DIR/files/libexec/loopcraft"
  fi
  install -Dm755 "$WORK/stage/bin/loopcraft" "$BUILD_DIR/files/bin/loopcraft"
  install -Dm755 "$WORK/stage/bin/loopcraft-cli" "$BUILD_DIR/files/bin/loopcraft-cli"
  install -Dm644 "$WORK/stage/share/applications/$FLATPAK_ID.desktop" "$BUILD_DIR/files/share/applications/$FLATPAK_ID.desktop"
  install -Dm644 "$WORK/stage/share/mime/packages/$FLATPAK_ID.xml" "$BUILD_DIR/files/share/mime/packages/$FLATPAK_ID.xml"
  install -Dm644 "$WORK/stage/share/metainfo/$FLATPAK_ID.metainfo.xml" "$BUILD_DIR/files/share/metainfo/$FLATPAK_ID.metainfo.xml"
  mkdir -p "$BUILD_DIR/files/share/icons" "$BUILD_DIR/files/share/doc"
  cp -R "$WORK/stage/share/icons/hicolor" "$BUILD_DIR/files/share/icons/"
  cp -R "$WORK/stage/share/doc/loopcraft" "$BUILD_DIR/files/share/doc/"

  flatpak build-finish "$BUILD_DIR" \
    --command=loopcraft \
    --filesystem=xdg-data/ArtCraft/versions:ro \
    --filesystem=xdg-data/craft-fonts:ro \
    --share=network \
    --talk-name=org.freedesktop.Flatpak \
    --socket=wayland \
    --socket=fallback-x11 \
    --share=ipc \
    --device=dri \
    --socket=pulseaudio \
    --filesystem=xdg-music \
    --filesystem=xdg-documents

  ostree init --mode=archive --repo="$WORK/repo"
  ostree config --repo="$WORK/repo" set core.min-free-space-percent 0
  flatpak build-export "$WORK/repo" "$BUILD_DIR" "$FLATPAK_BRANCH"
fi

OUT="$DIST/$BASENAME.flatpak"
flatpak build-bundle --runtime-repo="$FLATHUB" "$WORK/repo" "$OUT" "$FLATPAK_ID" "$FLATPAK_BRANCH"
echo "wrote $OUT"

if [[ "$OCI" = 1 ]]; then
  OUT_OCI="$DIST/$BASENAME-oci"
  rm -rf "$OUT_OCI"
  flatpak build-bundle --oci "$WORK/repo" "$OUT_OCI" "$FLATPAK_ID" "$FLATPAK_BRANCH"
  echo "wrote OCI layout to $OUT_OCI"
fi

if [[ "$TEST" = 1 ]]; then
  flatpak install --user -y --noninteractive --reinstall "$OUT"
  flatpak info --user "$FLATPAK_ID"
  flatpak run --command=loopcraft-cli "$FLATPAK_ID" --version
  flatpak run --command=sh "$FLATPAK_ID" -c 'ls /app/share/applications /app/share/metainfo /app/share/mime/packages /app/share/icons/hicolor/*/apps'
fi
echo "==> done"
ls -lh "$OUT"
