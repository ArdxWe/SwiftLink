#!/bin/sh
# Never follow a build-directory override to a shared cache outside this project.
set -eu
cd "$(dirname "$0")/.."
for project in . windows; do
  (
    cd "$project"
    test -d target || exit 0
    if test -L target || ! cargo metadata --offline --no-deps --format-version 1 | grep -Fq "\"target_directory\":\"$PWD/target\""; then
      echo "Unexpected target directory for $PWD, skipping cleanup" >&2
      exit 1
    fi
    cargo clean --offline
  )
done
