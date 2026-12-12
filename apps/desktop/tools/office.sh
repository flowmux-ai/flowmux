#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Developer-only asset generation after a Linux debug build of flowmux.
set -euo pipefail
cd "$(dirname "$0")/../../.."
deps="${CARGO_TARGET_DIR:-target}/debug/deps"
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work/ui" apps/desktop/office
ln -s "$PWD/crates/flowmux/src/ui/agent_office" "$work/ui/agent_office"
cp apps/desktop/tools/office.rs "$work/main.rs"
library() {
  find "$deps" -name "lib$1-*.rlib" -printf '%T@ %p\n' | sort -rn | sed -n '1s/^[^ ]* //p'
}
rustc --edition=2021 -L "dependency=$deps" --extern gtk="$(library gtk4)" \
  --extern flowmux_core="$(library flowmux_core)" --extern png="$(library png)" \
  -o "$work/office" "$work/main.rs"
"$work/office" > "$work/rooms.json"
cp "$work/rooms.json" apps/desktop/office/rooms.json
