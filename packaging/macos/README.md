<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Flowmux on macOS

Apple Silicon build, tested on macOS 15.

## Install or update

Quit Flowmux and drag **Flowmux.app** from the disk image into **Applications**.
The app includes its runtime. macOS may request permissions again after replacement.

Check **Options → Update** and follow the [update and recovery guide](../../docs/setup.md#update-or-roll-back-electron).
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

Builds without Developer ID credentials use ad hoc signing. Gatekeeper may
block them. Check the release notes for signing and notarization status. Intel Macs and older macOS releases are not validated.
