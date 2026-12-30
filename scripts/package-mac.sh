#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
sh scripts/webrtc.sh
build_arch() {
  SWIFTLINK_ARCH="$1" sh scripts/native-compile.sh -O -whole-module-optimization -lto=llvm-full \
    -o "target/native/SwiftLink-$1"
}
out=target/release
archive=SwiftLink-macOS-universal.zip
if test "${SWIFTLINK_X264:-0}" = 1; then
  export X264_PREFIX=${X264_PREFIX:-$(brew --prefix x264)}
  out=target/performance
  archive=SwiftLink-macOS-60fps-arm64.zip
  mkdir -p "$out"
  SWIFTLINK_ARCH=arm64 sh scripts/native-compile.sh -O -whole-module-optimization -o "$out/SwiftLink"
else
  build_arch arm64 &
  arm_pid=$!
  build_arch x86_64 &
  intel_pid=$!
  result=0
  wait "$arm_pid" || result=1
  wait "$intel_pid" || result=1
  test "$result" = 0
fi
app="$out/SwiftLink.app"
mkdir -p "$app/Contents/MacOS"
bin="$app/Contents/MacOS/SwiftLink"
rtc="$app/Contents/Frameworks/WebRTC.framework"
framework=WebRTC.xcframework/macos-x86_64_arm64/WebRTC.framework
mkdir -p "$app/Contents/Frameworks" "$app/Contents/Resources"
# Older staging directories may contain the previous local relay configuration.
if test -f "$app/Contents/Resources/relay.json"; then
  mv "$app/Contents/Resources/relay.json" "$out/legacy-relay.json"
fi
unzip -p .cache/mac/M159.zip WebRTC.xcframework/LICENSE > "$app/Contents/Resources/WebRTC-LICENSE"
cp assets/SwiftLink.icns "$app/Contents/Resources/SwiftLink.icns"
cp assets/SwiftLink-mark.png "$app/Contents/Resources/SwiftLink-mark.png"
ditto "target/native/$framework" "$rtc"
if test "${SWIFTLINK_X264:-0}" = 1; then
  cp "$out/SwiftLink" "$bin"
  cp "$X264_PREFIX/COPYING" "$app/Contents/Resources/x264-LICENSE"
  lipo "$bin" -verify_arch arm64
else
  lipo -create target/native/SwiftLink-arm64 target/native/SwiftLink-x86_64 -output "$bin"
  for file in "$bin" "$rtc/WebRTC"; do
    lipo "$file" -verify_arch arm64 x86_64
  done
fi
codesign --force --sign - "$rtc"
cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>SwiftLink</string>
<key>CFBundleIdentifier</key><string>local.swiftlink.desktop</string>
<key>CFBundleExecutable</key><string>SwiftLink</string>
<key>CFBundleIconFile</key><string>SwiftLink</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>16</string>
<key>CFBundleShortVersionString</key><string>0.8.4</string>
<key>LSMinimumSystemVersion</key><string>14.0</string>
<key>NSBonjourServices</key><array><string>_swiftlink._tcp</string></array>
<key>NSLocalNetworkUsageDescription</key><string>SwiftLink uses Local Network to discover and connect to paired Macs on your LAN.</string>
<key>NSScreenCaptureUsageDescription</key><string>SwiftLink shares your main display after you approve a session.</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
if test "${SWIFTLINK_X264:-0}" = 1; then
  plutil -replace LSMinimumSystemVersion -string 15.0 "$app/Contents/Info.plist"
  plutil -replace CFBundleVersion -string 17 "$app/Contents/Info.plist"
fi
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --deep --strict --all-architectures "$app"
# Avoid AppleDouble sidecars in the signed WebRTC framework on Finder extraction.
ditto -c -k --norsrc --noextattr --noacl --keepParent "$app" "$out/SwiftLink.zip"
if test "${SWIFTLINK_STAGE_ONLY:-0}" = 1; then exit 0; fi
mkdir -p dist
mv "$out/SwiftLink.zip" "dist/$archive"
