#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Build and install the Flowmux desktop app on macOS or apt-based Linux
# (Ubuntu 22.04+). macOS delegates to scripts/install-macos.sh with all
# arguments unchanged. Linux installs the app under ~/.local/share/flowmux,
# links its CLI into ~/.local/bin and adds a launcher entry and icons.
#
# Usage: ./install.sh [--check] [--yes]
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$REPO_ROOT"

case "$(uname -s)" in
    Darwin) exec bash "$REPO_ROOT/scripts/install-macos.sh" "$@" ;;
    Linux) ;;
    *) echo "error: unsupported OS; use macOS or apt-based Linux." >&2; exit 1 ;;
esac

# Prefer rustup over an older distro Rust when both are installed.
if [ -d "$HOME/.cargo/bin" ]; then
    PATH="$HOME/.cargo/bin:$PATH"
fi
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"
NODE_MAJOR=24
NODE_DIR="$DATA_DIR/flowmux/node"
if [ -x "$NODE_DIR/bin/node" ]; then
    PATH="$NODE_DIR/bin:$PATH"
fi
export PATH

CHECK_ONLY=false
ASSUME_YES=false

usage() {
    sed -n '3,9p' "$0" >&2
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --check)
            CHECK_ONLY=true
            ;;
        -y|--yes)
            ASSUME_YES=true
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
    shift
done

confirm() {
    local answer
    if [ "$ASSUME_YES" = true ]; then
        return 0
    fi
    if [ ! -t 0 ]; then
        echo "error: dependency installation needs confirmation; rerun with --yes" >&2
        exit 1
    fi
    read -r -p "$1 [Y/n] " answer
    case "$answer" in
        ""|y|Y|yes|YES) ;;
        *) echo "==> installation cancelled"; exit 1 ;;
    esac
}

if ! command -v apt-get >/dev/null 2>&1 || ! command -v dpkg-query >/dev/null 2>&1; then
    echo "error: automatic dependency installation currently supports apt-based Linux." >&2
    echo "       Install the packages under 'Build from source' in docs/setup.md first." >&2
    exit 1
fi

if [ -r /etc/os-release ]; then
    # shellcheck disable=SC1091
    . /etc/os-release
    if [ "${ID:-}" = ubuntu ] \
        && dpkg --compare-versions "${VERSION_ID:-0}" lt 22.04; then
        echo "error: Ubuntu ${VERSION_ID:-unknown} is below flowmux's native-build floor (22.04)." >&2
        exit 1
    fi
fi

REQUIRED_APT_PACKAGES=(
    ca-certificates curl git xz-utils build-essential pkg-config libdbus-1-dev
    "libgtk-3-0t64|libgtk-3-0" libnss3 "libasound2t64|libasound2" libgbm1 xdg-utils
)
package_installed() {
    dpkg-query -W -f='${Status}' "$1" 2>/dev/null \
        | grep -q '^install ok installed$'
}
resolve_missing_package() {
    local spec="$1" candidate first=""
    local IFS='|'
    for candidate in $spec; do
        [ -n "$first" ] || first="$candidate"
        if package_installed "$candidate"; then
            return 1
        fi
    done
    if command -v apt-cache >/dev/null 2>&1; then
        for candidate in $spec; do
            if apt-cache show "$candidate" >/dev/null 2>&1; then
                printf '%s\n' "$candidate"
                return 0
            fi
        done
    fi
    printf '%s\n' "$first"
    return 0
}
MISSING_APT_PACKAGES=()
for package in "${REQUIRED_APT_PACKAGES[@]}"; do
    if resolved=$(resolve_missing_package "$package"); then
        MISSING_APT_PACKAGES+=("$resolved")
    fi
done

MSRV="$(sed -n 's/^rust-version = "\(.*\)"$/\1/p' Cargo.toml)"
rust_is_ready() {
    local tool version
    for tool in rustc cargo; do
        command -v "$tool" >/dev/null 2>&1 || return 1
        version="$($tool --version 2>/dev/null | awk '{print $2}')"
        [ -n "$version" ] || return 1
        [ "$(printf '%s\n' "$MSRV" "$version" | sort -V | head -n1)" = "$MSRV" ] \
            || return 1
    done
}
node_is_ready() {
    command -v npm >/dev/null 2>&1 \
        && [ "$(node -p 'process.versions.node.split(".")[0]' 2>/dev/null || echo 0)" -ge "$NODE_MAJOR" ]
}

