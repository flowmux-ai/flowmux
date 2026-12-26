#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Print the workspace version after checking the desktop package and, when
# RELEASE_TAG is set, the release tag against it.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(awk -F '"' '/^version = / { print $2; exit }' Cargo.toml)
[[ -z ${RELEASE_TAG:-} || $RELEASE_TAG == "v$version" ]] \
    || { echo "Release tag must match the workspace version" >&2; exit 1; }
[[ $(node -p "require('./apps/desktop/package.json').version") == "$version" ]] \
    || { echo "apps/desktop/package.json must match the workspace version" >&2; exit 1; }
echo "$version"
