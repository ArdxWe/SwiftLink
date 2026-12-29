#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
src=target/release/SwiftLink.app
mkdir -p dist
codesign --verify --deep --strict --all-architectures "$src"
for arch in arm64 x86_64; do
  case "$arch" in
    arm64) name=Apple-Silicon ;;
    x86_64) name=Intel ;;
  esac
  dir="target/release/$name"
  app="$dir/SwiftLink.app"
  mkdir -p "$dir"
  ditto --arch "$arch" "$src" "$app"
  rtc="$app/Contents/Frameworks/WebRTC.framework"
  codesign --force --sign - "$rtc"
  codesign --force --sign - "$app"
  codesign --verify --strict --deep "$app"
  for file in "$app/Contents/MacOS/SwiftLink" "$rtc/WebRTC"; do
    test "$(lipo -archs "$file")" = "$arch"
  done
  ditto -c -k --norsrc --noextattr --noacl --keepParent "$app" "target/release/SwiftLink-$name.zip"
  mv "target/release/SwiftLink-$name.zip" "dist/SwiftLink-macOS-$name.zip"
done
