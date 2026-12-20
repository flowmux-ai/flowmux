#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# GTK 0.16 extracts exactly three filenames. Carry the complete app inside
# the launcher so a verified upgrade also works offline on its first start.
set -euo pipefail
source_dir=$(realpath "$1")
out=$(realpath "$2")
version=$3
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
name=flowmux-$version-x86_64-unknown-linux-gnu
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
mkdir "$stage/$name"
tar -C "$source_dir" -czf "$stage/payload" .
digest=$(sha256sum "$stage/payload" | cut -d' ' -f1)
launcher="$stage/$name/flowmux"
{
    echo '#!/usr/bin/env bash'
    echo '# SPDX-License-Identifier: GPL-3.0-or-later'
    echo "digest=$digest"
    cat <<'LAUNCH'
set -euo pipefail
base="${XDG_DATA_HOME:-$HOME/.local/share}/flowmux"
app="$base/desktop-$digest"
if [[ ! -x "$app/flowmux-desktop" ]]; then
    mkdir -p "$base"
    stage=$(mktemp -d "$base/.unpack.XXXXXXXX")
    trap 'rm -rf -- "$stage"' EXIT
    line=$(awk '/^__FLOWMUX_PAYLOAD__$/ {print NR+1; exit}' "$0")
    tail -n +"$line" "$0" > "$stage/archive"
    (cd "$stage"; echo "$digest  archive" | sha256sum -c --status -)
    mkdir "$stage/app"
    tar -xzf "$stage/archive" -C "$stage/app"
    # Concurrent CLI launches can finish installing the same immutable tree.
    mv -T "$stage/app" "$app" || test -x "$app/flowmux-desktop"
    rm -rf -- "$stage"
    trap - EXIT
fi
entry=${FLOWMUX_LEGACY_ENTRY:-flowmux}
unset FLOWMUX_LEGACY_ENTRY
case $entry in
    flowmux-md-viewer) exec "$app/resources/app/bin/cli/flowmux-md-viewer" "$@" ;;
    flowmuxctl) exec "$app/resources/app/bin/cli/flowmuxctl" "$@" ;;
    *) exec "$app/resources/app/bin/cli/flowmux" "$@" ;;
esac
exit 1
__FLOWMUX_PAYLOAD__
LAUNCH
    cat "$stage/payload"
} > "$launcher"
for entry in flowmuxctl flowmux-md-viewer; do
    cat > "$stage/$name/$entry" <<'ENTRY'
#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
set -euo pipefail
export FLOWMUX_LEGACY_ENTRY=${0##*/}
exec "$(dirname "$(readlink -f "$0")")/flowmux" "$@"
ENTRY
done
chmod 755 "$stage/$name/"*
tar -C "$stage" -czf "$out/$name.tar.gz" "$name"
(cd "$out"; sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
# Match the released updater's selective extraction and validate the entry points.
mkdir "$stage/installed"
tar -xzf "$out/$name.tar.gz" -C "$stage/installed" --strip-components=1 \
    "$name/flowmux" "$name/flowmuxctl" "$name/flowmux-md-viewer"
export XDG_DATA_HOME="$stage/data"
test "$("$stage/installed/flowmuxctl" --version)" = "flowmux $version"
test "$("$stage/installed/flowmux" --version)" = "flowmux $version"
test -x "$stage/data/flowmux/desktop-$digest/flowmux-desktop"
