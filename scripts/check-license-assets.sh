#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later

set -euo pipefail

notice="docs/legal/THIRD_PARTY_NOTICES.md"
test -s "$notice"

for source in \
    github.com/catppuccin/catppuccin \
    github.com/dracula/dracula-theme \
    github.com/primer/github-vscode-theme \
    github.com/morhetz/gruvbox \
    github.com/nordtheme/nord \
    github.com/atom/one-dark-syntax \
    github.com/altercation/solarized \
    github.com/tokyo-night/tokyo-night-vscode-theme \
    github.com/ghostty-org/ghostty \
    github.com/chriskempson/tomorrow-theme \
    github.com/lobehub/lobe-icons \
    github.com/Aider-AI/aider
do
    grep -Fq "$source" "$notice" || {
        echo "missing asset attribution: $source" >&2
        exit 1
    }
done

for theme in crates/flowmux-config/themes/*.theme; do
    case "$theme" in
        crates/flowmux-config/themes/flowmux-contrast-dark.theme|crates/flowmux-config/themes/flowmux-contrast-light.theme)
            license="GPL-3.0-or-later" ;;
        *) license="MIT" ;;
    esac
    IFS= read -r header < "$theme"
    if [ "$header" != "# SPDX-License-Identifier: $license" ]; then
        echo "missing $license SPDX header: $theme" >&2
        exit 1
    fi
done

grep -Fq "SPDX-License-Identifier: GPL-3.0-or-later" resources/themes/example.theme
grep -Fq "Ghostty contributors" resources/themes/example.theme
grep -Fq "Chris Kempson" resources/themes/example.theme
