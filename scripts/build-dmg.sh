#!/usr/bin/env bash
#
# build-dmg.sh — builds TypeUrVoice and packages a styled DMG.
#
# Tauri 2's CLI invokes bundle_dmg.sh with missing arguments (upstream bug),
# so its DMG step always fails with "Not enough arguments". This script runs
# `npm run tauri build` to produce the .app, ignores the expected DMG failure,
# cleans orphan `rw.*.dmg` temp files that pile up after each failed attempt,
# then invokes bundle_dmg.sh directly with the arguments Tauri would have
# passed, producing a proper styled drag-to-Applications installer.
#
# Extra arguments go to `tauri build`.

set -eu

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

APP_NAME="TypeUrVoice"
# Read version from Cargo.toml so we never drift.
VERSION="$(grep '^version' src-tauri/Cargo.toml | head -1 | sed -E 's/version *= *"([^"]+)".*/\1/')"
ARCH="$(uname -m)"  # arm64 on Apple Silicon, x86_64 on Intel
# Tauri names DMGs with aarch64 instead of arm64; keep parity.
[ "$ARCH" = "arm64" ] && ARCH="aarch64"

DMG_NAME="${APP_NAME}_${VERSION}_${ARCH}.dmg"
BUNDLE_DIR="src-tauri/target/release/bundle"
MACOS_DIR="${BUNDLE_DIR}/macos"
DMG_DIR="${BUNDLE_DIR}/dmg"

echo "=== TypeUrVoice DMG builder ==="
echo "Version: ${VERSION}  Arch: ${ARCH}"

# Keep the builder's home directory and checkout path out of the shipped
# binaries (panic locations, __FILE__ strings). Applies to Rust and to the
# C/C++ code built by -sys crates (whisper.cpp).
#
# Rust: CARGO_ENCODED_RUSTFLAGS (0x1f-separated) so a checkout path with
# spaces stays one argument. It overrides RUSTFLAGS, so fold any existing
# RUSTFLAGS words in first.
SEP=$'\x1f'
ENCODED=""
for f in ${RUSTFLAGS:-}; do ENCODED+="${f}${SEP}"; done
ENCODED+="--remap-path-prefix=${ROOT}=.${SEP}--remap-path-prefix=${HOME}=~"
unset RUSTFLAGS
export CARGO_ENCODED_RUSTFLAGS="${ENCODED}"
# C/C++: CMake splits CFLAGS on whitespace, so a path with spaces can't be
# mapped safely — skip it (the home-dir map still applies).
PREFIX_MAP=""
for p in "${ROOT}=." "${HOME}=~"; do
  case "$p" in *[[:space:]]*) echo "note: not prefix-mapping C sources for path with spaces: ${p%=*}" ;;
                *) PREFIX_MAP+=" -ffile-prefix-map=${p}" ;; esac
done
export CFLAGS="${CFLAGS:-} ${PREFIX_MAP}"
export CXXFLAGS="${CXXFLAGS:-} ${PREFIX_MAP}"
export OBJCFLAGS="${OBJCFLAGS:-} ${PREFIX_MAP}"

# 0. Bundled llama-server sidecar (Built-in text processor). No-op when the
# pinned build already exists; Tauri's externalBin step fails without it.
# TYPEURVOICE_DMG_ONLY=1 repackages the existing .app without building
# (e.g. to replace a release's DMG with the exact app that was released).
if [ "${TYPEURVOICE_DMG_ONLY:-0}" != 1 ]; then
echo ""
echo "--- Step 0/3: llama-server sidecar ---"
bash scripts/build-llama-server.sh

# 1. Build the .app via Tauri. The DMG step will fail — we ignore that exit code.
echo ""
echo "--- Step 1/3: Building .app via Tauri (DMG step expected to fail) ---"
set +e
npm run tauri build -- "$@"
set -e
fi

