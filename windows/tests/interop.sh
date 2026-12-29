#!/bin/bash
set -eu
cd "$(dirname "$0")/../.."
mkdir -p target/windows
sed 's/try await checkCloud(profile)/try await cross(profile); return/' mac/Smoke.swift > target/windows/Smoke.swift
cat windows/tests/Interop.swift >> target/windows/Smoke.swift
sed 's|mac/\*.swift|$(find mac -name "*.swift" ! -name Smoke.swift) target/windows/Smoke.swift|' scripts/native-compile.sh > target/native-cross.sh
sh target/native-cross.sh -Xlinker -rpath -Xlinker "$PWD/target/release/SwiftLink.app/Contents/Frameworks" -o target/windows/mac-peer
export MAC_PEER="$PWD/target/windows/mac-peer"
cd cloud
node test.mjs ../windows/tests/run-rust.sh
