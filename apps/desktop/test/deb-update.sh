#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Install an older copy of a package, then update it the way the app does. This
# replaces the installed flowmux package, so use a disposable machine only.
# As a normal user it goes through pkexec, with a polkit rule instead of a password.
set -euo pipefail
deb=$(realpath "$1")
cd "$(dirname "$0")/.."
[[ ${CI:-} == true || ${FLOWMUX_DISPOSABLE:-} == 1 ]] || { echo 'Use a disposable machine' >&2; exit 2; }
root() { if ((EUID)); then sudo "$@"; else "$@"; fi; }
installed() { dpkg-query -W -f='${Version}' flowmux; }
name=$(basename "$deb")
version=$(dpkg-deb -f "$deb" Version)
work=$(mktemp -d)
rule=/etc/polkit-1/localauthority/50-local.d/flowmux-test.pkla
trap 'rm -rf -- "$work"; root rm -f "$rule"' EXIT

# A throwaway key stands in for the release key, which no build job can read.
openssl genpkey -algorithm ed25519 -out "$work/key.pem"
openssl pkey -in "$work/key.pem" -pubout -out "$work/public.pem"
dpkg-deb -R "$deb" "$work/old"
sed -i 's/^Version: .*/Version: 0.0.1/' "$work/old/DEBIAN/control"
node - "$work/old/opt/flowmux/resources/app/package.json" "$work/public.pem" <<'JS'
const fs = require('node:fs')
const [file, key] = process.argv.slice(2)
const info = JSON.parse(fs.readFileSync(file))
fs.writeFileSync(file, JSON.stringify({ ...info, version: '0.0.1', updateKey: fs.readFileSync(key, 'utf8') }))
JS
dpkg-deb --root-owner-group -Znone --build "$work/old" "$work/old.deb" >/dev/null
rm -r "$work/old"
root apt-get install -y --allow-downgrades "$work/old.deb"
test "$(installed)" = 0.0.1

mkdir "$work/download"
cp "$deb" "$work/download/$name"
node tools/sign-update.cjs "$work/download/$name" "$work/key.pem"
if ((EUID)); then
  root tee "$rule" >/dev/null <<PKLA
[Flowmux update test]
Identity=unix-user:$USER
Action=com.flowmux.App.update
ResultAny=yes
ResultInactive=yes
ResultActive=yes
PKLA
  update() {
    node -e '
      const { available, install } = require("/opt/flowmux/resources/app/deb-update.cjs")
      if (!available("/opt/flowmux/flowmux-desktop")) throw Error("In-app update unavailable")
      install(process.argv[1]).then((done) => process.exit(done ? 0 : 1))' "$1"
  }
else
  update() { /usr/lib/flowmux/install-update "$1"; }
fi

mkdir "$work/tampered"
cp "$work/download/"* "$work/tampered/"
printf x >>"$work/tampered/$name"
if update "$work/tampered/$name"; then echo 'Installed a tampered package' >&2; exit 1; fi
test "$(installed)" = 0.0.1

update "$work/download/$name"
test "$(installed)" = "$version"
test "$(node -p "require('/opt/flowmux/resources/app/package.json').version")" = "$version"
if compgen -G '/var/tmp/flowmux-update-*' >/dev/null; then echo 'Left files behind' >&2; exit 1; fi
echo "Updated the installed package from 0.0.1 to $version"