# 2. Sanity-check the .app actually exists. If it doesn't, something other
# than the DMG step failed and we should bail loud.
if [ ! -d "${MACOS_DIR}/${APP_NAME}.app" ]; then
  echo ""
  echo "ERROR: ${MACOS_DIR}/${APP_NAME}.app was not produced."
  echo "The Tauri build failed before reaching the DMG step — check output above."
  exit 1
fi

# 3. Clean orphan temp files that Tauri's failed DMG attempts leave behind.
# They pile up after failed attempts.
orphan_count="$(find "${MACOS_DIR}" -maxdepth 1 -name 'rw.*.dmg' | wc -l | tr -d ' ')"
if [ "${orphan_count}" -gt 0 ]; then
  echo ""
  echo "--- Cleaning ${orphan_count} orphan rw.*.dmg files from prior failed builds ---"
  rm -f "${MACOS_DIR}"/rw.*.dmg
fi

# Also detach any leftover /Volumes/TypeUrVoice mount from an aborted prior attempt.
if mount | grep -q "/Volumes/${APP_NAME}"; then
  echo "Detaching stale /Volumes/${APP_NAME} mount..."
  hdiutil detach "/Volumes/${APP_NAME}" -force >/dev/null 2>&1 || true
fi

# 4. Invoke bundle_dmg.sh directly with Tauri's intended arguments.
# --skip-jenkins skips the AppleScript icon-positioning dance (brittle, and
# the result is functionally identical — a drop-target Applications link).
echo ""
echo "--- Step 2/3: Packaging DMG ---"
cd "${DMG_DIR}"
rm -f "${DMG_NAME}"

# Stage only the .app: anything else in bundle/macos (an updater archive
# from scripts/release.sh, say) would otherwise end up in the DMG.
STAGE="$(mktemp -d "${TMPDIR:-/tmp}/typeurvoice-dmg.XXXXXX")"
trap 'rm -rf "${STAGE}"' EXIT
ditto "../macos/${APP_NAME}.app" "${STAGE}/${APP_NAME}.app"

# No --sandbox-safe: that mode builds the image with `hdiutil makehybrid`,
# which writes Finder information onto every file, and a signed app with
# Finder info fails `codesign --verify --strict`.
bash ./bundle_dmg.sh \
  --volname "${APP_NAME}" \
  --window-pos 200 120 \
  --window-size 600 400 \
  --icon-size 100 \
  --icon "${APP_NAME}.app" 150 190 \
  --app-drop-link 450 190 \
  --skip-jenkins \
  "${DMG_NAME}" \
  "${STAGE}/"

# The app inside the DMG must be exactly what was signed.
MNT="$(mktemp -d "${TMPDIR:-/tmp}/typeurvoice-mnt.XXXXXX")"
hdiutil attach -nobrowse -readonly -mountpoint "${MNT}" "${DMG_NAME}" >/dev/null
DMG_OK=1
[ "$(ls -A "${MNT}" | grep -v '^\.' | sort | tr '\n' ' ')" = "Applications ${APP_NAME}.app " ] || { echo "ERROR: unexpected files in the DMG:"; ls -A "${MNT}"; DMG_OK=0; }
codesign --verify --deep --strict "${MNT}/${APP_NAME}.app" || { echo "ERROR: the app inside the DMG fails codesign --verify --strict."; DMG_OK=0; }
hdiutil detach "${MNT}" >/dev/null 2>&1 || hdiutil detach "${MNT}" -force >/dev/null 2>&1 || true
rmdir "${MNT}" 2>/dev/null || true
[ "${DMG_OK}" = 1 ] || exit 1

# 5. Summary.
echo ""
echo "--- Step 3/3: Done ---"
DMG_PATH="$(cd "$ROOT"; pwd)/${BUNDLE_DIR}/dmg/${DMG_NAME}"
echo "DMG:   ${DMG_PATH}"
echo "Size:  $(ls -lh "${DMG_PATH}" | awk '{print $5}')"
echo "SHA-256:"
shasum -a 256 "${DMG_PATH}"
