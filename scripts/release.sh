#!/usr/bin/env bash
#
# release.sh — build a signed TypeUrVoice release that installed copies can
# update to (tauri-plugin-updater, GitHub Releases).
#
#   npm run release -- 0.2.0 [--notes "What changed"] [--publish]
#
# 1. Sets the version in Cargo.toml, tauri.conf.json and package.json.
# 2. Runs scripts/build-dmg.sh, then packs the .app as TypeUrVoice.app.tar.gz
#    and signs it with the updater key (Tauri's own archive step never runs:
#    it comes after the DMG step that always fails).
# 3. Collects the DMG, the archive and latest.json (what installed copies
#    read) in src-tauri/target/release/github-release/v<version>/.
# 4. With --publish: creates GitHub release v<version> with those files.
#    Without it, prints the command so you can check the files first.
#
# Needs:
#   - the updater key: TAURI_SIGNING_PRIVATE_KEY_PATH (default
#     ~/.tauri/typeurvoice-updater.key), its password in
#     TAURI_SIGNING_PRIVATE_KEY_PASSWORD (asked for at the start otherwise), and the
#     matching public key in tauri.conf.json → plugins.updater.pubkey;
#   - APPLE_SIGNING_IDENTITY: the same certificate every release (its name or
#     SHA-1 from `security find-identity -v -p codesigning`), or macOS drops
#     the Accessibility/Microphone permissions after each update.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

REPO="nicolosicorp-prog/TypeUrVoice"
APP_NAME="TypeUrVoice"

usage() { sed -n '4,6p' "$0" | sed 's/^# \{0,1\}//'; exit 1; }

VERSION=""
NOTES=""
PUBLISH=0
while [ $# -gt 0 ]; do
  case "$1" in
    --notes) NOTES="${2:-}"; shift 2 ;;
    --publish) PUBLISH=1; shift ;;
    -h|--help) usage ;;
    -*) echo "Unknown option: $1"; usage ;;
    *) VERSION="$1"; shift ;;
  esac
done
[ -n "$VERSION" ] || usage
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Version must look like 1.2.3 (got '$VERSION')."; exit 1; }

