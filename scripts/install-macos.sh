#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Build and install the Flowmux desktop app on macOS.
#
# Usage:
#   scripts/install-macos.sh [--check] [--yes] [--launch] [--app-dir DIR]
#                            [--bin-dir DIR] [--bundle-only]
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_DIR="${FLOWMUX_MACOS_APP_DIR:-$HOME/Applications}"
BIN_DIR="${FLOWMUX_MACOS_BIN_DIR:-$HOME/.local/bin}"
NODE_MAJOR=24
CHECK_ONLY=false
ASSUME_YES=false
BUNDLE_ONLY=false
LAUNCH=false

usage() {
    sed -n '3,8p' "$0" >&2
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --check)
            CHECK_ONLY=true
            shift
            ;;
        -y|--yes)
            ASSUME_YES=true
            shift
            ;;
        # Older callers choose a Cargo profile. The app always uses release builds.
        --fast|--debug|--release)
            shift
            ;;
        --launch)
            LAUNCH=true
            shift
            ;;
        --bundle-only)
            BUNDLE_ONLY=true
            shift
            ;;
        --app-dir)
            APP_DIR="${2:?--app-dir requires a directory}"
            shift 2
            ;;
        --bin-dir)
            BIN_DIR="${2:?--bin-dir requires a directory}"
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            usage
            exit 2
            ;;
    esac
done

if [ "$BUNDLE_ONLY" = true ] && [ "$LAUNCH" = true ]; then
    echo "error: --bundle-only cannot be combined with --launch" >&2
    exit 2
fi

confirm() {
    local answer
    if [ "$ASSUME_YES" = true ]; then
        return 0
    fi
    if ! ( : </dev/tty ) 2>/dev/null; then
        echo "error: dependency installation needs a terminal; rerun ./install.sh in a terminal" >&2
        exit 1
    fi
    printf '%s [Y/n] ' "$1" >/dev/tty
    read -r answer </dev/tty || exit 1
    case "$answer" in
        ""|y|Y|yes|YES) ;;
        *) echo "==> installation cancelled"; exit 1 ;;
    esac
}

configure_macos_path() {
    local dir
    # Launchers omit these directories. Keep the user's own tools, such as a
    # newer Node.js from a version manager, ahead of them.
    for dir in \
        /usr/local/sbin \
        /usr/local/bin \
        /opt/homebrew/sbin \
        /opt/homebrew/bin \
        "$HOME/.cargo/bin"; do
        if [ -d "$dir" ] && [[ ":${PATH:-}:" != *":$dir:"* ]]; then
            PATH="${PATH:+$PATH:}$dir"
        fi
    done
    # Homebrew does not link node@24, and an older node may come first.
    for dir in "/opt/homebrew/opt/node@$NODE_MAJOR/bin" "/usr/local/opt/node@$NODE_MAJOR/bin"; do
        if [ -d "$dir" ] && [[ ":${PATH:-}:" != *":$dir:"* ]]; then
            PATH="$dir${PATH:+:$PATH}"
        fi
    done
    export PATH
}

node_ready() {
    command -v npm >/dev/null 2>&1 \
        && [ "$(node -p 'process.versions.node.split(".")[0]' 2>/dev/null || echo 0)" -ge "$NODE_MAJOR" ]
}

install_prerequisites() {
    if ! xcrun --find codesign >/dev/null 2>&1; then
        confirm "Install Apple's command-line build tools?"
        xcode-select --install
        echo "Finish the Apple installer, then rerun ./install.sh." >&2
        exit 1
    fi
    if ! node_ready; then
        if ! command -v brew >/dev/null 2>&1; then
            confirm "Homebrew is required for Node.js $NODE_MAJOR. Install it?"
            local bootstrap
            bootstrap=$(mktemp /tmp/flowmux-homebrew.XXXXXX)
            if ! curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh -o "$bootstrap" \
                || ! /bin/bash "$bootstrap" </dev/tty; then
                rm -f "$bootstrap"
                return 1
            fi
            rm -f "$bootstrap"
            configure_macos_path
        fi
        confirm "Install Node.js $NODE_MAJOR with Homebrew?"
        brew install "node@$NODE_MAJOR"
        configure_macos_path
    fi
    if ! command -v cargo >/dev/null 2>&1; then
        confirm "Install Rust with rustup?"
        curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
            | sh -s -- -y --profile minimal
        configure_macos_path
    fi
}

