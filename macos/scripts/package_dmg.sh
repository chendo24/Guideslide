#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
MACOS_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
ROOT_DIR="$(cd "$MACOS_DIR/.." && pwd)"

APP_VERSION="$(grep -m1 '^version' "$ROOT_DIR/Cargo.toml" | sed -E 's/.*"([^"]+)".*/\1/')"
TARGET_TRIPLE="aarch64-apple-darwin"
RUST_LIB_DIR="$ROOT_DIR/target/$TARGET_TRIPLE/release"
DIST_DIR="$ROOT_DIR/target/macos-dist"
APP_BUNDLE="$DIST_DIR/GuideSlide.app"
DMG_NAME="GuideSlide-${APP_VERSION}-macOS-arm64.dmg"
DMG_PATH="$DIST_DIR/$DMG_NAME"

echo "==> Building GuideSlide v${APP_VERSION} for Apple Silicon (${TARGET_TRIPLE})..."

# 1. Build Rust shared static library with Metal GPU + Accelerate
echo "==> Compiling Rust core library (libguideslide_core.a with Metal GPU)..."
cd "$ROOT_DIR"
cargo build --release --lib --target "$TARGET_TRIPLE"

if [[ ! -f "$RUST_LIB_DIR/libguideslide_core.a" ]]; then
  echo "ERROR: $RUST_LIB_DIR/libguideslide_core.a not found!"
  exit 1
fi

# 2. Build native SwiftUI macOS arm64 binary
echo "==> Compiling native SwiftUI macOS app..."
cd "$MACOS_DIR"
swift build -c release --arch arm64 \
  -Xlinker -L"$RUST_LIB_DIR" \
  -Xlinker -dead_strip

SWIFT_BIN="$(swift build -c release --arch arm64 --show-bin-path)/GuideSlide"
if [[ ! -f "$SWIFT_BIN" ]]; then
  echo "ERROR: Swift executable not found at $SWIFT_BIN"
  exit 1
fi

# 3. Assemble GuideSlide.app bundle
echo "==> Assembling GuideSlide.app bundle..."
rm -rf "$DIST_DIR"
mkdir -p "$APP_BUNDLE/Contents/MacOS" "$APP_BUNDLE/Contents/Resources"

cp "$SWIFT_BIN" "$APP_BUNDLE/Contents/MacOS/GuideSlide"
chmod +x "$APP_BUNDLE/Contents/MacOS/GuideSlide"
sed "s/__APP_VERSION__/${APP_VERSION}/g" "$MACOS_DIR/Resources/Info.plist" > "$APP_BUNDLE/Contents/Info.plist"

# 4. Generate crisp Retina AppIcon.icns matching Windows brand blue icon (1024px SVG rasterization, fallback to PNG)
ICON_SRC="$ROOT_DIR/assets/guideslide-icon-256.png"
ICON_SVG="$ROOT_DIR/assets/guideslide-icon-blue.svg"
if [[ -f "$ICON_SVG" ]] && command -v qlmanage >/dev/null 2>&1; then
  TMP_SVG_DIR="$DIST_DIR/svg-render"
  mkdir -p "$TMP_SVG_DIR"
  qlmanage -t -s 1024 -o "$TMP_SVG_DIR" "$ICON_SVG" >/dev/null 2>&1 || true
  if [[ -f "$TMP_SVG_DIR/guideslide-icon-blue.svg.png" ]]; then
    ICON_SRC="$TMP_SVG_DIR/guideslide-icon-blue.svg.png"
  fi
fi
if [[ -f "$ICON_SRC" ]]; then
  ICONSET_DIR="$DIST_DIR/AppIcon.iconset"
  mkdir -p "$ICONSET_DIR"
  sips -z 16 16     "$ICON_SRC" --out "$ICONSET_DIR/icon_16x16.png"      >/dev/null
  sips -z 32 32     "$ICON_SRC" --out "$ICONSET_DIR/icon_16x16@2x.png"   >/dev/null
  sips -z 32 32     "$ICON_SRC" --out "$ICONSET_DIR/icon_32x32.png"      >/dev/null
  sips -z 64 64     "$ICON_SRC" --out "$ICONSET_DIR/icon_32x32@2x.png"   >/dev/null
  sips -z 128 128   "$ICON_SRC" --out "$ICONSET_DIR/icon_128x128.png"    >/dev/null
  sips -z 256 256   "$ICON_SRC" --out "$ICONSET_DIR/icon_128x128@2x.png" >/dev/null
  sips -z 256 256   "$ICON_SRC" --out "$ICONSET_DIR/icon_256x256.png"    >/dev/null
  sips -z 512 512   "$ICON_SRC" --out "$ICONSET_DIR/icon_256x256@2x.png" >/dev/null
  sips -z 512 512   "$ICON_SRC" --out "$ICONSET_DIR/icon_512x512.png"    >/dev/null
  sips -z 1024 1024 "$ICON_SRC" --out "$ICONSET_DIR/icon_512x512@2x.png" >/dev/null
  iconutil -c icns "$ICONSET_DIR" -o "$APP_BUNDLE/Contents/Resources/AppIcon.icns"
  rm -rf "$ICONSET_DIR" "$DIST_DIR/svg-render"
fi

# 5. Sign GuideSlide.app (Developer ID if configured via env, otherwise clean ad-hoc sign)
SIGN_IDENTITY="${MACOS_SIGN_IDENTITY:--}"
echo "==> Signing GuideSlide.app with identity: ${SIGN_IDENTITY}..."
if [[ "$SIGN_IDENTITY" == "-" ]]; then
  codesign --force --deep --sign - "$APP_BUNDLE"
else
  codesign --force --deep --options runtime --timestamp --sign "$SIGN_IDENTITY" "$APP_BUNDLE"
fi
codesign --verify --deep --strict --verbose=2 "$APP_BUNDLE"

# 6. Create clean drag-to-Applications DMG
echo "==> Creating DMG installer: $DMG_PATH..."
STAGING_DIR="$DIST_DIR/dmg-staging"
mkdir -p "$STAGING_DIR"
cp -R "$APP_BUNDLE" "$STAGING_DIR/GuideSlide.app"
ln -s /Applications "$STAGING_DIR/Applications"

hdiutil create \
  -volname "GuideSlide ${APP_VERSION}" \
  -srcfolder "$STAGING_DIR" \
  -ov \
  -format UDZO \
  -imagekey zlib-level=9 \
  "$DMG_PATH"

rm -rf "$STAGING_DIR"
echo "==> Built macOS ARM64 DMG: $DMG_PATH ($(stat -f%z "$DMG_PATH") bytes)"
