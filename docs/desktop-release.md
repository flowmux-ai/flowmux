<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Desktop release checklist

Pull requests that change packaging build and launch the Linux and Windows
packages in [Packages](../.github/workflows/packages.yml). The
[release workflow](../.github/workflows/release.yml) runs it for a tag together
with [macOS](../.github/workflows/macos.yml), signs the results and publishes
them. To rehearse it on a branch, run it with `build_only` and the branch name
as the tag.

macOS runners are scarce, so only the release workflow uses one. Other changes
get a Clippy pass over the macOS code on Linux. The macOS tests, native UI
scenarios and disk image first run in a rehearsal or at the tag. A rehearsal
includes macOS only while its workspace version has no published release, so
rehearse the branch with the version bump before merging it. The merged bump
creates the tag. If GitHub cannot assign a macOS runner, restart that job with
`gh run rerun RUN_ID --failed`.

Check the workspace and desktop versions before merging a bump. Only run the
publishing workflow on a reviewed release tag. Do not add signing credentials to
a PR or to the repository.

See the [GTK and Electron memory comparison](desktop-memory.md) for packaged
app measurements, including per-tab costs and memory after closing tabs.

## Functional checks

Publication depends on Desktop regression on Linux and Windows, the macOS job,
the GTK upgrade checks and the license audit for the release tag. Record the commit and
the [scenarios exercised](../apps/desktop/QA.ko.md) on each candidate. Keep
real device input, provider and installer results separate from simulated
events and fixture responses. Recheck the changed behavior on the installed
package, including custom shortcuts and wheel input when input handling changes.
List unresolved failures, skips and manual checks before approving the tag.

## Release configuration

Use Actions variables for public values and Actions secrets for credentials.

| Purpose | Variables | Secrets |
|---|---|---|
| Verified update and rollback | `FLOWMUX_UPDATE_PUBLIC_KEY` (Ed25519 public PEM contents) | `FLOWMUX_UPDATE_PRIVATE_KEY` (matching PKCS#8 PEM) |
| Windows Authenticode | None | `FLOWMUX_WINDOWS_PFX` (base64), `FLOWMUX_WINDOWS_PFX_PASSWORD` |
| Developer ID | `FLOWMUX_MAC_SIGN_IDENTITY` (full Developer ID Application name) | `FLOWMUX_MAC_P12` (base64), `FLOWMUX_MAC_P12_PASSWORD` |
| Apple notarization | `FLOWMUX_NOTARY_ID`, `FLOWMUX_NOTARY_ISSUER` | `FLOWMUX_NOTARY_KEY` (contents of the .p8 file) |

Configure Developer ID and notarization together. Without production credentials,
Windows builds are unsigned and macOS builds use ad hoc signatures. Without the
update key pair users install manually from Releases. Pin the public key in
the **first** build that should receive verified updates. Clients containing
an older key need a trusted transition build before switching signing keys.
Source installs on Linux and macOS embed the public key written in
`apps/desktop/tools/package.mjs`. Change it together with the variable.

After native signing and stapling, publish these filenames with adjacent
`.sha256` and, when configured, binary `.sig` files. Substitute the numeric
version without a leading v.

- `flowmux-desktop_VERSION_amd64.deb` and `flowmux-desktop_VERSION_arm64.deb`
- `flowmux-desktop_VERSION_amd64.exe` and its copy `Flowmux-Setup-x64.exe`, which the
  website links through `releases/latest/download/`
- `flowmux-VERSION-aarch64-apple-darwin.dmg`

Keep the portable ZIP and legacy upgrade assets available. A disposable-key
test checks the installer digests and signatures in each package build. It cannot
establish the publisher identity or verify production credentials.

## Before switching the download site

1. Test a clean install and a repeat install on each target. Confirm the app
   icon, CLI version, default shell and profile location. On Windows check
   the publisher of the installed executable and the setup file. On macOS
   check Gatekeeper acceptance and the stapled ticket on the distributed DMG.
2. Test the [GTK upgrade paths](setup.md#upgrade-from-gtk) with offline backups,
   including **Not now**, import, export, and reopening with the old profile.
3. Test two consecutively signed versions. Verify update and rollback with
   matching signatures, reject tampered or renamed files, then open the
   matching profile copy. Check that a failed install leaves it usable.
4. On each native desktop, check input composition, notification permissions,
   clicking a notification, login return and a harmless provider approval
   in a test account. Confirm both exit choices after restarting the host.
5. Verify the actual stable release and run
   `gh api repos/flowmux-ai/flowmux/releases/latest | python3 test-desktop.py --live`
   in the website checkout before merging the companion site PR. Check the
   public download links and installer again after deployment.
