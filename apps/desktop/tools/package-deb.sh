#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Wrap the native Electron candidate without replacing an existing GTK install.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(node -p "require('./package.json').version")
arch=$(dpkg --print-architecture)
case "$arch" in
  amd64) platform=x64 ;;
  arm64) platform=arm64 ;;
  *) echo "Unsupported desktop architecture: $arch" >&2; exit 1 ;;
esac
out=${FLOWMUX_PACKAGE_OUT:-${CARGO_TARGET_DIR:-../../target}/desktop/$version}
source="$out/Flowmux-linux-$platform"
test -x "$source/flowmux-desktop"
test -x "$source/resources/app/bin/cli/flowmux-daemon"
test "$(node -p "require(require('path').resolve(process.argv[1])).version" "$source/resources/app/package.json")" = "$version"
deb="$out/flowmux-desktop_${version}_$arch.deb"
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
assets=../../packaging/desktop
install -d "$stage"/{DEBIAN,opt,usr/bin}
cp -a "$source" "$stage/opt/flowmux-desktop"
# Electron Packager uses a private staging directory. The installed tree is root-owned.
chmod -R a+rX,go-w "$stage"
ln -s /opt/flowmux-desktop/flowmux-desktop "$stage/usr/bin/flowmux-desktop"
install -Dm644 "$assets/flowmux-desktop.desktop" "$stage/usr/share/applications/flowmux-desktop.desktop"
install -Dm644 ../../resources/icons/flowmux.svg "$stage/usr/share/icons/hicolor/scalable/apps/flowmux-desktop.svg"
install -Dm644 "$assets/flowmux-desktop.apparmor" "$stage/usr/share/flowmux-desktop/flowmux-desktop.apparmor"
install -m755 "$assets/postinst" "$assets/prerm" "$stage/DEBIAN/"
# Use the highest glibc symbol version required by the shipped binaries.
glibc=$(readelf --version-info "$source/flowmux-desktop" "$source"/*.so* \
  "$source"/resources/app/bin/flowmux-desktop-* "$source"/resources/app/bin/cli/* |
  grep -oE 'GLIBC_[0-9]+(\.[0-9]+)+' | cut -d_ -f2 | sort -Vu | tail -1)
cat >"$stage/DEBIAN/control" <<CONTROL
Package: flowmux-desktop
Version: $version
Architecture: $arch
Maintainer: The Flowmux Authors <noreply@flowmux.invalid>
Section: utils
Priority: optional
Depends: libc6 (>= $glibc), libgtk-3-0, libnss3, libnspr4, libasound2, libgbm1, libdbus-1-3, libcups2, libxkbcommon0, libudev1, libatk-bridge2.0-0, libxrandr2, libxcomposite1, libxdamage1, libxfixes3
Recommends: git, openssh-client, xdg-utils
Description: Flowmux Desktop preview for terminal workspaces and coding agents
 Includes the Electron UI, Rust terminal host, CLI and managed Agent Host.
 Uses a separate profile and can be installed alongside Flowmux GTK.
CONTROL
rm -f -- "$deb.asc"
dpkg-deb --root-owner-group -Zxz -z2 --build "$stage" "$deb"
if [[ -n ${FLOWMUX_DEB_SIGN_KEY:-} ]]; then
  [[ $FLOWMUX_DEB_SIGN_KEY =~ ^[[:xdigit:]]{40}$ || $FLOWMUX_DEB_SIGN_KEY =~ ^[[:xdigit:]]{64}$ ]] ||
    { echo 'Use a full OpenPGP key fingerprint' >&2; exit 1; }
  gpg --batch --local-user "$FLOWMUX_DEB_SIGN_KEY" --armor --detach-sign --output "$stage/signature" "$deb"
  gpg --batch --export "$FLOWMUX_DEB_SIGN_KEY" >"$stage/keyring.gpg"
  gpgv --keyring "$stage/keyring.gpg" "$stage/signature" "$deb"
  mv "$stage/signature" "$deb.asc"
fi