preflight_macos() {
    if [ "$(uname -s)" != "Darwin" ]; then
        cat >&2 <<'EOF'
error: scripts/install-macos.sh is for macOS.
On Linux, use ./install.sh instead.
EOF
        exit 1
    fi
    local missing=()
    for command in cargo git node npm codesign ditto iconutil python3 xattr; do
        command -v "$command" >/dev/null 2>&1 || missing+=("$command")
    done
    if [ "${#missing[@]}" -gt 0 ]; then
        echo "error: missing commands: ${missing[*]}" >&2
        exit 1
    fi
    if ! node_ready; then
        echo "error: Node.js $NODE_MAJOR or newer is required" >&2
        exit 1
    fi
    local msrv rust
    msrv=$(sed -n 's/^rust-version = "\(.*\)"$/\1/p' "$REPO_ROOT/Cargo.toml")
    rust=$(cd "$REPO_ROOT" && rustc --version 2>/dev/null | awk '{print $2}') || true
    if [ -n "$rust" ] && [ "$(printf '%s\n' "$msrv" "$rust" | sort -V | head -n1)" != "$msrv" ]; then
        echo "error: Rust $msrv or newer is required; found $rust at $(command -v rustc)" >&2
        exit 1
    fi
}

configure_macos_path
if [ "$CHECK_ONLY" = false ] && [ "$(uname -s)" = Darwin ]; then
    install_prerequisites
fi
preflight_macos
if [ "$CHECK_ONLY" = true ]; then
    echo "==> macOS preflight checks passed"
    exit 0
fi

cd "$REPO_ROOT"
echo "==> building flowmux (release)"
cargo build --release --locked -p flowmux-desktop-host -p flowmux-cli -p flowmux-daemon
work=$(mktemp -d /tmp/flowmux-package.XXXXXX)
bundle_pending=""
trap 'rm -rf "$work" "${bundle_pending:-}"' EXIT
(
    cd apps/desktop
    npm ci --no-audit --no-fund
    if [ "$BUNDLE_ONLY" = false ] && [ "$APP_DIR" = "$HOME/Applications" ] && [ "$BIN_DIR" = "$HOME/.local/bin" ]; then
        export FLOWMUX_SOURCE_INSTALL=1
    fi
    FLOWMUX_PACKAGE_OUT="$work/out" npm run package
)
packaged=$(find "$work/out" -maxdepth 2 -name Flowmux.app -type d | head -n 1)
[ -n "$packaged" ] || { echo "error: packaging produced no Flowmux.app" >&2; exit 1; }
version=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$packaged/Contents/Info.plist")

bundle_work="$REPO_ROOT/target/macos-bundle/Flowmux.app"
echo "==> creating $bundle_work"
rm -rf "$bundle_work"
mkdir -p "$(dirname "$bundle_work")"
ditto "$packaged" "$bundle_work"
# Keep the Finder and Dock name independent of the executable used to
# avoid colliding with the old lowercase CLI. Sign the final plist below.
/usr/libexec/PlistBuddy -c 'Set :CFBundleDisplayName Flowmux' "$bundle_work/Contents/Info.plist"
macos="$bundle_work/Contents/MacOS"
cli="$bundle_work/Contents/Resources/app/bin/cli"
# The GTK app's disk image updater requires these executables before it
# replaces Contents. Copies let earlier releases move to this app.
for binary in flowmux flowmuxctl flowmux-daemon flowmux-md-viewer; do
    install -m755 "$cli/$binary" "$macos/$binary"
done
xattr -cr "$bundle_work"
# Ad-hoc signatures change with every build, so macOS repeats privacy prompts
# such as Documents access. A stable identity keeps those grants across rebuilds.
sign_identity="${FLOWMUX_MAC_SIGN_IDENTITY:-${FLOWMUX_MACOS_SIGN_IDENTITY:-}}"
if [ -z "$sign_identity" ] && grep -Fq '"Flowmux Local Code Signing"' \
    <<<"$(security find-identity -p codesigning 2>/dev/null)"; then
    sign_identity="Flowmux Local Code Signing"