RUST_READY=true
rust_is_ready || RUST_READY=false
NODE_READY=true
node_is_ready || NODE_READY=false

if [ "$CHECK_ONLY" = true ]; then
    status=0
    if [ "${#MISSING_APT_PACKAGES[@]}" -gt 0 ]; then
        echo "missing system packages: ${MISSING_APT_PACKAGES[*]}" >&2
        status=1
    fi
    if [ "$RUST_READY" = false ]; then
        echo "missing Rust toolchain: rustc/cargo $MSRV or newer" >&2
        status=1
    fi
    if [ "$NODE_READY" = false ]; then
        echo "missing Node.js $NODE_MAJOR or newer" >&2
        status=1
    fi
    if [ "$status" -eq 0 ]; then
        echo "==> prerequisites OK"
    fi
    exit "$status"
fi

if [ "${#MISSING_APT_PACKAGES[@]}" -gt 0 ]; then
    echo "The following required system packages are missing:"
    printf '  %s\n' "${MISSING_APT_PACKAGES[@]}"
    confirm "Install them with apt now?"

    APT=(apt-get)
    if [ "$(id -u)" -ne 0 ]; then
        if ! command -v sudo >/dev/null 2>&1; then
            echo "error: sudo is required to install system packages" >&2
            exit 1
        fi
        APT=(sudo apt-get)
    fi
    "${APT[@]}" update
    "${APT[@]}" install -y --no-install-recommends "${MISSING_APT_PACKAGES[@]}"
fi

if [ "$RUST_READY" = false ]; then
    confirm "Install or update Rust $MSRV+ with rustup now?"
    if command -v rustup >/dev/null 2>&1; then
        rustup toolchain install stable --profile minimal
    else
        curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
            | sh -s -- -y --profile minimal
    fi
    if [ -f "$HOME/.cargo/env" ]; then
        # shellcheck disable=SC1091
        . "$HOME/.cargo/env"
    fi
    rust_is_ready || {
        echo "error: rustup did not provide rustc/cargo $MSRV or newer" >&2
        exit 1
    }
fi

# Distribution Node.js packages are older than the app's build requires.
# Use the official release after checking it against the published digest.
if [ "$NODE_READY" = false ]; then
    case "$(uname -m)" in
        x86_64) node_arch=x64 ;;
        aarch64) node_arch=arm64 ;;
        *) echo "error: unsupported architecture $(uname -m)" >&2; exit 1 ;;
    esac
    confirm "Download Node.js $NODE_MAJOR to $NODE_DIR?"
    node_work=$(mktemp -d)
    trap 'rm -rf "$node_work"' EXIT
    base="https://nodejs.org/dist/latest-v$NODE_MAJOR.x"
    curl --proto '=https' --tlsv1.2 -fsSL "$base/SHASUMS256.txt" -o "$node_work/SHASUMS256.txt"
    archive=$(awk -v arch="$node_arch" '$2 ~ "^node-v[0-9.]+-linux-" arch "\\.tar\\.xz$" { print $2; exit }' "$node_work/SHASUMS256.txt")
    [ -n "$archive" ] || { echo "error: no Node.js $NODE_MAJOR release for $node_arch" >&2; exit 1; }
    curl --proto '=https' --tlsv1.2 -fsSL "$base/$archive" -o "$node_work/$archive"
    (cd "$node_work" && grep -F "  $archive" SHASUMS256.txt | sha256sum -c -)
    mkdir -p "$node_work/node"
    tar -xJf "$node_work/$archive" -C "$node_work/node" --strip-components=1
    rm -rf "$NODE_DIR"
    mkdir -p "$(dirname "$NODE_DIR")"
    mv "$node_work/node" "$NODE_DIR"
    PATH="$NODE_DIR/bin:$PATH"
    node_is_ready || { echo "error: Node.js $NODE_MAJOR is unavailable" >&2; exit 1; }
fi

