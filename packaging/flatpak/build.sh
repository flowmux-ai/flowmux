#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage only the Linux Electron candidate and its desktop resources.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
candidate=${1:?Specify the Flowmux-linux-ARCH directory from npm run package}
out=${2:-"$PWD/Flowmux.flatpak"}
for file in flowmux-desktop resources/app/bin/{cli/flowmux,cli/flowmuxctl,flowmux-desktop-host}; do
    test -x "$candidate/$file" || { echo "Missing $file in $candidate" >&2; exit 1; }
done
if grep -q '"sourceRoot"' "$candidate/resources/app/package.json"; then
    echo 'Use a distribution build without a local checkout path.' >&2
    exit 1
fi
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/bundle"
cp "$here/com.flowmux.App.yml" "$work/"
cp "$here/launcher" "$here/../desktop/flowmux-desktop.desktop" "$here/../../resources/icons/flowmux.svg" "$work/bundle/"
cp -a "$candidate" "$work/bundle/desktop"
flatpak-builder --user --disable-download --disable-rofiles-fuse --state-dir="$work/state" \
    --repo="$work/repo" "$work/build" "$work/com.flowmux.App.yml"
flatpak build-bundle "$work/repo" "$out" com.flowmux.App stable
