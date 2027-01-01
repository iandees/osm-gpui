#!/usr/bin/env bash
# Build "osm-gpui.app" from an already-built dist-profile binary and sign it.
#
# Usage:
#   cargo build --profile dist
#   scripts/bundle-macos.sh [--binary PATH] [--out DIR]
#
# --binary  the executable to package (default: $CARGO_TARGET_DIR/dist/osm-gpui,
#           or target/dist/osm-gpui). Pass a lipo'd universal binary here.
# --out     directory the .app is created in (default: ./dist)
#
# Environment (all optional; without them the bundle is only ad-hoc signed and
# macOS blocks the first launch of a downloaded copy):
# CODESIGN_IDENTITY  a "Developer ID Application: ..." identity to sign with
# NOTARY_PROFILE     a `notarytool store-credentials` profile; notarizes
# NOTARY_KEY, NOTARY_KEY_ID, NOTARY_ISSUER
#                    instead of a profile: an App Store Connect API key (.p8)
set -euo pipefail

APP_NAME="osm-gpui"
BUNDLE_ID="com.iandees.osm-gpui"
MIN_MACOS="11.0"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BINARY="${CARGO_TARGET_DIR:-$ROOT/target}/dist/osm-gpui"
OUT="$ROOT/dist"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --binary) BINARY="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

if [[ ! -x "$BINARY" ]]; then
  echo "binary not found: $BINARY (run 'cargo build --profile dist' first)" >&2
  exit 1
fi

# Single source of truth for the version: the package version in Cargo.toml.
VERSION="$(sed -n '/^\[package\]/,/^\[/{s/^version *= *"\(.*\)"/\1/p;}' "$ROOT/Cargo.toml" | head -n1)"
if [[ -z "$VERSION" ]]; then
  echo "could not read version from Cargo.toml" >&2
  exit 1
fi

APP="$OUT/$APP_NAME.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

cp "$BINARY" "$APP/Contents/MacOS/$APP_NAME"
chmod +x "$APP/Contents/MacOS/$APP_NAME"

# All runtime data (presets, fields, MapCSS, locales) is embedded in the binary
# at compile time, so Resources/ only holds optional extras such as an icon.
ICON_KEY=""
if [[ -f "$ROOT/assets/AppIcon.icns" ]]; then
  cp "$ROOT/assets/AppIcon.icns" "$APP/Contents/Resources/AppIcon.icns"
  ICON_KEY="  <key>CFBundleIconFile</key>
  <string>AppIcon</string>"
fi

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key>
  <string>$APP_NAME</string>
  <key>CFBundleDisplayName</key>
  <string>$APP_NAME</string>
  <key>CFBundleIdentifier</key>
  <string>$BUNDLE_ID</string>
  <key>CFBundleExecutable</key>
  <string>$APP_NAME</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleShortVersionString</key>
  <string>$VERSION</string>
  <key>CFBundleVersion</key>
  <string>$VERSION</string>
  <key>LSMinimumSystemVersion</key>
  <string>$MIN_MACOS</string>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.utilities</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <!-- Offer the app for .osm files (Open With, drop on the Dock icon).
       Alternate rank: never become the default over JOSM and friends. -->
  <key>CFBundleDocumentTypes</key>
  <array>
    <dict>
      <key>CFBundleTypeName</key>
      <string>OpenStreetMap data</string>
      <key>CFBundleTypeRole</key>
      <string>Editor</string>
      <key>LSHandlerRank</key>
      <string>Alternate</string>
      <key>LSItemContentTypes</key>
      <array>
        <string>org.openstreetmap.osm</string>
      </array>
    </dict>
  </array>
  <key>UTImportedTypeDeclarations</key>
  <array>
    <dict>
      <key>UTTypeIdentifier</key>
      <string>org.openstreetmap.osm</string>
      <key>UTTypeDescription</key>
      <string>OpenStreetMap data</string>
      <key>UTTypeConformsTo</key>
      <array>
        <string>public.xml</string>
      </array>
      <key>UTTypeTagSpecification</key>
      <dict>
        <key>public.filename-extension</key>
        <array>
          <string>osm</string>
        </array>
      </dict>
    </dict>
  </array>
$ICON_KEY
</dict>
</plist>
PLIST

plutil -lint "$APP/Contents/Info.plist"

if [[ -z "${CODESIGN_IDENTITY:-}" ]]; then
  # Ad-hoc sign so the bundle launches on Apple Silicon.
  codesign --force --sign - "$APP"
else
  # Notarization requires the hardened runtime and a secure timestamp.
  codesign --force --options runtime --timestamp \
    --entitlements "$ROOT/packaging/macos/entitlements.plist" \
    --sign "$CODESIGN_IDENTITY" "$APP"
fi
codesign --verify --deep --strict "$APP"

notary_args=()
if [[ -n "${NOTARY_PROFILE:-}" ]]; then
  notary_args=(--keychain-profile "$NOTARY_PROFILE")
elif [[ -n "${NOTARY_KEY:-}" ]]; then
  notary_args=(--key "$NOTARY_KEY" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER")
fi

if [[ ${#notary_args[@]} -gt 0 ]]; then
  upload="$OUT/$APP_NAME-notarize.zip"
  ditto -c -k --keepParent "$APP" "$upload"
  result="$(xcrun notarytool submit "$upload" "${notary_args[@]}" --wait --output-format json)"
  rm "$upload"
  echo "$result"
  # notarytool can exit 0 for a rejected submission, so check the status.
  if [[ "$(plutil -extract status raw -o - - <<<"$result")" != "Accepted" ]]; then
    id="$(plutil -extract id raw -o - - <<<"$result")"
    xcrun notarytool log "$id" "${notary_args[@]}" >&2
    exit 1
  fi
  # Attach the ticket to the bundle so first launch works offline.
  xcrun stapler staple "$APP"
  spctl --assess --type execute --verbose=2 "$APP"
fi

echo "Built $APP (version $VERSION)"