echo "==> building flowmux (release)"
cargo build --release --locked -p flowmux-desktop-host -p flowmux-cli -p flowmux-daemon
work=$(mktemp -d)
pending=""
trap 'rm -rf "$work" "${node_work:-}" "${pending:-}"' EXIT
(
    cd apps/desktop
    npm ci --no-audit --no-fund
    FLOWMUX_SOURCE_INSTALL=1 FLOWMUX_PACKAGE_OUT="$work/out" npm run package
)
packaged=$(find "$work/out" -mindepth 1 -maxdepth 1 -type d -name 'Flowmux-linux-*' | head -n 1)
[ -x "$packaged/flowmux-desktop" ] || { echo "error: packaging produced no app" >&2; exit 1; }

APP_ROOT="$DATA_DIR/flowmux"
APP_DIR="$APP_ROOT/app"
echo "==> installing app to $APP_DIR"
mkdir -p "$APP_ROOT"
pending=$(mktemp -d "$APP_ROOT/.app.pending.XXXXXX")
cp -a "$packaged/." "$pending/"
dir_in_use() {
    local dir="$1" exe target
    for exe in /proc/[0-9]*/exe; do
        target=$(readlink "$exe" 2>/dev/null || true)
        case "$target" in
            "$dir"/*) return 0 ;;
        esac
    done
    return 1
}

# Running windows keep their files in the retained copy; the next launch uses the new one.
for previous in "$APP_ROOT"/.app.previous.*; do
    if [ -d "$previous" ] && ! dir_in_use "$previous"; then
        rm -rf "$previous"
    fi
done
if [ -d "$APP_DIR" ]; then
    mv "$APP_DIR" "$(mktemp -d "$APP_ROOT/.app.previous.XXXXXX")/app"
fi
mv "$pending" "$APP_DIR"
pending=""

# Link the CLI from the app so a bare flowmux finds and opens it.
link_binaries() {
    local dir="$1" binary
    for binary in flowmux flowmuxctl flowmux-daemon flowmux-md-viewer; do
        ln -sfn "$APP_DIR/resources/app/bin/cli/$binary" "$dir/$binary"
    done
    ln -sfn "$APP_DIR/flowmux-desktop" "$dir/flowmux-desktop"
}

BIN_DIR="$HOME/.local/bin"
install -d "$BIN_DIR"
link_binaries "$BIN_DIR"
# Earlier GTK releases also installed copies into ~/.cargo/bin. Replace any
# existing entries there so ~/.cargo/bin on PATH cannot shadow the new app.
CARGO_BIN_DIR="$HOME/.cargo/bin"
if [ -d "$CARGO_BIN_DIR" ]; then
    has_legacy_cargo_bins=false
    for binary in flowmux flowmuxctl flowmux-daemon flowmux-md-viewer flowmux-desktop; do
        if [ -e "$CARGO_BIN_DIR/$binary" ] || [ -L "$CARGO_BIN_DIR/$binary" ]; then
            has_legacy_cargo_bins=true
            break
        fi
    done
    if [ "$has_legacy_cargo_bins" = true ]; then
        link_binaries "$CARGO_BIN_DIR"
        echo "==> updated legacy links in $CARGO_BIN_DIR"
    fi
fi
# The Markdown reader is part of the app now.
rm -f "$DATA_DIR/applications/com.flowmux.App.Markdown.desktop" \
    "$DATA_DIR/icons/hicolor/scalable/apps/com.flowmux.App.Markdown.svg"
echo "==> installed to $BIN_DIR"

# The packaged profile covers the default data directory only. Print the
# executable pattern that a profile for this app directory needs.
apparmor_attachment() {
    local dir
    dir=$(realpath "$1") # AppArmor matches the path after resolving symlinks.
    if [[ "$dir" =~ ^/home/[^/]+/\.local/share/flowmux/app$ ]]; then
        printf '%s' '/home/*/.local/share/flowmux/app/flowmux-desktop'
    else
        printf '"%s/flowmux-desktop"' "$(printf '%s' "$dir" | sed 's/[][*?{}^"\\]/\\&/g')"
    fi
}

# Ubuntu restricts unprivileged user namespaces, which Chromium's sandbox needs.
# An existing profile is managed by the administrator and AppArmor service.
APPARMOR_PROFILE=/etc/apparmor.d/flowmux-desktop-user
if [ ! -r /proc/sys/kernel/apparmor_restrict_unprivileged_userns ] \
    || [ "$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns)" != 1 ]; then
    :
elif [ -e "$APPARMOR_PROFILE" ]; then
    attachment=$(apparmor_attachment "$APP_DIR")
    if ! grep -qsF -- "$attachment" "$APPARMOR_PROFILE"; then
        echo "warning: $APPARMOR_PROFILE may not cover this installation." >&2
        echo "         If Flowmux does not start, add a profile for $attachment." >&2
    fi
