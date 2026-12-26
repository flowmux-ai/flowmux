<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Flowmux on macOS

Apple Silicon build, tested on macOS 15.

## Install or update

Quit Flowmux and drag **Flowmux.app** from the disk image into **Applications**.
**Keep running** only hides the windows, so choose **Quit** or **Stop agents**.
The app includes its runtime. macOS may request permissions again after replacement.

The website installer and source builds use the `Applications` folder in your
home folder. To update such a copy from a disk image, drag the app there instead.
Two copies share one profile, and the CLI links keep opening the older one.

Check **Options → Update** and follow the [update and recovery guide](https://github.com/flowmux-ai/flowmux/blob/main/docs/setup.md#update-or-roll-back-electron).
[Build from source](https://github.com/flowmux-ai/flowmux/blob/main/docs/setup.md#build-from-source) with `./install.sh`
to install into `~/Applications` with CLI links in `~/.local/bin`.

Markdown files open in an editor tab with Markdown Preview. Use **Open With →
Flowmux** in Finder, or run `flowmux` with no arguments to open the app.

Allow notifications when macOS asks. Notification Center opens the originating
pane, and the Dock badge follows the unread count. Permission can be changed in
System Settings → Notifications.

For Selenium automation, start
`FLOWMUX_WEBDRIVER_SERVER=127.0.0.1:4444 /Applications/Flowmux.app/Contents/MacOS/FlowmuxDesktop`.
See [browser automation](https://github.com/flowmux-ai/flowmux/blob/main/docs/webkit-automation.md) for supported commands.

## Agent setup

Run this in a Flowmux terminal tab, then restart your agents:

```sh
flowmux fix
```

For a manual install without CLI links, use
`/Applications/Flowmux.app/Contents/MacOS/flowmuxctl fix`.
Codex users approve changed hooks in `/hooks`.

To remove Flowmux, run `flowmux hooks uninstall` so agents stop calling it, then
quit it and move the app to Trash. Remove the `flowmux`, `flowmuxctl`,
`flowmux-daemon` and `flowmux-md-viewer` links in `~/.local/bin` if installed.
Your profile stays in `~/Library/Application Support/flowmux-desktop`.

Builds without Developer ID credentials use ad hoc signing. Gatekeeper may
block them. Check the release notes for signing and notarization status. Intel Macs and older macOS releases are not validated.
