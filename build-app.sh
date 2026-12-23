#!/bin/zsh
# Builds ZyManager.app into ./build
#   ./build-app.sh            this Mac's architecture, for local use
#   ./build-app.sh --dev      the same, compiled quickly and without optimisation, while developing
#   ./build-app.sh --release  universal (Apple Silicon + Intel) app, Developer ID signed and notarized,
#                             plus a zip and its SHA-256 for GitHub releases
set -euo pipefail
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"

command -v cargo >/dev/null || { echo "Rust gerekli: https://rustup.rs"; exit 1; }

MODE="${1:-}"
APP="build/ZyManager.app"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

case "$MODE" in
    --release)
        # The program names the source files of its libraries; without this they'd start with this Mac's user name.
        export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=~"
        for target in aarch64-apple-darwin x86_64-apple-darwin; do
            rustup target add "$target" >/dev/null 2>&1
            cargo build --release --target "$target"
        done
        mkdir -p build
        BIN="build/ZyManager-universal"
        lipo -create -output "$BIN" target/{aarch64,x86_64}-apple-darwin/release/ZyManager
        ;;
    --dev) cargo build; BIN="target/debug/ZyManager" ;;
    *) cargo build --release; BIN="target/release/ZyManager" ;;
esac

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/ZyManager"
cp Resources/Info.plist "$APP/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $VERSION" "$APP/Contents/Info.plist"
cp Resources/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
[[ "$MODE" == "--release" ]] && rm -f "$BIN"

# macOS ties permissions such as Full Disk Access to the signature. With a Developer ID every build counts
# as the same app; an ad-hoc signature changes each time and makes macOS ask again. SIGN_ID overrides it.
SIGN_ID="${SIGN_ID:-Developer ID Application: CONAK SOFT LLC (LMY9XNPRWD)}"
if [[ "$MODE" == "--release" ]]; then
    codesign --force --options runtime --timestamp --sign "$SIGN_ID" "$APP"
    codesign --verify --strict --verbose=2 "$APP"
elif security find-identity -v -p codesigning | grep -qF "$SIGN_ID"; then
    codesign --force --options runtime --timestamp=none --sign "$SIGN_ID" "$APP"
else
    echo "Not: Developer ID bulunamadı; geçici imza kullanılıyor, izinler her derlemede yeniden sorulur."
    codesign --force --sign - "$APP" >/dev/null
fi

echo "Hazır: $PWD/$APP $VERSION ($(lipo -archs "$APP/Contents/MacOS/ZyManager"))"

if [[ "$MODE" == "--release" ]]; then
    ZIP="build/ZyManager-$VERSION.zip"
    rm -f "$ZIP"
    # Notarize, staple the ticket to the app, then zip the stapled app for distribution.
    # Credentials: xcrun notarytool store-credentials zymanager-notary (once per Mac). NOTARY_PROFILE overrides the name.
    ditto -c -k --keepParent "$APP" "$ZIP"
    xcrun notarytool submit "$ZIP" --keychain-profile "${NOTARY_PROFILE:-zymanager-notary}" --wait
    xcrun stapler staple "$APP"
    spctl --assess --type execute --verbose=2 "$APP"
    rm -f "$ZIP"
    ditto -c -k --sequesterRsrc --keepParent "$APP" "$ZIP"
    (cd build && shasum -a 256 "${ZIP:t}" > "${ZIP:t}.sha256")
    echo "Zip: $PWD/$ZIP"
    cat "$ZIP.sha256"
fi
