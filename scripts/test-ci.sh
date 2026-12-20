#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
set -euo pipefail
cd "$(dirname "$0")/.."
platform=${1:-linux}
suite=${2:-regression}
group=${3:-all}
case "$platform" in linux|macos) ;; *) exit 2;; esac
case "$suite" in regression|extended) ;; *) exit 2;; esac
case "$group" in all|workspace|desktop) ;; *) exit 2;; esac

export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$PWD/target"}
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
export TMPDIR=/tmp
for key in ${!FLOWMUX_@}; do unset "$key"; done
report="$CARGO_TARGET_DIR/ci/$platform"
phase() { python3 scripts/ci-phase.py "$report" "$@"; }

if [[ $group != desktop ]]; then
    phase fmt 180 cargo fmt --all -- --check
    phase installer 120 python3 scripts/test-install.py
    phase team 120 python3 scripts/test-agent-team.py
    phase runner 120 python3 scripts/test-agent-unit-runner.py
    if [[ $platform == macos ]]; then
        phase dmg 300 python3 scripts/test-update-macos-dmg.py
    else
        phase lifecycle 120 python3 scripts/test-agent-unit-lifecycle.py
    fi
    phase build 1200 cargo build --workspace --locked
    export PATH="$CARGO_TARGET_DIR/debug:$PATH"
    if [[ ${GITHUB_ACTIONS:-} == true ]]; then
        phase workspace 1500 python3 scripts/test-agent-unit.py --worker --all
    else
        phase workspace 1500 python3 scripts/test-agent-unit.py --all
    fi
fi
if [[ $group != workspace ]]; then
    phase host 1200 cargo build -p flowmux-desktop-host -p flowmux-cli --locked
    export FLOWMUX_TEST_CLI="$CARGO_TARGET_DIR/debug/flowmuxctl"
    export FLOWMUX_DESKTOP_HOST="$CARGO_TARGET_DIR/debug/flowmux-desktop-host"
    export FLOWMUX_DESKTOP_CWD="$PWD"
    cd apps/desktop
    npm ci
    npm test
    run=()
    if [[ $platform == linux ]]; then run=(xvfb-run -a); fi
    "${run[@]}" node test/run-ui.cjs
    "${run[@]}" node test/reconnect.cjs
    "${run[@]}" node test/import-gtk.cjs
    if [[ $suite == extended ]]; then
        cargo build --locked -p flowmux-desktop-host --example hook_fixture
        "${run[@]}" node test/run-native.cjs
        "${run[@]}" node test/run-native.cjs "$CARGO_TARGET_DIR/debug/examples/hook_fixture" "$CARGO_TARGET_DIR/debug/flowmux-desktop-ctl" --restore
        FLOWMUX_TEST_TEAM=1 "${run[@]}" node test/run-native.cjs
    fi
fi
