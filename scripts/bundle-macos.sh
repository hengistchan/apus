#!/usr/bin/env bash
set -euo pipefail

# Builds a release macOS .app bundle for Apus (menu-bar-only LSUIElement app,
# powered by NSH v0.11.0) at target/bundle/Apus.app. Keeps bundle metadata
# aligned with `nsh.json` (`com.apus.app`, macOS 15.0+, accessory activation
# policy) while adding macOS TCC usage descriptions and cross-arch CI support.
# (Local developers can also explore `nsh package --target macos`; this script
# remains the canonical packager for GitHub Actions releases.)
#
# Signs with `APUS_SIGN_IDENTITY` when provided (e.g. a Developer ID
# Application or local self-signed Code Signing identity so macOS TCC
# permissions persist across upgrades), or falls back to ad-hoc `-`.

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APP_NAME="Apus"
BUNDLE_ID="com.apus.app"
VERSION="${APUS_VERSION:-$(awk -F'"' '/^version = / { print $2; exit }' "$ROOT_DIR/Cargo.toml")}"
TARGET_TRIPLE="${CARGO_BUILD_TARGET:-}"
OUT_DIR="$ROOT_DIR/target/bundle"
APP_DIR="$OUT_DIR/${APP_NAME}.app"
CONTENTS_DIR="$APP_DIR/Contents"
MACOS_DIR="$CONTENTS_DIR/MacOS"
RESOURCES_DIR="$CONTENTS_DIR/Resources"

echo "==> Building ${APP_NAME} v${VERSION} (release)..."
CARGO_ARGS=(rustc --release --locked -p apus-app --bin apus-app --manifest-path "$ROOT_DIR/Cargo.toml")
if [ -n "$TARGET_TRIPLE" ]; then
    CARGO_ARGS+=(--target "$TARGET_TRIPLE")
    BIN_PATH="$ROOT_DIR/target/${TARGET_TRIPLE}/release/apus-app"
else
    BIN_PATH="$ROOT_DIR/target/release/apus-app"
fi
cargo "${CARGO_ARGS[@]}" -- -C link-arg=-Wl,-dead_strip -C link-arg=-Wl,-objc_stubs_small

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
    <string>Apus needs Screen Recording permission to freeze displays, capture Retina screenshots, and record screen videos.</string>
    <key>NSAccessibilityUsageDescription</key>
    <string>Apus optionally uses Accessibility permission for fine-grained UI-element Smart Snap.</string>
    <key>NSMicrophoneUsageDescription</key>
    <string>Apus optionally uses the Microphone when you enable microphone audio during screen recording.</string>
    <key>CFBundleURLTypes</key>
    <array>
        <dict>
            <key>CFBundleURLName</key>
            <string>com.apus.app</string>
            <key>CFBundleURLSchemes</key>
            <array>
                <string>apus</string>
            </array>
        </dict>
    </array>
</dict>
</plist>
EOF

if command -v plutil >/dev/null 2>&1; then
    plutil -lint "$CONTENTS_DIR/Info.plist" >/dev/null
fi

if command -v codesign >/dev/null 2>&1; then
    SIGN_IDENTITY="${APUS_SIGN_IDENTITY:--}"
    if [ "$SIGN_IDENTITY" = "-" ]; then
        echo "==> Ad-hoc signing ${APP_DIR}..."
        codesign --force --deep --sign - "$APP_DIR"
    else
        echo "==> Signing ${APP_DIR} with identity: ${SIGN_IDENTITY}..."
        if [ "${APUS_HARDENED_RUNTIME:-0}" = "1" ]; then
            # Developer ID builds destined for notarization require explicit
            # microphone audio-input entitlement under Hardened Runtime.
            ENTITLEMENTS_PLIST="${APUS_ENTITLEMENTS_PLIST:-$ROOT_DIR/scripts/entitlements.macos.plist}"
            if command -v plutil >/dev/null 2>&1; then
                plutil -lint "$ENTITLEMENTS_PLIST" >/dev/null
            fi
            codesign --force --deep --options runtime --timestamp \
                --entitlements "$ENTITLEMENTS_PLIST" \
                --sign "$SIGN_IDENTITY" "$APP_DIR"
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
