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
export TMPDIR=/tmp SHELL=/bin/bash
for key in ${!FLOWMUX_@}; do unset "$key"; done
report="$CARGO_TARGET_DIR/ci/$platform"
phase() { python3 scripts/ci-phase.py "$report" "$@"; }

if [[ $group != desktop ]]; then
    phase fmt 180 cargo fmt --all -- --check
    phase installer 120 python3 scripts/test-install.py
    # Linux CI covers these checks. The macOS runner is reserved for native behavior.
    if [[ $platform == linux || -z ${CI:-} ]]; then
        phase clippy 900 cargo clippy --workspace --all-targets --locked -- -D warnings
        phase team 120 python3 scripts/test-agent-team.py
    fi
    if [[ $platform == linux ]]; then
        # CI starts a macOS runner only for a release, so lint the macOS code here.
        # ponytail: Clippy needs no C objects, so `true` stands in for Apple's
        # compiler. Linking and running macOS tests still needs a Mac.
        rustup target add aarch64-apple-darwin
        phase darwin 900 env CC_aarch64_apple_darwin=true AR_aarch64_apple_darwin=true \
            cargo clippy --workspace --all-targets --locked --target aarch64-apple-darwin -- -D warnings
    fi
    phase runner 120 python3 scripts/test-agent-unit-runner.py
    if [[ $platform == macos ]]; then
        phase dmg 300 python3 scripts/test-update-macos-dmg.py
    else
        phase lifecycle 120 python3 scripts/test-agent-unit-lifecycle.py
    fi
    phase build 1200 cargo build --workspace --locked
    export PATH="$CARGO_TARGET_DIR/debug:$PATH"
    if [[ $platform == linux ]]; then
        phase containment 120 python3 scripts/test-agent-containment.py
    fi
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
    cd apps/desktop
    npm ci
    npm test
    scenarios=native
    if [[ $suite == extended ]]; then
        cargo build --locked -p flowmux-desktop-host --example hook_fixture
        scenarios=all
    fi
    bash test/scenarios.sh "$scenarios"
fi
