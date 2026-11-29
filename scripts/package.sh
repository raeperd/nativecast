#!/bin/sh
# Builds dist/nativecast.app and dist/nativecast.dmg.
set -eu
cd "$(dirname "$0")/.."
cargo build --release --manifest-path app/Cargo.toml
app=dist/nativecast.app
rm -rf "$app" dist/nativecast.dmg
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp app/target/release/nativecast "$app/Contents/MacOS/"
iconset=$(mktemp -d)/icon.iconset
mkdir -p "$iconset"
for size in 16 32 128 256 512; do
  sips -z $size $size app/assets/icon.png --out "$iconset/icon_${size}x${size}.png" >/dev/null
  sips -z $((size * 2)) $((size * 2)) app/assets/icon.png --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/icon.icns"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>dev.nativecast.app</string>
  <key>CFBundleName</key><string>nativecast</string>
  <key>CFBundleExecutable</key><string>nativecast</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.1.0</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>LSUIElement</key><true/>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
codesign --force --deep --sign - "$app"
hdiutil create -volname nativecast -srcfolder "$app" -ov -format UDZO dist/nativecast.dmg >/dev/null
du -sh "$app" dist/nativecast.dmg
