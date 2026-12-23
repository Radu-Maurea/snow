#!/bin/sh
# Builds target/Snow.app for both Intel and Apple Silicon Macs.
# Needs: rustup target add x86_64-apple-darwin aarch64-apple-darwin
set -eu
cd "$(dirname "$0")/.."

# The oldest macOS that Rust supports on each.
MACOSX_DEPLOYMENT_TARGET=10.12 cargo build --release --target x86_64-apple-darwin
MACOSX_DEPLOYMENT_TARGET=11.0 cargo build --release --target aarch64-apple-darwin

# Put together outside the project: in a folder synced by iCloud, such as the
# Desktop, macOS marks the app in a way codesign refuses.
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
app=$tmp/Snow.app
mkdir -p "$app/Contents/MacOS"
lipo -create -output "$app/Contents/MacOS/snow" \
    target/x86_64-apple-darwin/release/snow \
    target/aarch64-apple-darwin/release/snow
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>snow</string>
    <key>CFBundleIdentifier</key><string>io.github.radu-maurea.snow</string>
    <key>CFBundleName</key><string>Snow</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>10.12</string>
    <key>LSUIElement</key><true/>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSDesktopFolderUsageDescription</key>
    <string>Snow hangs your new screenshots on its string of lights.</string>
    <key>NSAppleEventsUsageDescription</key>
    <string>Snow asks the Finder where the icons on your desktop are, to turn their tags into bulbs.</string>
    <key>NSServices</key>
    <array><dict>
        <key>NSMenuItem</key><dict><key>default</key><string>🎄 Christmas it!</string></dict>
        <key>NSMessage</key><string>christmasIt</string>
        <key>NSPortName</key><string>Snow</string>
        <key>NSRequiredContext</key><dict/>
        <key>NSSendFileTypes</key><array><string>public.folder</string></array>
    </dict><dict>
        <key>NSMenuItem</key><dict><key>default</key><string>🎁 Gift wrap it!</string></dict>
        <key>NSMessage</key><string>giftWrapIt</string>
        <key>NSPortName</key><string>Snow</string>
        <key>NSRequiredContext</key><dict/>
        <key>NSSendFileTypes</key><array><string>public.folder</string></array>
    </dict></array>
</dict>
</plist>
PLIST
# Signed for this machine only: enough to run on Apple Silicon, which refuses
# unsigned code. Giving it to others without a warning needs a developer ID.
codesign --force --sign - "$app"
rm -rf target/Snow.app
ditto "$app" target/Snow.app
echo target/Snow.app
