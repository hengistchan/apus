#!/usr/bin/env bash
set -euo pipefail

# Builds a release macOS .app bundle for Captr (menu-bar-only LSUIElement app,
# powered by NSH v0.10.0) at target/bundle/Captr.app. Keeps bundle metadata
# aligned with `nsh.json` (`com.captr.app`, macOS 15.0+, accessory activation
# policy) while adding macOS TCC usage descriptions and cross-arch CI support.
# (Local developers can also explore `nsh package --target macos`; this script
# remains the canonical packager for GitHub Actions releases.)
#
# Signs with `CAPTR_SIGN_IDENTITY` when provided (e.g. a Developer ID
# Application or local self-signed Code Signing identity so macOS TCC
# permissions persist across upgrades), or falls back to ad-hoc `-`.

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APP_NAME="Captr"
BUNDLE_ID="com.captr.app"
VERSION="${CAPTR_VERSION:-$(awk -F'"' '/^version = / { print $2; exit }' "$ROOT_DIR/Cargo.toml")}"
TARGET_TRIPLE="${CARGO_BUILD_TARGET:-}"
OUT_DIR="$ROOT_DIR/target/bundle"
APP_DIR="$OUT_DIR/${APP_NAME}.app"
CONTENTS_DIR="$APP_DIR/Contents"
MACOS_DIR="$CONTENTS_DIR/MacOS"
RESOURCES_DIR="$CONTENTS_DIR/Resources"

echo "==> Building ${APP_NAME} v${VERSION} (release)..."
BUNDLE_LINK_FLAGS="-C link-arg=-Wl,-dead_strip -C link-arg=-Wl,-dead_strip_dylibs -C link-arg=-Wl,-no_function_starts -C link-arg=-Wl,-objc_stubs_small"
export RUSTFLAGS="${RUSTFLAGS:+${RUSTFLAGS} }${BUNDLE_LINK_FLAGS}"
if [ -n "$TARGET_TRIPLE" ]; then
    cargo build --release -p captr-app --target "$TARGET_TRIPLE" --manifest-path "$ROOT_DIR/Cargo.toml"
    BIN_PATH="$ROOT_DIR/target/${TARGET_TRIPLE}/release/captr-app"
else
    cargo build --release -p captr-app --manifest-path "$ROOT_DIR/Cargo.toml"
    BIN_PATH="$ROOT_DIR/target/release/captr-app"
fi

if [ ! -x "$BIN_PATH" ]; then
    echo "ERROR: expected compiled binary at $BIN_PATH" >&2
    exit 1
fi

echo "==> Assembling ${APP_DIR}..."
rm -rf "$APP_DIR"
mkdir -p "$MACOS_DIR" "$RESOURCES_DIR"

cp "$BIN_PATH" "$MACOS_DIR/$APP_NAME"
chmod +x "$MACOS_DIR/$APP_NAME"
if [ -f "$ROOT_DIR/assets/AppIcon.icns" ]; then
    cp "$ROOT_DIR/assets/AppIcon.icns" "$RESOURCES_DIR/AppIcon.icns"
fi

cat > "$CONTENTS_DIR/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleExecutable</key>
    <string>${APP_NAME}</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>CFBundleIdentifier</key>
    <string>${BUNDLE_ID}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>${APP_NAME}</string>
    <key>CFBundleDisplayName</key>
    <string>${APP_NAME}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>LSMinimumSystemVersion</key>
    <string>15.0</string>
    <key>LSUIElement</key>
    <true/>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSScreenCaptureUsageDescription</key>
    <string>Captr needs Screen Recording permission to freeze displays, capture Retina screenshots, and record screen videos.</string>
    <key>NSAccessibilityUsageDescription</key>
    <string>Captr optionally uses Accessibility permission for fine-grained UI-element Smart Snap.</string>
    <key>NSMicrophoneUsageDescription</key>
    <string>Captr optionally uses the Microphone when you enable microphone audio during screen recording.</string>
</dict>
</plist>
EOF

if command -v codesign >/dev/null 2>&1; then
    SIGN_IDENTITY="${CAPTR_SIGN_IDENTITY:--}"
    if [ "$SIGN_IDENTITY" = "-" ]; then
        echo "==> Ad-hoc signing ${APP_DIR}..."
        codesign --force --deep --sign - "$APP_DIR"
    else
        echo "==> Signing ${APP_DIR} with identity: ${SIGN_IDENTITY}..."
        if [ "${CAPTR_HARDENED_RUNTIME:-0}" = "1" ]; then
            # Developer ID builds destined for notarization.
            codesign --force --deep --options runtime --timestamp --sign "$SIGN_IDENTITY" "$APP_DIR"
        else
            # Self-signed identity: the stable certificate keeps the code
            # signing requirement identical across releases so macOS privacy
            # (TCC) grants survive updates. No hardened runtime (it would
            # require extra entitlements, e.g. for the microphone).
            codesign --force --deep --sign "$SIGN_IDENTITY" "$APP_DIR"
        fi
        codesign --verify --deep --strict "$APP_DIR"
        codesign -d -r- "$APP_DIR" 2>&1 | grep designated || true
    fi
fi

echo "==> Done! Bundle created at:"
echo "    ${APP_DIR}"
echo "    Binary size: $(du -sh "$MACOS_DIR/$APP_NAME" | awk '{print $1}')"
if [ -f "$RESOURCES_DIR/AppIcon.icns" ]; then
    echo "    Icon size:   $(du -sh "$RESOURCES_DIR/AppIcon.icns" | awk '{print $1}')"
fi
echo "    App total:   $(du -sh "$APP_DIR" | awk '{print $1}')"
echo "    Run: open \"${APP_DIR}\""
