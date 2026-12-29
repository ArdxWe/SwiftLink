#!/bin/sh
set -eu
mkdir -p target/native .cache/mac
hash=34c3be7fbb40818e1f56215d58998811771692c8324d4583a1237ecc6fbaffa7
archive=.cache/mac/M159.zip
if ! test -f "$archive"; then
  curl -fL --retry 2 --max-time 900 https://github.com/stasel/WebRTC/releases/download/159.0.0/WebRTC-M159.xcframework.zip -o "$archive.partial"
  echo "$hash  $archive.partial" | shasum -a 256 --check
  mv "$archive.partial" "$archive"
fi
echo "$hash  $archive" | shasum -a 256 --check
unzip -oq "$archive" 'WebRTC.xcframework/macos-*/*' -d target/native
