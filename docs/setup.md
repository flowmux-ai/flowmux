<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Setup and troubleshooting

## Install

[Download a stable Flowmux release](https://github.com/flowmux-ai/flowmux/releases/latest).
Electron packages start at 0.17.0. The website installers follow the latest
published release, so check the release number before upgrading.

| Platform | Package | Start Flowmux |
|---|---|---|
| Windows x64 | Run `irm https://flowmux.org/install.ps1 \| iex` in PowerShell, run the setup EXE for your account, or extract the full portable ZIP to a new folder | Start menu or `Flowmux.exe` |
| Ubuntu 22.04+ amd64 or arm64 | Install the matching `.deb` using `sudo apt install ./FILENAME.deb` | Open Flowmux or run `flowmux` |
| macOS Apple Silicon | Drag Flowmux.app from the DMG into Applications | Open Flowmux.app |

The Linux amd64 release includes two names for the same Debian package to support
the existing website installer. Install only one. See the [macOS guide](../packaging/macos/README.md)
for signing details. To verify downloads, compare the SHA-256 digest of the file
with its adjacent `.sha256` file.

### Windows

None of the three ways needs administrator rights.

| Way | Installs to | Updates |
|---|---|---|
| `irm https://flowmux.org/install.ps1 \| iex` | `%LOCALAPPDATA%\Programs\Flowmux` | Run the command again, or use **Options → Update** |
| `Flowmux-Setup-x64.exe` | `%LOCALAPPDATA%\Programs\Flowmux`, or the folder you choose | Run the newer setup, or use **Options → Update** |
| Portable `flowmux-desktop_VERSION_amd64.zip` | Any new folder. Extract the whole ZIP | Extract the newer ZIP to a new folder |

The PowerShell command works in Windows PowerShell 5.1 and PowerShell 7. It downloads
the setup from the latest release, checks its SHA-256 digest and runs it. A release
without a setup EXE installs the portable ZIP instead. It then offers Git, GitHub CLI
and the `claude`, `codex` and `agy` commands. Set these variables before running it:

| Variable | Effect |
|---|---|
| `FLOWMUX_INSTALL_VERSION` | Install this release, for example `0.17.0` |
| `FLOWMUX_INSTALL_DIR` | Folder for a first installation |
| `FLOWMUX_INSTALL_PACKAGE=zip` | Install the portable copy, which has no uninstaller |
| `FLOWMUX_INSTALL_YES=1` | Install the optional tools without asking |
| `FLOWMUX_INSTALL_TOOLS=0` | Skip the optional tools |

For example, `$env:FLOWMUX_INSTALL_TOOLS = '0'; irm https://flowmux.org/install.ps1 | iex`.

- **Flowmux is running:** setup stops without changing anything, also when Flowmux is
  hidden after **Keep running**. Open Flowmux, quit it with **Stop agents** and try again.
- **SmartScreen warning:** a release without a publisher signature can show
  **Windows protected your PC**. Compare the checksum, then choose **More info → Run anyway**:

  ```powershell
  (Get-FileHash .\Flowmux-Setup-x64.exe).Hash
  ```

  Setup from the PowerShell command reports a missing signature and stops if a signature is invalid.
- **Remove Flowmux:** quit it, then uninstall **Flowmux** in Windows **Installed apps**.
  For a portable copy, delete its folder and any Start menu shortcut. Your settings and
  history stay in `%APPDATA%\flowmux-desktop` until you delete that folder.

## Upgrade from GTK

Save work and finish active tasks first. Keep a backup of the GTK configuration
and state directories listed in [Configuration](configuration.md).

- The GTK macOS bundle updater verifies the Apple Silicon DMG, then replaces the
  bundle contents. Quit all old instances and launch Flowmux again.
- The GTK Linux x86_64 local updater downloads the release tarball and its
  checksum. Its three launchers include a compressed copy of the desktop.
  On the next launch it extracts once under the user's data directory.
  Ubuntu 24.04 and later do not let this copy start. Run
  `curl -fsSL https://flowmux.org/install.sh | sh` to replace it with the Debian package.
  Keep the Chromium sandbox enabled.
- The GTK Debian package's Update action opens the release page. Install the
  matching new `.deb` with apt, quit GTK and reopen Flowmux. The package name
  remains `flowmux`. A running GTK binary cannot authorize package replacement.
- For other source installations, follow the source build below. If the old
  launcher still appears, check `type -a flowmux` for another installation.

On first launch, review the import report before accepting. You can retry in
**Options → General → GTK migration**. Flowmux copies supported layout, paths,
settings and history into a separate profile. The original files stay in place.
Running processes, approvals and browser logins do not transfer. Reconnect to
SSH hosts and sign in again where needed.

Choose **Not now** to start with desktop defaults. The first-launch import can
copy local preferences, excluding automatic chat approval. Selecting a saved
snapshot later does not load its executable settings.

## Backup and recovery

1. Save unsaved work, stop jobs and quit all instances. Copy the full GTK
   configuration, state and data directories in [Configuration](configuration.md)
   to a private location. Include SQLite sidecars, attachments and editor recovery files.
2. Keep a separate copy of the **entire** Electron profile before each upgrade.
   By default this is `~/.config/flowmux-desktop` on Linux,
   `~/Library/Application Support/flowmux-desktop` on macOS or
   `%APPDATA%\flowmux-desktop` on Windows. Respect `FLOWMUX_DESKTOP_PROFILE`
   if set. These files can contain private prompts, terminal output and URLs.
3. An imported profile includes `gtk-backup/state.json`, an untrimmed copy of
   the source layout and saved terminal output. Live history is limited to
   256 KiB per tab and 8 MiB total. Keep the full backup for the chat database,
   attachments, settings and files outside that snapshot.
4. For a dry run, use the app executable with
   `--check-gtk-import STATE_JSON NEW_PROFILE` on an offline copy. To take
   supported desktop changes back to GTK, use
   `--export-gtk OFFLINE_DESKTOP_PROFILE NEW_DIRECTORY`. Test the result in
   a separate GTK state directory. See [migration limits](../apps/desktop/README.md#reconnect-and-import).

## Update or roll back Electron

Choose **Update** on the notice in the side panel or use **Options → Update**.
A build with a pinned release key downloads the matching package and verifies its
signature first:

- **Windows setup:** Flowmux asks to quit, installs the update and reopens.
  **Cancel** or **Keep running** postpones it to the next full quit.
- **Windows portable:** opens the setup EXE, which installs a separate copy.
- **macOS:** prepares the new app beside the old one. The open version keeps running
  until you quit. The next launch uses the new one.
- **Ubuntu, Debian package:** asks for an administrator password and installs the
  package. Quit and reopen Flowmux to use it.
- **Ubuntu, copy in your data directory:** installs the release in place. This covers
  `./install.sh` and copies from the GTK updater. The open version keeps running until
  you choose **Quit** or **Stop agents**. The next launch uses the new one.
- **Built from source on macOS or Ubuntu:** also offers **Build and install from source…**.
  **Update** asks before the signed release replaces your build.

If Flowmux cannot install the package itself, it opens the DMG or the system
installer instead. This happens when macOS or a missing polkit agent does not allow
it. Other copies open the release page. For rollback, keep the older
installer and signature together with their original names. Without a key or a
matching signed download, open the release page and install manually. Check the
publisher and the checksum before installing. A checksum alone cannot establish
who published a package.

When you install by hand, save work and quit Flowmux first. Use the same package
type as the original installation.
On macOS replace the app in the folder that holds it now, `/Applications` or
`~/Applications`. On Ubuntu use apt with the
desired local package and review any downgrade prompt. If necessary, remove the
current app first using Windows **Installed apps**, Finder or `sudo apt remove flowmux`.
Keep profile backups separate from the application. Reopen the desired version
with a **copy** of its matching backup via `FLOWMUX_DESKTOP_PROFILE` before you
replace any profile. A package downgrade cannot undo data changes.

### Update from 0.17.0 or 0.17.1

The notice in these versions only opens the release page. Run the install command once.
It replaces the version you have and keeps your settings and history. Later updates then
work as listed above.

On macOS and Ubuntu, run this, then quit and reopen Flowmux:

```sh
curl -fsSL https://flowmux.org/install.sh | sh
```

On Windows, quit Flowmux with **Stop agents**, then run this in PowerShell:

```powershell
irm https://flowmux.org/install.ps1 | iex
```

- **macOS:** the command replaces `Flowmux.app` in `~/Applications`, or in `/Applications`
  if that is the only copy.
- **Ubuntu:** the command installs the Debian package. Copies in your home directory from
  `./install.sh` or the GTK updater become links to it. To keep using a source build,
  update your checkout and run `./install.sh` instead.
- **Windows portable ZIP:** the command installs Flowmux for your account. Delete the old
  folder afterwards.

Do not unpack the release tarball by hand. Ubuntu 24.04 and later stop an app in the
home directory from using the Chromium sandbox without an AppArmor profile, so Flowmux
does not start. `./install.sh` and the Debian package install that profile.

## Terminal lifecycle

**Stop agents** ends local terminal sessions across all windows. The next launch
restores the layout and directories with fresh shells. **Keep running** hides
the desktop and keeps the existing processes. Reopening reconnects to them.
If the host was lost, Flowmux can resume a kept agent with a verified session ID,
matching provider store and working directory. You can disable this fallback
in **Options → General**. Unverified sessions return to a shell. Independently
managed Agent Host jobs have their own lifecycle.

A crashed local shell closes its tab. The last shell gets one recovery attempt.
If that shell fails too, correct the default shell and open a new tab.
SSH failures retain connection diagnostics and the reconnect action.

## Build from source

Use a Git checkout, the Rust toolchain pinned in `rust-toolchain.toml` and Node 24.
For Ubuntu or macOS run these commands from the repository root.

```sh
./install.sh --check
./install.sh
```

macOS installs `~/Applications/Flowmux.app` and links the CLI into `~/.local/bin`.
You can run the script while Flowmux is open. The new build starts after you
choose **Quit** or **Stop agents** and reopen the app. Until then the previous
app stays in a hidden `.Flowmux.app.previous.*` folder next to it. The next
install removes that folder when nothing uses it.

macOS ties privacy grants such as Documents access to the app's signature, and
the default ad hoc signature changes with every build. To keep the grants across
rebuilds, create a self-signed identity once. The installer finds it by name:

```sh
d=$(mktemp -d)
/usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days 3650 \
  -subj "/CN=Flowmux Local Code Signing" -keyout "$d/key.pem" -out "$d/cert.pem" \
  -addext keyUsage=critical,digitalSignature -addext extendedKeyUsage=critical,codeSigning
/usr/bin/openssl pkcs12 -export -inkey "$d/key.pem" -in "$d/cert.pem" -out "$d/id.p12" -passout pass:flowmux
security import "$d/id.p12" -k ~/Library/Keychains/login.keychain-db -P flowmux -T /usr/bin/codesign
rm -rf "$d"
```

On Windows x64, run the following from the repository root. You can use a terminal inside Flowmux.

```bat
install.cmd --check
install.cmd
```

`--check` only lists missing build tools and agent commands. Without it, the script
asks once and then installs the missing build tools. Use `install.cmd --yes` to
answer yes to every question, including the agent questions below.

| Tool | Installed as |
|---|---|
| Visual Studio 2022 Build Tools with C++ and the Windows SDK | System-wide, after administrator approval. Needs several GB |
| Rust toolchain pinned in `rust-toolchain.toml` | rustup for your account, added to your `PATH` |
| Node.js 24 x64 and Git | Private copies in `%LOCALAPPDATA%\flowmux-build`, used only by this script |

Tools that are already installed are reused. The script verifies the downloads by
SHA-256, or by Microsoft's signature for the Build Tools. To remove the private copies,
delete the `flowmux-build` folder.

Next, the script checks that a new terminal can run `claude`, `codex` and `agy`.
For each command that is not ready, it asks whether to:

- add the folder to your user `PATH` if the CLI is already installed, or
- run the official installer for [Claude Code](https://claude.ai/install.ps1),
  [Codex](https://chatgpt.com/codex/install.ps1) or
  [Antigravity CLI](https://antigravity.google/cli/install.ps1) and add it to your user `PATH`.

Press Enter to skip a command. These CLIs are optional, so a failed agent installation
does not stop the Flowmux installation. Open a new terminal to use the new commands.
If Flowmux is running, fully quit and reopen it.

The script then builds the release host, CLI and Electron app for your account.
The build needs no signing certificate or administrator rights. Open Flowmux from
the Start menu after installation. Run the same command again to update your local build.

The first build downloads Electron from GitHub and ConPTY from NuGet.
If your network requires a proxy, set `HTTPS_PROXY` and, if needed, `NO_PROXY`
before running `install.cmd` with Node 24.5 or later. The build retries transient
download failures up to three total attempts. For restricted networks, use
`ELECTRON_MIRROR` for an internal Electron release mirror or set
`FLOWMUX_CONPTY_NUPKG` to the [pinned ConPTY archive](../apps/desktop/README.md#run-locally).

Windows packaging retries a blocked rename up to six times in a private staging
folder. If `EPERM` (`-4048`) persists, check the source and destination in the
error. For a restricted temporary folder, set both `TEMP` and `TMP` to an
existing writable local folder in the same Command Prompt and rerun `install.cmd`.

The default folder is `%LOCALAPPDATA%\Programs\Flowmux`. If its binaries are
in use, the script installs directly into `%LOCALAPPDATA%\Programs\Flowmux-Next`
and updates the Start menu shortcut. Your current session keeps running the
previous build. When ready, fully quit Flowmux and reopen it from the Start menu.
An older pinned shortcut may still point to the previous copy.

Inno Setup 6 is optional. The script uses its per-user installer when `ISCC.exe`
is available and the default folder is free. Direct installs have no uninstaller.
To remove Flowmux, quit the app, uninstall any entry in Windows **Installed apps**,
then remove remaining direct copies and the Start menu shortcut.

For a portable build, use the [desktop build instructions](../apps/desktop/README.md#build-a-standalone-preview).
Keep the application, host, CLI, ConPTY binaries and resources together.
For an isolated test, set `FLOWMUX_DESKTOP_PROFILE` to an empty private directory.

### Development checks

```sh
cargo fmt --all -- --check
bash scripts/test-ci.sh linux
# On macOS use bash scripts/test-ci.sh macos
```

The gate builds and tests the workspace, then runs the UI scenarios that depend
on the operating system. Add `extended` to run every scenario. CI uses the same
lists from `apps/desktop/test/scenarios.sh`: Linux and Windows run all of them.
macOS runs the native ones in one job with the disk image, only for a release.
The Linux gate also runs Clippy on the macOS code. It adds the
`aarch64-apple-darwin` Rust target and does not need a Mac.
On Linux, install Xvfb, xauth, Chromium runtime libraries,
pkg-config, libdbus-1-dev and tmux. For editor changes run
`bash scripts/build-editor-assets.sh` and commit the regenerated files.

## Verify & repair

Run `flowmux doctor` to inspect integrations and `flowmux fix` to repair them.
When troubleshooting, start the app first and check `flowmux tree` in a pane.
