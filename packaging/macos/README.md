<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Flowmux on macOS

Apple Silicon build, tested on macOS 15.

## Install or update

Drag **Flowmux.app → Applications** from the disk image. The app is
self-contained; no Homebrew libraries are needed. An earlier Flowmux.app
replaced by this one keeps its Dock position and privacy permissions.

An installed app checks for updates in **Options → Update**. Running windows
keep their current version and the next launch uses the new release.
[Build from source](../../docs/setup.md#build-from-source) with `./install.sh`
to install into `~/Applications` with CLI links in `~/.local/bin`.

Markdown files open in an editor tab with Markdown Preview. Use **Open With →
Flowmux** in Finder, or run `flowmux` with no arguments to open the app.

Allow notifications when macOS asks. Notification Center opens the originating
pane, and the Dock badge follows the unread count. Permission can be changed in
System Settings → Notifications.

For Selenium automation, start
`FLOWMUX_WEBDRIVER_SERVER=127.0.0.1:4444 /Applications/Flowmux.app/Contents/MacOS/FlowmuxDesktop`.
See [browser automation](../../docs/webkit-automation.md) for supported commands.

## Agent setup

Run this in a Flowmux terminal tab, then restart your agents:

```sh
flowmux fix
```

For a manual install without CLI links, use
`/Applications/Flowmux.app/Contents/MacOS/flowmuxctl fix`.
Codex users approve changed hooks in `/hooks`.

To remove Flowmux, quit it and move the app to Trash; remove the
`~/.local/bin/flowmux`, `~/.local/bin/flowmuxctl` and
`~/.local/bin/flowmux-daemon` links if installed. Your profile stays in
`~/Library/Application Support/flowmux-desktop`.

The build is ad-hoc signed and not notarized, so Gatekeeper may block the first
launch. Intel Macs and older macOS releases are not validated.
