#!/bin/sh
# Build dist/LivePaper.app and dist/LivePaper-<version>.dmg (Apple Silicon, macOS 14+).
set -e
cd "$(dirname "$0")"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

MACOSX_DEPLOYMENT_TARGET=14.0 cargo build --release --target aarch64-apple-darwin

APP=dist/LivePaper.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp packaging/Info.plist "$APP/Contents/Info.plist"
plutil -replace CFBundleShortVersionString -string "$VERSION" "$APP/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$VERSION" "$APP/Contents/Info.plist"
cp target/aarch64-apple-darwin/release/livepaper "$APP/Contents/MacOS/livepaper"
cp assets/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
# Ad-hoc signature: enough to run locally. Use a Developer ID + notarization
# to avoid the Gatekeeper prompt for people who download it.
codesign --force --sign - "$APP"
echo "Built $APP ($VERSION)"

if [ "$1" = "--dmg" ]; then
    DMG=dist/LivePaper-$VERSION.dmg
    STAGE=$(mktemp -d)
    cp -R "$APP" "$STAGE/"
    ln -s /Applications "$STAGE/Applications"
    rm -f "$DMG"
    hdiutil create -quiet -volname "LivePaper $VERSION" -srcfolder "$STAGE" -fs HFS+ -format UDZO "$DMG"
    rm -rf "$STAGE"
    echo "Built $DMG"
fi
