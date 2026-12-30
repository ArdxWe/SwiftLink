#!/bin/bash
set -eu
cd "$(dirname "$0")/../.."
mkdir -p target/windows
sed 's/try await checkCloud(profile)/try await cross(profile); return/' mac/Smoke.swift > target/windows/Smoke.swift
cat windows/tests/Interop.swift >> target/windows/Smoke.swift
sed 's|mac/\*.swift|$(find mac -name "*.swift" ! -name Smoke.swift) target/windows/Smoke.swift|' scripts/native-compile.sh > target/native-cross.sh
flags=()
if [[ "${SWIFTLINK_TEST_RELAY:-}" == 1 ]]; then
  flags=(-D SWIFTLINK_RELAY_TEST)
fi
if [[ "${SWIFTLINK_LIVE_RELAY:-}" == 1 ]]; then
  flags=(-D SWIFTLINK_RELAY_TEST -D SWIFTLINK_LIVE_RELAY)
  export SWIFTLINK_TEST_RELAY=1 SWIFTLINK_TEST_PORT=0
fi
sh target/native-cross.sh ${flags[@]+"${flags[@]}"} -Xlinker -rpath -Xlinker "$PWD/target/release/SwiftLink.app/Contents/Frameworks" -o target/windows/mac-peer
export MAC_PEER="$PWD/target/windows/mac-peer"
cd cloud
if [[ "${SWIFTLINK_LIVE_RELAY:-}" == 1 ]]; then
  exec ../windows/tests/run-rust.sh
fi
node test.mjs ../windows/tests/run-rust.sh
