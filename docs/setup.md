<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Setup and troubleshooting

Flowmux supports Linux and macOS. See [Install](../README.md#install) for
Ubuntu packages and the [macOS guide](../packaging/macos/README.md) for the
Apple Silicon DMG, runtime dependencies, and updates.
Run source build commands and helper scripts from the repository root.

## Build from source

This branch installs the Electron desktop and replaces the GTK launcher.
Before switching, save your work and back up the offline GTK profile.
To test without replacing the installed app, use the
[standalone build](../apps/desktop/README.md#build-a-standalone-preview) with a separate profile.

The GTK updater for Linux amd64 source installs looks for a tarball.
Desktop releases provide Debian packages instead. To keep a user-local
installation, check out the intended desktop release and rerun the source
installer below. Check `command -v flowmux` afterwards. An older executable
in `~/.cargo/bin` can take precedence over the new `~/.local/bin/flowmux`.

On Ubuntu 24.04+ or macOS (Apple Silicon), run from the repository root:

```sh
./install.sh
```

The installer checks dependencies and asks to install missing packages and
Rust. On macOS, it also offers Homebrew and Apple's command-line tools;
if the Apple installer opens, finish it and rerun `./install.sh`.
Press Enter at `[Y/n]` to install, or type `n` to cancel.
Use `--check` to check dependencies without installing.

Ubuntu installs the app in `$XDG_DATA_HOME/flowmux/app` (by default
`~/.local/share/flowmux/app`) and links the CLI in `~/.local/bin`.
macOS installs `~/Applications/Flowmux.app` and CLI commands in `~/.local/bin`.
You can run `./install.sh` from a Flowmux
terminal while the app is running. The new version is installed immediately;
existing sessions keep running their current version until you quit and reopen
the app. The macOS installer prints the installed executable's version and retains
the previous app in a hidden `.Flowmux.app.previous.*` directory beside the app.
These backups can be removed after all sessions using them have exited.
Use `./install.sh --release --launch` for a macOS release build.

macOS ties privacy grants such as Documents access to the app's signature.
Ad-hoc signed local builds change signature on every build, so macOS asks again
after each install. Create a self-signed identity once and the installer uses it,
keeping grants across rebuilds (`FLOWMUX_MACOS_SIGN_IDENTITY` selects another):

```sh
d=$(mktemp -d)
/usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days 3650 \
  -subj "/CN=Flowmux Local Code Signing" -keyout "$d/key.pem" -out "$d/cert.pem" \
  -addext keyUsage=critical,digitalSignature -addext extendedKeyUsage=critical,codeSigning
/usr/bin/openssl pkcs12 -export -inkey "$d/key.pem" -in "$d/cert.pem" -out "$d/id.p12" -passout pass:flowmux
security import "$d/id.p12" -k ~/Library/Keychains/login.keychain-db -P flowmux -T /usr/bin/codesign
rm -rf "$d"
```

To enable agent hooks, run `flowmux fix` and restart agent sessions.
Codex users approve changed hooks in `/hooks`.

### Development checks

On Linux, the display-backed tests also need `xvfb` and a D-Bus session runner.
Install `dbus-x11`, `openssh-server`, `tmux`, and `python3-xlib` to run the
SSH and GUI integration checks used by CI. The SSH autofill check also uses
`gnome-keyring`, `python3-gi`, `gir1.2-atspi-2.0`, `at-spi2-core`, and
`python3-pil`; it starts a password-protected keyring on a private D-Bus session.
The browser cookie import check uses the same private GUI/keyring harness and
also needs `python3-cryptography` for synthetic encrypted browser cookies and
`gcr` for the OS unlock prompt. It includes the 120-second approval timeout.
Browser recording and its integration check need `ffmpeg` and `ffprobe` with
the H.264 encoder: `sudo apt install ffmpeg` on Ubuntu or `brew install ffmpeg`
on macOS. Other browser controls do not require these tools.

The Linux gate checks OpenSSH and tmux before building. For extracted packages,
set `SSH_FIXTURE_SSHD`, `SSH_FIXTURE_TMUX`, and, when needed,
`SSH_FIXTURE_LIBRARY_PATH` to absolute paths. Both the gate and standalone SSH
fixture use these values; the Flowmux tmux shim does not qualify as real tmux.

```bash
cargo build --release --workspace   # binaries under target/release/
cargo run -p flowmux                # debug GUI
cargo check --workspace             # type-check everything
python3 scripts/test-agent-unit.py --all  # headless tests isolated from agent ancestry
scripts/check-ubuntu-compat.sh      # Docker smoke check for 24.04 / 26.04
```

The headless runner requires a working systemd user manager on Linux. For the
complete platform checks, use the [CI gates below](#platform-scope). They supply
the display, accessibility and fatal-critical settings for GUI tests; macOS GTK
checks run on the main thread. See the [development guide](../CLAUDE.md) for
formatting, linting and implementation rules.

The Monaco editor bundle under `editor/flowmux-editor-web/dist` is committed,
so builds do not need Node.js. Only changes to the editor frontend need
Node.js 20+; rebuild with `scripts/build-editor-assets.sh` and commit the
updated `dist` directory and `package-lock.json` together.

### Platform scope

Release packaging provides Linux packages and an Apple Silicon macOS preview
DMG with a SHA-256 sidecar. The macOS app requires Homebrew runtime libraries
and is ad-hoc signed, not notarized; see the
[macOS package README](../packaging/macos/README.md) for installation and update
limitations. CI builds the workspace on macOS 15
with Homebrew `pkg-config`, `gtk4`, `libadwaita`, and `vte3`, and runs an
isolated main-thread GTK/WKWebView smoke test. It checks browser state,
native focus, dirty-editor close cancellation, and persistence failure/retry.

Run the same complete gate as CI locally:

```sh
bash scripts/test-ci.sh macos
```

On Ubuntu 24.04, install the dependencies
listed in `.github/actions/linux-test-deps/action.yml`, including the ThorVG
backend and WebKit AppArmor profile, then run:

```sh
aa-exec -p flowmux-webkit -- bash scripts/test-ci.sh linux
```

Both gates use the pinned repository Rust toolchain, private state/runtime
directories, and fatal GTK criticals. Logs and environment versions are in
`target/ci/{linux,macos}`.
Linux also writes per-suite durations and exit codes to `tests.jsonl` in that
directory, with `CI_TEST_START` / `CI_TEST_RESULT` markers in the job log.
Each Linux suite runs under a child subreaper, so detached GUI, PTY and service
processes are killed and reaped before the next suite, including after failure
or timeout. Per-suite phase receipts are under `target/ci/linux/tests/`.
`CARGO_TARGET_DIR` can relocate both build output and evidence. The Linux
gate includes workspace tests, doctests, and the existing functional GUI and
live SSH suites, without coverage instrumentation or percentage requirements.

CI runs the same gates as independent groups on separate instances, and a
failed group does not stop the others. On Linux one job builds the binaries for
the GUI groups `team-usage`, `team`, `agent-host`, `agent-session`, `browser`
and `terminal`, while `scripts` and `workspace` run beside it. macOS runs
`scripts`, `headless`, `app` and `native`. `Linux regression tests` and
`macOS build and native smoke` pass only when every group of their platform
does. A third argument selects one group locally, for example
`bash scripts/test-ci.sh linux regression agent-host`; without it every group
runs in order. macOS dependencies are listed in
`.github/actions/macos-test-deps/action.yml`.

PRs and main pushes run the regression suite. Weekly and manual Test runs add
the Linux idle/resource probe, macOS Office stress, and ignored headless stress
tests. Run `bash scripts/test-ci.sh linux extended` or
`bash scripts/test-ci.sh macos extended` locally for the platform stress probes.
Sanitizers run weekly or manually; license and release gates keep their existing
triggers. New commits cancel superseded Test runs on the same PR or branch.

The smoke executable owns temporary state/configuration and its own window;
it does not restart an installed Flowmux. A logged-in macOS desktop is
required. [`install-macos.sh`](../scripts/install-macos.sh) builds a local
application bundle. Use `./install.sh --release --bundle-only` on macOS to
build `target/macos-bundle/Flowmux.app` with the locked dependencies without
installing, launching, or refreshing agent wrappers. Package the bundle with
`bash scripts/package-macos.sh target/macos-bundle/Flowmux.app dist/Flowmux.dmg`.
The disk image contains the app and an Applications shortcut for drag-and-drop
installation; see the [macOS distribution notes](../packaging/macos/README.md)
for runtime prerequisites. The Release workflow creates this DMG only after
the macOS gate passes and publishes the release
only after both Linux and macOS builds succeed.
There is no native Windows build or installer in this tree.

## macOS memory after closing windows

Flowmux shares usage collection between a main window and its detached
windows. Separate processes keep their own collectors. GTK 4.24.2 on macOS
also retains the last tile array, opaque region and mouse tracking areas
when closing windows. This reproduces in a standalone GTK program.

The optional [GTK patch](../scripts/patches/gtk4-macos-window-lifetime.patch)
releases those allocations in the macOS backend. A regular Flowmux build
continues to use the installed GTK. To compare both builds without replacing
Homebrew libraries, start in the Flowmux repository with a clean GTK 4.24.2
source tree and its build dependencies:

```bash
src=/absolute/path/to/gtk-4.24.2
patch="$PWD/scripts/patches/gtk4-macos-window-lifetime.patch"
work=$(mktemp -d)
git -C "$src" apply --check "$patch"
cc -g -Wall -Wextra -Werror scripts/test-gtk-macos-window-lifetime.c \
  $(pkg-config --cflags --libs gtk4) -o "$work/probe"
meson setup "$work/build" "$src" --buildtype=release --prefix="$work/prefix" \
  -Dmacos-backend=true -Dx11-backend=false -Dvulkan=disabled \
  -Dintrospection=disabled -Dmedia-gstreamer=disabled -Dman-pages=false \
  -Dbuild-tests=false -Dbuild-examples=false -Dbuild-demos=false
for variant in original patched; do
  if [ "$variant" = patched ]; then git -C "$src" apply "$patch" || exit 1; fi
  ninja -C "$work/build" gtk/libgtk-4.1.dylib || exit 1
  for renderer in gl cairo; do
    log="$work/$variant-$renderer.log"
    status=0
    DYLD_LIBRARY_PATH="$work/build/gtk" DYLD_PRINT_LIBRARIES=1 \
      GSK_RENDERER="$renderer" MallocStackLogging=lite "$work/probe" \
      >"$log" 2>&1 || status=$?
    echo "$variant $renderer exit $status ($log)"
    grep -E 'libgtk-4.1.dylib$|Renderer |total leaked bytes' "$log"
  done
done
```

On a logged-in desktop the probe opens and closes 15 windows, keeps the
first window alive and checks allocation stacks with macOS `leaks`. Confirm
the library path and renderer in each log. Exit 1 indicates a matching
allocation stack, 0 means no match and 2 means the inspection was inconclusive.
Other system allocations can still appear in the report.

## GTK 4.14.5 icon-cache crash

GTK 4.14.5 can race an icon preload worker's final release against a cache
lookup. The result is `object_ref: assertion '!object_already_finalized'
failed` followed by a segmentation fault in `libgtk-4`. This is independent
of the Wayland surface workaround and does not require memory exhaustion.

Linux Flowmux now includes a process-local mitigation in the executable:
on GTK **4.14.5 only**, `GtkIconPaintable` preload tasks finish on the calling
thread instead of a worker. This covers GTK's internal `GtkImage` lookups as
well as application calls. Other GIO tasks still use workers, and other GTK
versions and macOS are unchanged. Cold icon decoding can briefly delay the UI;
the dependency patch below preserves asynchronous loading without that tradeoff.
The mitigation uses the public GTask ABI and exports `g_task_run_in_thread` from
the Linux executable so calls from GTK reach it. It needs no `LD_PRELOAD`, extra
runtime library, or system GTK replacement in installed/release binaries.

Rebuild/install Flowmux and reopen it after saving work to use the mitigation.
It cannot change an already running process. Verify an executable against stock
GTK 4.14.5 without touching active sessions:

```bash
python3 scripts/test-gtk-icon-preload-gui.py \
  --gui target/fast/flowmux --cli target/fast/flowmuxctl
```

The probe checks 10,000 cold preloads for worker-thread releases, then checks
workspace creation, pane splitting, terminal input and clean shutdown in a
private Xvfb with separate state/runtime directories. It fails against an
executable without the mitigation. This covers Flowmux's preload path; it does
not repair arbitrary cross-thread icon ownership in the GTK library itself.

[`gtk4-4.14.5-icon-cache-lifetime.patch`](../scripts/patches/gtk4-4.14.5-icon-cache-lifetime.patch)
fixes the GTK dependency: cache lookups acquire a strong reference through
`GWeakRef`, and remove expired entries before creating replacements. This
preserves asynchronous loading and the bounded recent-icon cache. It applies
to GTK 4.14.5, including Ubuntu's `4.14.5+ds-0ubuntu0.10` source package;
other versions need their own applicability and regression checks.

Rebuilding Flowmux or running `install.sh` includes the mitigation above, but
does not apply the dependency patch. Deploy that patch through a rebuilt GTK
distribution package, retaining its existing patches and build options. An already running
Flowmux keeps using its loaded GTK; save work and reopen it after installing
the fixed runtime. Do not replace a live process's library in place.

To verify the fix without installing a library, obtain the GTK source and
its build dependencies (Ubuntu: enable source repositories, then use
`apt source gtk4` and `sudo apt build-dep gtk4`). From the Flowmux repository:

```bash
flowmux_repo="$PWD"
gtk_source=/absolute/path/to/gtk4-4.14.5+ds
git -C "$gtk_source" apply --check "$flowmux_repo/scripts/patches/gtk4-4.14.5-icon-cache-lifetime.patch"
git -C "$gtk_source" apply "$flowmux_repo/scripts/patches/gtk4-4.14.5-icon-cache-lifetime.patch"
meson setup "$gtk_source/build-icon-fix" "$gtk_source" --buildtype=debugoptimized \
  -Dintrospection=disabled -Dbuild-demos=false -Dbuild-examples=false \
  -Dbuild-tests=false -Dbuild-testsuite=true -Dmedia-gstreamer=disabled \
  -Dprint-cups=disabled -Dvulkan=disabled
ninja -C "$gtk_source/build-icon-fix" -j2 gtk/libgtk-4.so.1.1400.5 testsuite/gtk/icontheme
cc -g -Wall -Wextra -Werror "$flowmux_repo/scripts/test-gtk-icon-cache.c" \
  $(pkg-config --cflags --libs gtk4) -o "$gtk_source/build-icon-fix/icon-cache-regression"
GIO_USE_VFS=local LD_LIBRARY_PATH="$gtk_source/build-icon-fix/gtk" \
  timeout 60 xvfb-run -a dbus-run-session -- "$gtk_source/build-icon-fix/icon-cache-regression"
xvfb-run -a dbus-run-session -- meson test -C "$gtk_source/build-icon-fix" \
  --no-rebuild --print-errorlogs icontheme
```

This reduced-feature build is for diagnosis, not a replacement for the
distribution package. The regression pauses an icon at finalization, checks
that the next lookup returns a live replacement which survives the old
finalizer, verifies small-icon cache cleanup, and exercises 100,000 async
preloads. It intentionally fails against affected unpatched GTK, so it is
not part of the regular CI gate that uses distribution libraries.

## Optional runtime dependencies

### ThorVG (image viewer)

The image viewer loads ThorVG with `dlopen` at runtime. flowmux builds and
runs without it; the viewer shows a "ThorVG is unavailable" message until a
build with the C API and image loaders is present. The helper script builds
the version used by the bindings (needs `meson` and `ninja-build`):

```bash
sudo scripts/install-thorvg.sh                 # ThorVG v1.0.6 → /usr/local
PREFIX=$HOME/.local scripts/install-thorvg.sh  # no sudo
```

The v1.0.6 helper applies a JerryScript enum-range fix needed by Lottie
expressions when built as C++. Existing source installations need to rerun the
helper to receive it; the compatibility probe checks the API and loaders, not
this patch. System packages need an equivalent upstream or distribution fix.
Native regression checks are available with
`bash scripts/test-thorvg-sanitizers.sh` (Clang 18, Meson, Ninja and pkg-config).

Raster previews have a 64 MiB decoding budget. Images exceeding it show an error
and can be opened in the default application explicitly. The limit applies to
decoded pixels and decoder buffers, not the compressed file size.

Restart flowmux afterwards. Other builds must expose the compatible ThorVG
C API and loaders; a package name alone does not establish compatibility.

On macOS, the installer checks compatibility and offers to build ThorVG with a
`Y/n` prompt. Accept to enable images and Lottie (`.json`/`.lottie`); decline to
install Flowmux without the viewer. The library goes in `~/.local/lib`.
Ordinary JSON files still open in the editor.

### GStreamer (Linux browser media)

WebKitGTK plays media through GStreamer. Without these plugins pages still
load, but video sites may stall or miss subtitles:

```bash
sudo apt install gstreamer1.0-plugins-good gstreamer1.0-plugins-bad \
  gstreamer1.0-plugins-ugly gstreamer1.0-libav
```

## Verify & repair

flowmux checks agent hooks, agent SKILL files, the browser data dir,
host-browser profile detection, and the daemon socket. Detection of a
host profile does not mean its session can be imported. Use the browser tab's
**Import cookies for this site** button to select a profile and approve access;
see [login import](browser-workflow.md#import-an-existing-login) for supported
formats and limitations. The CLI import command remains unsupported.

```bash
flowmux doctor   # read-only audit; non-zero exit if anything needs fixing
flowmux fix      # install / refresh what doctor flagged
flowmux hooks refresh-shims  # update only wrappers already managed by Flowmux
```

`doctor` and `fix` accept `--json`. `fix` is idempotent: hook entries without a flowmux
marker are preserved, and flowmux-managed SKILL copies are re-synced to the
version embedded in the binary after backing up differing content. Symlinked
skills remain user-managed. See [skill management](agent-skills.md) for target
paths, skill-only installation/removal, backups, and agent activation controls.
Reload hook configuration at a convenient session boundary; do not interrupt
active agent sessions just to apply an update.

The Linux/macOS source installers refresh existing Flowmux agent wrappers,
including legacy wrappers under `~/.local/bin`, without installing missing
integrations or changing provider hooks/settings. Binary-only updates can run
`flowmux hooks refresh-shims` explicitly. Changes apply to new agent processes;
a new chat inside an existing Codex TUI still uses that TUI's connection.

Codex asks you to approve changed user hooks in `/hooks`; flowmux does not
bypass that. Codex configurations with `allow_managed_hooks_only = true`
cannot load these hooks, and `doctor` reports that policy.

### Troubleshooting

Each GUI/daemon has a regular socket (64 connections) and a companion
`<socket>.ctl` endpoint (16 connections) reserved for native agent hooks,
notifications and status reads. The CLI selects the companion automatically;
older clients can still use the regular socket. Browser operations stay on the
regular socket so long browser waits cannot exhaust the hook reserve. Each
connection processes one request at a time. Custom socket paths too long for
the companion endpoint retain regular admission only. Excess connections are
closed; idle/incomplete reads and blocked writes expire after 30 seconds.

At most 32 regular mutations enter the handler concurrently. Further mutations
receive `busy` with “request not started”; they are not queued and cannot take
effect later. Admission is the handler boundary, not a claim that a queued GUI
command has run. Once admitted, changes may wait for I/O or confirmation and
are never cancelled by server deadlines or client disconnects. Hooks and status
reads can still reach GTK while a layout change waits for confirmation.

Read-only queries have a 10-second response budget. Browser waits retain the
requested duration plus 10 seconds. Mutations include raw JavaScript and
screenshot file writes. A lost connection does not prove a mutation failed;
inspect its result before retrying. The client never automatically replays a
sent request. It falls back to an older server's regular socket only when the
companion is unavailable before transmission. Persistent clients must reconnect
after their idle connection closes.

WebKitGTK's web-process sandbox is enabled by default. If opening a browser
or editor fails with a `bwrap` / `uid map` permission error on Ubuntu, check
the AppArmor audit log and allow user namespaces for the installed flowmux
executable through an application-specific profile. See Ubuntu's
[AppArmor documentation](https://documentation.ubuntu.com/security/security-features/privilege-restriction/apparmor/#apparmor-unprivileged-user-namespace-restrictions).
Do not disable AppArmor or user-namespace restrictions system-wide.

The `.deb` package installs and loads the profile. `install.sh` offers to
install it when the host restricts unprivileged namespaces, preserving any
existing administrator policy. For a manual source install on Ubuntu 24.04+,
install the supplied profile and restart flowmux:

```bash
sudo install -m 0644 packaging/apparmor/flowmux-webkit /etc/apparmor.d/flowmux-webkit
sudo apparmor_parser -r /etc/apparmor.d/flowmux-webkit
```

Release tarballs include the same file as `flowmux-webkit.apparmor`.

The profile covers `flowmux` and `flowmux-md-viewer` in `/usr/bin`,
`/usr/local/bin`, and `/home/*/.local/bin` or `/home/*/.cargo/bin`. For a
development binary or a custom install path, launch it explicitly in the profile:

```bash
aa-exec -p flowmux-webkit -- ./target/debug/flowmux
```

This permits namespace creation for that application while retaining WebKit's
web-process sandbox. Linux CI uses the same profile for its test process and
checks the running web process's PID namespace and seccomp filter.

For a temporary compatibility diagnosis only, WebKitGTK supports an explicit
per-launch opt-out:

```bash
WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1 flowmux
```

This removes WebKitGTK's web-process isolation for that launch, including the
embedded editor. Use only trusted content, and remove the override after
resolving the host policy. flowmux never enables this override automatically.
This setting does not control macOS WKWebView.

- `FLOWMUX_LOG=debug` (or any `tracing` filter) raises console log verbosity.
- Daily log files and crash reports are written to `logs/` and `crash/` inside
  the [state directory](configuration.md): `~/.local/state/flowmux` on Linux or
  `~/Library/Application Support/flowmux` on macOS by default.