fi
sign_identity="${sign_identity:--}"
echo "==> signing with identity: $sign_identity"
if [[ "$sign_identity" == "Developer ID Application: "* ]]; then
    # The packager already signed the nested Electron frameworks and helpers.
    # Sign the four GTK-compatible Mach-O copies and seal the final plist.
    for binary in flowmux flowmuxctl flowmux-daemon flowmux-md-viewer; do
        codesign --force --timestamp --options runtime --sign "$sign_identity" "$macos/$binary"
    done
    codesign --force --timestamp --options runtime --preserve-metadata=entitlements --sign "$sign_identity" "$bundle_work"
else
    codesign --force --deep --sign "$sign_identity" "$bundle_work" >/dev/null
fi
codesign --verify --deep --strict "$bundle_work"

if [ "$BUNDLE_ONLY" = true ]; then
    echo "==> built bundle: $bundle_work"
    exit 0
fi

bundle_dest="$APP_DIR/Flowmux.app"
# Preserve an existing bundle's path on case-sensitive volumes. Its display
# name is refreshed by Info.plist; do not create a duplicate or rename a live app.
if [ ! -d "$bundle_dest" ]; then
    for existing_bundle in "$APP_DIR"/*.[aA][pP][pP]; do
        if [ -d "$existing_bundle" ] && \
            [ "$(basename "$existing_bundle" | tr '[:upper:]' '[:lower:]')" = "flowmux.app" ]; then
            bundle_dest="$existing_bundle"
            break
        fi
    done
fi

mkdir -p "$APP_DIR" "$BIN_DIR"
bundle_pending=$(mktemp -d "$APP_DIR/.Flowmux.app.previous.XXXXXX")
chmod 755 "$bundle_pending"
echo "==> installing app to $bundle_dest"
cp -R "$bundle_work/Contents" "$bundle_pending/Contents"
codesign --verify --deep --strict "$bundle_pending"
# Keep the outer app directory for Dock bookmarks and retain old mapped files.
python3 - "$bundle_pending" "$bundle_dest" <<'PYTHON'
import ctypes
import os
import sys

pending, destination = sys.argv[1:]
if os.path.exists(destination):
    libc = ctypes.CDLL(None, use_errno=True)
    swap = libc.renamex_np
    swap.argtypes = [ctypes.c_char_p, ctypes.c_char_p, ctypes.c_uint]
    swap.restype = ctypes.c_int
    if swap(os.fsencode(pending + "/Contents"),
            os.fsencode(destination + "/Contents"), 0x00000002) != 0:  # RENAME_SWAP
        raise OSError(ctypes.get_errno(), "could not atomically replace app contents")
else:
    os.rename(pending, destination)
PYTHON
bundle_pending=""
# Drop previous copies, including the one just replaced, once no process maps them.
still_running=false
for previous in "$APP_DIR"/.Flowmux.app.previous.*; do
    [ -d "$previous" ] || continue
    users=$(/usr/sbin/lsof -t -- \
        "$previous/Contents/MacOS/"* \
        "$previous/Contents/Resources/app/bin/"flowmux* \
        "$previous/Contents/Resources/app/bin/cli/"* \
        2>/dev/null || true)
    if [ -n "$users" ]; then
        still_running=true
        echo "==> previous app retained for running sessions: $previous"
    else
        rm -rf "$previous"
    fi
done
# Link the CLI from the app so a bare flowmux finds and opens it.
for binary in flowmux flowmuxctl flowmux-daemon flowmux-md-viewer; do
    ln -sfn "$bundle_dest/Contents/Resources/app/bin/cli/$binary" "$BIN_DIR/$binary"
done

"$BIN_DIR/flowmuxctl" hooks refresh-shims
echo "==> existing agent wrappers refreshed; provider settings and hooks unchanged"
echo "    Run '$BIN_DIR/flowmuxctl fix' to enable or repair other integrations."

echo "==> installed Flowmux $version:"
echo "    $bundle_dest"
echo "    $BIN_DIR/flowmux"
echo "    $BIN_DIR/flowmuxctl"
echo "    $BIN_DIR/flowmux-daemon"
if [ "$still_running" = true ]; then
    echo "==> A previous Flowmux build is still running, and launching again reopens it."
    echo "    Keep running only hides the windows. Save your work and finish active tasks,"
    echo "    then choose Quit or Stop agents and reopen Flowmux to use this build."
else
    echo "==> launch with: open \"$bundle_dest\""
fi

if [ "$LAUNCH" = true ]; then
    open "$bundle_dest"
fi