CURRENT="$(grep -m1 '^version' src-tauri/Cargo.toml | sed -E 's/version *= *"([^"]+)".*/\1/')"
if [ "$VERSION" != "$CURRENT" ]; then
  HIGHER="$(printf '%s\n%s\n' "$CURRENT" "$VERSION" | sort -V | tail -1)"
  [ "$HIGHER" = "$VERSION" ] || { echo "Version $VERSION is lower than the current $CURRENT — installed copies would never update to it."; exit 1; }
fi

# --- Checks before a long build -------------------------------------------
PUBKEY="$(node -e "console.log(require('./src-tauri/tauri.conf.json').plugins.updater.pubkey || '')")"
if [ -z "$PUBKEY" ]; then
  echo "No updater public key in src-tauri/tauri.conf.json (plugins.updater.pubkey)."
  echo "Create the key pair first — see 'App updates' in CLAUDE.md."
  exit 1
fi
if [ -z "${TAURI_SIGNING_PRIVATE_KEY:-}" ]; then
  export TAURI_SIGNING_PRIVATE_KEY_PATH="${TAURI_SIGNING_PRIVATE_KEY_PATH:-$HOME/.tauri/typeurvoice-updater.key}"
  [ -f "$TAURI_SIGNING_PRIVATE_KEY_PATH" ] || { echo "Updater private key not found at $TAURI_SIGNING_PRIVATE_KEY_PATH."; exit 1; }
fi
if [ -z "${APPLE_SIGNING_IDENTITY:-}" ] || [ "${APPLE_SIGNING_IDENTITY}" = "-" ]; then
  echo "Set APPLE_SIGNING_IDENTITY to your signing certificate. An ad-hoc signed"
  echo "update would make macOS forget TypeUrVoice's Accessibility permission."
  exit 1
fi
# The identity must be a certificate in the keychain (its name or SHA-1);
# otherwise the build silently falls back to ad-hoc signing.
if ! security find-identity -v -p codesigning | grep -qF "$APPLE_SIGNING_IDENTITY"; then
  echo "No code-signing certificate matches APPLE_SIGNING_IDENTITY=\"$APPLE_SIGNING_IDENTITY\"."
  echo "Available: security find-identity -v -p codesigning"
  exit 1
fi
# Ask for the updater key's password now, not after a 5-minute build.
if [ -z "${TAURI_SIGNING_PRIVATE_KEY_PASSWORD+set}" ]; then
  read -r -s -p "Updater key password: " TAURI_SIGNING_PRIVATE_KEY_PASSWORD; echo
  export TAURI_SIGNING_PRIVATE_KEY_PASSWORD
fi
if [ "$PUBLISH" = 1 ]; then
  command -v gh >/dev/null || { echo "--publish needs the GitHub CLI (gh)."; exit 1; }
  if gh release view "v$VERSION" --repo "$REPO" >/dev/null 2>&1; then
    echo "Release v$VERSION already exists on $REPO."; exit 1
  fi
fi

# --- 1. Version ------------------------------------------------------------
echo "=== Releasing $APP_NAME $VERSION (was $CURRENT) ==="
# Only the [package] version (the first `version =` line) in Cargo.toml.
awk -v v="$VERSION" '!done && /^version *=/ { print "version = \"" v "\""; done=1; next } { print }' \
  src-tauri/Cargo.toml > src-tauri/Cargo.toml.tmp && mv src-tauri/Cargo.toml.tmp src-tauri/Cargo.toml
# JSON files: replace only the top-level "version" value, keep the formatting.
node -e '
  const fs = require("fs");
  for (const f of ["src-tauri/tauri.conf.json", "package.json"]) {
    const text = fs.readFileSync(f, "utf8");
    const next = text.replace(/^(  "version": )"[^"]*"/m, `$1"${process.argv[1]}"`);
    if (next === text && JSON.parse(text).version !== process.argv[1]) throw new Error("no version in " + f);
    fs.writeFileSync(f, next);
    if (JSON.parse(next).version !== process.argv[1]) throw new Error("version not set in " + f);
  }' "$VERSION"

# --- 2. Build ----------------------------------------------------------------
ARCH="$(uname -m)"; [ "$ARCH" = "arm64" ] && ARCH="aarch64"
BUNDLE="src-tauri/target/release/bundle"
APP="$BUNDLE/macos/${APP_NAME}.app"
DMG="$BUNDLE/dmg/${APP_NAME}_${VERSION}_${ARCH}.dmg"
TARGZ="$BUNDLE/macos/${APP_NAME}.app.tar.gz"
# No stale archive from an earlier build may stand in for this one.
rm -f "$TARGZ" "$TARGZ.sig"
bash scripts/build-dmg.sh

[ -f "$DMG" ] || { echo "Missing build output: $DMG"; exit 1; }
codesign --verify --deep --strict "$APP" \
  || { echo "The built app's code signature doesn't verify."; exit 1; }
if codesign -dv "$APP" 2>&1 | grep -q "Signature=adhoc"; then
  echo "The built app is ad-hoc signed — APPLE_SIGNING_IDENTITY wasn't used."; exit 1
fi

# Updater archive. Tauri only makes it after its own DMG step, which always
# fails here (see build-dmg.sh), so pack and sign it ourselves — same format:
# a gzipped tar with TypeUrVoice.app at the top, minisign signature in .sig.
COPYFILE_DISABLE=1 tar --no-xattrs -czf "$TARGZ" -C "$BUNDLE/macos" "${APP_NAME}.app"
npx tauri signer sign "$TARGZ" >/dev/null
[ -f "$TARGZ.sig" ] || { echo "Signing the updater archive failed (wrong key password?)."; exit 1; }
# The archive must unpack to an app whose signature still verifies.
CHECK="$(mktemp -d)"
tar -xzf "$TARGZ" -C "$CHECK"
codesign --verify --deep --strict "$CHECK/${APP_NAME}.app" \
  || { rm -rf "$CHECK"; echo "The app inside the updater archive doesn't verify."; exit 1; }
rm -rf "$CHECK"

# --- 3. Collect ----------------------------------------------------------------
OUT="src-tauri/target/release/github-release/v$VERSION"
rm -rf "$OUT"; mkdir -p "$OUT"
ARCHIVE_NAME="${APP_NAME}_${VERSION}_${ARCH}.app.tar.gz"
cp "$DMG" "$OUT/"
cp "$TARGZ" "$OUT/$ARCHIVE_NAME"
cp "$TARGZ.sig" "$OUT/$ARCHIVE_NAME.sig"
[ -n "$NOTES" ] || NOTES="$APP_NAME $VERSION"
printf '%s\n' "$NOTES" > "$OUT/notes.md"

node -e '
  const fs = require("fs");
  const [out, version, notes, sigFile, url] = process.argv.slice(1);
  const latest = {
    version,
    notes,
    pub_date: new Date().toISOString().replace(/\.\d{3}Z$/, "Z"),
    platforms: {
      "darwin-aarch64": { signature: fs.readFileSync(sigFile, "utf8").trim(), url },
    },
  };
  fs.writeFileSync(out + "/latest.json", JSON.stringify(latest, null, 2) + "\n");
' "$OUT" "$VERSION" "$NOTES" "$OUT/$ARCHIVE_NAME.sig" \
  "https://github.com/$REPO/releases/download/v$VERSION/$ARCHIVE_NAME"

echo ""
echo "--- Release files in $OUT ---"
ls -lh "$OUT"

PUBLISH_CMD=(gh release create "v$VERSION" --repo "$REPO" --title "$APP_NAME $VERSION" --notes-file "$OUT/notes.md"
  "$OUT/$(basename "$DMG")" "$OUT/$ARCHIVE_NAME" "$OUT/latest.json")

# --- 4. Publish -----------------------------------------------------------------
if [ "$PUBLISH" = 1 ]; then
  "${PUBLISH_CMD[@]}"
  echo ""
  echo "Published. Installed copies pick it up within 6 hours (or via Check for updates)."
else
  echo ""
  echo "Not published. To publish:"
  printf ' %q' "${PUBLISH_CMD[@]}"; echo
fi
echo ""
echo "Commit the version change: git commit -am \"release: $VERSION\""