else
    confirm "Install the Flowmux AppArmor profile to enable Chromium's sandbox?"
    SUDO=()
    if [ "$(id -u)" -ne 0 ]; then
        if ! command -v sudo >/dev/null 2>&1; then
            echo "error: sudo is required to install the AppArmor profile" >&2
            exit 1
        fi
        SUDO=(sudo)
    fi
    attachment=$(apparmor_attachment "$APP_DIR")
    while IFS= read -r line || [ -n "$line" ]; do
        case "$line" in
            "profile flowmux-desktop-user "*)
                line="profile flowmux-desktop-user $attachment flags=(unconfined) {" ;;
        esac
        printf '%s\n' "$line"
    done < packaging/apparmor/flowmux-desktop-user > "$work/flowmux-desktop-user"
    "${SUDO[@]}" install -m644 "$work/flowmux-desktop-user" "$APPARMOR_PROFILE"
    "${SUDO[@]}" apparmor_parser -r "$APPARMOR_PROFILE"
fi

# A .desktop file alone is not enough: the launcher resolves
# `Icon=com.flowmux.App` through the hicolor theme.
APP_ID="com.flowmux.App"
install -d "$DATA_DIR/applications"
DESKTOP_EXEC="$APP_DIR/flowmux-desktop"
DESKTOP_EXEC=${DESKTOP_EXEC//\\/\\\\\\\\}
DESKTOP_EXEC=${DESKTOP_EXEC//\"/\\\"}
DESKTOP_EXEC=${DESKTOP_EXEC//\`/\\\`}
DESKTOP_EXEC=${DESKTOP_EXEC//\$/\\\$}
while IFS= read -r line || [ -n "$line" ]; do
    if [ "$line" = "Exec=flowmux-desktop %F" ]; then
        printf 'Exec="%s" %%F\n' "$DESKTOP_EXEC"
    else
        printf '%s\n' "$line"
    fi
done < packaging/desktop/flowmux-desktop.desktop \
    > "$DATA_DIR/applications/$APP_ID.desktop"
chmod 644 "$DATA_DIR/applications/$APP_ID.desktop"
echo "==> installed desktop entry to $DATA_DIR/applications/$APP_ID.desktop"

icons="$DATA_DIR/icons/hicolor"
install -d "$icons/scalable/apps"
install -m644 resources/icons/flowmux.svg "$icons/scalable/apps/$APP_ID.svg"
for size in 16 24 32 48 64 96 128 256 512; do
    dir="$icons/${size}x${size}/apps"
    install -d "$dir"
    install -m644 "resources/icons/flowmux-${size}.png" "$dir/$APP_ID.png"
done
echo "==> installed icons to $DATA_DIR/icons/hicolor"

# Refresh the launcher caches. Both tools are optional: GNOME rescans on login
# anyway, so a missing binary only delays the icon showing up.
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$DATA_DIR/applications" 2>/dev/null || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -qtf "$DATA_DIR/icons/hicolor" 2>/dev/null || true
fi

"$BIN_DIR/flowmuxctl" hooks refresh-shims
echo "==> existing agent wrappers refreshed; provider settings and hooks unchanged"
echo "    Run '$BIN_DIR/flowmuxctl fix' to enable or repair other integrations."

# A second launch hands control back to the owner of Electron's profile lock.
profile=${FLOWMUX_DESKTOP_PROFILE:-${XDG_CONFIG_HOME:-$HOME/.config}/flowmux-desktop}
lock=$(readlink "$profile/SingletonLock" 2>/dev/null || true)
pid=${lock##*-}
if [[ $pid =~ ^[0-9]+$ ]]; then
    for previous in "$APP_ROOT"/.app.previous.*/app/flowmux-desktop; do
        if [[ /proc/$pid/exe -ef "$previous" ]]; then
            echo "==> Installed. The previous Flowmux build is still running (PID $pid)."
            echo "    Launching again will reopen that build. Keep running only hides the windows."
            echo "    Save your work and finish active tasks, then choose Quit or Stop agents and reopen Flowmux."
            exit 0
        fi
    done
fi
echo "==> done. Fully restart any open Flowmux windows to use the installed build."
