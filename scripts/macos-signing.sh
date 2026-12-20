#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Only run on an ephemeral macOS release runner.
set -euo pipefail
[[ $GITHUB_ACTIONS == true && $RUNNER_OS == macOS ]]
case "$1" in
  prepare)
    : "${MAC_P12_PASSWORD:?}" "${MAC_IDENTITY:?}"
    [[ "$MAC_IDENTITY" == "Developer ID Application: "* ]]
    umask 077
    cert="$RUNNER_TEMP/developer.p12"
    trap 'rm -f "$cert"' EXIT
    printf '%s' "$MAC_P12" | base64 -D > "$cert"
    chain="$RUNNER_TEMP/flowmux.keychain-db"
    password=$(openssl rand -hex 32)
    security create-keychain -p "$password" "$chain"
    security set-keychain-settings -lut 3600 "$chain"
    security unlock-keychain -p "$password" "$chain"
    security import "$cert" -k "$chain" -P "$MAC_P12_PASSWORD" -T /usr/bin/codesign
    security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$chain" >/dev/null
    security list-keychains -d user -s "$chain" "$HOME/Library/Keychains/login.keychain-db"
    echo "FLOWMUX_MAC_SIGN_IDENTITY=$MAC_IDENTITY" >> "$GITHUB_ENV"
    ;;
  notarize)
    : "${NOTARY_ID:?}" "${NOTARY_ISSUER:?}" "${NOTARY_KEY:?}"
    image=$2
    umask 077
    key="$RUNNER_TEMP/AuthKey.p8"
    trap 'rm -f "$key"' EXIT
    printf '%s' "$NOTARY_KEY" > "$key"
    codesign --force --timestamp --sign "$FLOWMUX_MAC_SIGN_IDENTITY" "$image"
    xcrun notarytool submit "$image" --key "$key" --key-id "$NOTARY_ID" --issuer "$NOTARY_ISSUER" --wait
    xcrun stapler staple "$image"
    xcrun stapler validate "$image"
    spctl -a -t open --context context:primary-signature -vv "$image"
    (cd "$(dirname "$image")"; shasum -a 256 "$(basename "$image")" > "$(basename "$image").sha256")
    ;;
  *) exit 2 ;;
esac
