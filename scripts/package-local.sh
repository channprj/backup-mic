#!/bin/bash

set -euo pipefail

PROJECT_ROOT="$(cd "$(dirname "$0")/.." && pwd -P)"
BUNDLE_ROOT="$PROJECT_ROOT/src-tauri/target/release/bundle"
# What tauri.bundle.conf.json puts into the app.
STAGING_ROOT="$PROJECT_ROOT/src-tauri/target/bundle-input"
MINIMUM_MACOS="13.0"

if [[ $# -gt 1 ]]; then
  echo "Usage: $0 [EXPECTED_VERSION]" >&2
  exit 2
fi
expected_version="${1:-}"
if [[ -z "$expected_version" ]]; then
  [[ -f "$PROJECT_ROOT/VERSION" && ! -L "$PROJECT_ROOT/VERSION" ]] || {
    echo "VERSION is unavailable; issue a version with 'sh scripts/headver2.sh bump' (see README.md) before packaging." >&2
    exit 2
  }
  expected_version="$(tr -d '\r\n' < "$PROJECT_ROOT/VERSION")"
fi
if [[ ! "$expected_version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([-.][0-9A-Za-z.-]+)?$ ]]; then
  echo "Expected version is not a valid release version." >&2
  exit 2
fi

cd "$PROJECT_ROOT"
if [[ -d "$BUNDLE_ROOT" ]]; then
  if [[ -L "$PROJECT_ROOT/src-tauri/target" || -L "$BUNDLE_ROOT" \
    || "$(cd "$BUNDLE_ROOT" && pwd -P)" != "$BUNDLE_ROOT" \
    || -L "$BUNDLE_ROOT/macos" || -L "$BUNDLE_ROOT/dmg" ]]; then
    echo "Refusing to clean an unexpected or linked bundle directory." >&2
    exit 1
  fi
  rm -rf -- "$BUNDLE_ROOT/macos" "$BUNDLE_ROOT/dmg"
fi
if [[ -L "$PROJECT_ROOT/src-tauri/target" || -L "$STAGING_ROOT" ]]; then
  echo "Refusing to clean a linked staging directory." >&2
  exit 1
fi
rm -rf -- "$STAGING_ROOT"
bash scripts/fetch-tinyasr.sh "$STAGING_ROOT/tinyasr"
# A plain cargo build does not take the minimum macOS from tauri.conf.json.
MACOSX_DEPLOYMENT_TARGET="$MINIMUM_MACOS" \
  cargo build --manifest-path src-tauri/Cargo.toml --release -p cohere-helper
staged_helper="$STAGING_ROOT/cohere-helper-aarch64-apple-darwin"
cp "$PROJECT_ROOT/src-tauri/target/release/cohere-helper" "$staged_helper"
# Signed here because the bundler signs only the sidecars it knows as externalBin, and this one
# cannot be one: tauri-build copies a sidecar over cargo's build folder of the same-named package.
codesign --force --options runtime --sign - "$staged_helper"
pnpm tauri build --config src-tauri/tauri.bundle.conf.json --bundles app,dmg --ci

apps=("$BUNDLE_ROOT"/macos/*.app)
dmgs=("$BUNDLE_ROOT"/dmg/*.dmg)
if [[ ${#apps[@]} -ne 1 || ! -d "${apps[0]}" ]]; then
  echo "Expected exactly one macOS app bundle." >&2
  exit 1
fi
if [[ ${#dmgs[@]} -ne 1 || ! -f "${dmgs[0]}" ]]; then
  echo "Expected exactly one DMG." >&2
  exit 1
fi

app="${apps[0]}"
dmg="${dmgs[0]}"
executable="$app/Contents/MacOS/backup-mic"
helper="$app/Contents/MacOS/cohere-helper"

if [[ "$app" != "$BUNDLE_ROOT/macos/Backup Mic.app" ]]; then
  echo "Unexpected app bundle name: $(basename "$app")" >&2
  exit 1
fi
if [[ "$(basename "$dmg")" != "Backup Mic_${expected_version}_aarch64.dmg" ]]; then
  echo "Unexpected DMG name: $(basename "$dmg")" >&2
  exit 1
fi
if [[ ! -f "$executable" || -L "$executable" || ! -x "$executable" ]]; then
  echo "Expected release executable is unavailable or unsafe." >&2
  exit 1
fi

if [[ ! -f "$helper" || -L "$helper" || ! -x "$helper" ]]; then
  echo "Expected Cohere helper is unavailable or unsafe." >&2
  exit 1
fi
bash scripts/fetch-tinyasr.sh --check "$app/Contents/Resources/tinyasr"
if ! diff -r "$PROJECT_ROOT/src-tauri/licenses" "$app/Contents/Resources/licenses"; then
  echo "Bundled license texts are missing or changed." >&2
  exit 1
fi

codesign --verify --deep --strict --verbose=2 "$app"
codesign --verify --strict --verbose=2 "$helper"
codesign_details="$(codesign -d --verbose=4 "$app" 2>&1)"
if [[ "$codesign_details" != *"Signature=adhoc"* ]]; then
  echo "Local release app does not have the expected ad-hoc signature." >&2
  exit 1
fi
identifier="$(plutil -extract CFBundleIdentifier raw -o - "$app/Contents/Info.plist")"
bundle_version="$(plutil -extract CFBundleShortVersionString raw -o - "$app/Contents/Info.plist")"
minimum_system="$(plutil -extract LSMinimumSystemVersion raw -o - "$app/Contents/Info.plist")"
architectures="$(lipo -archs "$executable")"
executable_hash="$(shasum -a 256 "$executable" | awk '{print $1}')"
dmg_hash="$(shasum -a 256 "$dmg" | awk '{print $1}')"
hdiutil verify "$dmg"

if [[ "$identifier" != "com.channprj.BackupMic" ]]; then
  echo "Unexpected bundle identifier: $identifier" >&2
  exit 1
fi
if [[ "$bundle_version" != "$expected_version" ]]; then
  echo "Unexpected bundle version: $bundle_version (expected $expected_version)" >&2
  exit 1
fi
if [[ "$minimum_system" != "$MINIMUM_MACOS" ]]; then
  echo "Unexpected minimum macOS version: $minimum_system" >&2
  exit 1
fi
if [[ " $architectures " != *" arm64 "* ]]; then
  echo "Release executable does not include arm64: $architectures" >&2
  exit 1
fi

helper_minimum_system="$(xcrun vtool -show-build "$helper" | awk '$1 == "minos" { print $2 }')"
helper_architectures="$(lipo -archs "$helper")"
helper_hash="$(shasum -a 256 "$helper" | awk '{print $1}')"
if [[ "$helper_minimum_system" != "$MINIMUM_MACOS" ]]; then
  echo "Unexpected minimum macOS version of the helper: $helper_minimum_system" >&2
  exit 1
fi
if [[ " $helper_architectures " != *" arm64 "* ]]; then
  echo "Cohere helper does not include arm64: $helper_architectures" >&2
  exit 1
fi

echo "App: $app"
echo "DMG: $dmg"
echo "Identifier: $identifier"
echo "Version: $bundle_version"
echo "Minimum macOS: $minimum_system"
echo "Architectures: $architectures"
echo "Signature: ad-hoc (deep strict verified)"
echo "Executable SHA-256: $executable_hash"
echo "DMG SHA-256: $dmg_hash"
echo "Cohere helper SHA-256: $helper_hash"
