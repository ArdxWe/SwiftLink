#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
framework=target/native/WebRTC.xcframework/macos-x86_64_arm64
arch=${SWIFTLINK_ARCH:-$(uname -m)}
case "$arch" in
  arm64) rust_target=aarch64-apple-darwin ;;
  x86_64) rust_target=x86_64-apple-darwin ;;
  *) echo "Unsupported Mac architecture: $arch" >&2; exit 1 ;;
esac
export MACOSX_DEPLOYMENT_TARGET=14.0
cargo build --locked --release --target "$rust_target"
swiftc -swift-version 5 -target "$arch-apple-macosx$MACOSX_DEPLOYMENT_TARGET" \
  -parse-as-library -module-cache-path "target/modules/$arch" \
  -F "$framework" -framework WebRTC -import-objc-header mac/Input.h \
  -L "target/$rust_target/release" -lswiftlink_input \
  -Xlinker -rpath -Xlinker @executable_path/../Frameworks "$@" mac/*.swift
