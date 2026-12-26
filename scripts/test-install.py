#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Check installer OS routing without building or changing host packages."""
import errno
import os
import plistlib
import pty
import select
import time
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest

REPO = Path(__file__).resolve().parents[1]


class InstallerTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="flowmux-install-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.source = self.root / "source with spaces"
        (self.source / "scripts").mkdir(parents=True)
        shutil.copy2(REPO / "install.sh", self.source / "install.sh")
        (self.source / "Cargo.toml").write_text('rust-version = "1.93"\n')
        (self.source / "scripts/install-macos.sh").write_text(
            'printf "%s\\n" "$@" > "$MACOS_ARGS"\nexit 37\n'
        )
        stubs = self.root / "bin"
        stubs.mkdir()
        for name in ["uname", "dpkg", "dpkg-query", "apt-get", "rustc", "cargo", "node", "npm"]:
            stub = stubs / name
            stub.write_text(f"#!{sys.executable}\n" + '''import os, pathlib, sys
name = pathlib.Path(sys.argv[0]).name
with open(os.environ["CALLS"], "a") as log:
    log.write(name + "\\n")
if name == "uname": print(os.environ["TEST_OS"])
elif name == "dpkg-query": print("install ok installed")
elif name in ("rustc", "cargo"): print(name + " 1.99.0")
elif name == "node": print("24")
elif name == "npm": print("11.0.0")
elif name == "dpkg": sys.exit(1)  # Not an Ubuntu release below 24.04.
else: sys.exit(99)  # --check must never install packages.
''')
            stub.chmod(0o755)
        self.env = dict(os.environ, HOME=str(self.root / "home"),
                        PATH=f"{stubs}:/usr/bin:/bin",
                        MACOS_ARGS=str(self.root / "macos-args"),
                        CALLS=str(self.root / "calls"))

    def run_installer(self, system, *args):
        return subprocess.run(["/bin/bash", str(self.source / "install.sh"), *args],
                              env=dict(self.env, TEST_OS=system), cwd=self.root,
                              text=True, capture_output=True, timeout=10)

    def test_macos_forwards_arguments_and_exit_status(self):
        for args in [[], ["--check"], ["--release", "--app-dir", "/tmp/My Apps",
                                     "--bin-dir", "/tmp/My Bin", "--launch"]]:
            with self.subTest(args=args):
                result = self.run_installer("Darwin", *args)
                self.assertEqual(result.returncode, 37, result.stderr)
                self.assertEqual((self.root / "macos-args").read_text(),
                                 "\n".join(args) + "\n")
        self.assertEqual(set((self.root / "calls").read_text().splitlines()), {"uname"})

    def test_linux_keeps_prerequisite_check(self):
        result = self.run_installer("Linux", "--check", "--yes")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("prerequisites OK", result.stdout)
        calls = (self.root / "calls").read_text().splitlines()
        self.assertIn("dpkg-query", calls)
        self.assertIn("cargo", calls)
        self.assertIn("node", calls)
        self.assertNotIn("apt-get", calls)
        self.assertFalse((self.root / "macos-args").exists())

    def test_unsupported_os_stops_before_installation(self):
        result = self.run_installer("FreeBSD", "--check")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("unsupported", result.stderr)
        self.assertEqual((self.root / "calls").read_text().splitlines(), ["uname"])
        self.assertFalse((self.root / "macos-args").exists())

    def test_workspace_members_are_explicit_so_orphan_crate_dirs_never_break_builds(self):
        manifest = tomllib.loads((REPO / "Cargo.toml").read_text())
        members = manifest["workspace"]["members"]
        self.assertNotIn("crates/*", members)
        self.assertNotIn("crates/flowmux", members)
        expected = sorted(
            f"crates/{path.parent.name}"
            for path in (REPO / "crates").glob("*/Cargo.toml")
        )
        self.assertEqual(sorted(members), expected)

    def test_linux_accepts_ubuntu_2204_package_names(self):
        stubs = self.root / "bin"
        (stubs / "dpkg-query").write_text(f"#!{sys.executable}\n" + '''import os, sys
pkg = sys.argv[-1]
if pkg in ("libgtk-3-0t64", "libasound2t64"):
    sys.exit(1)
if os.environ.get("MISSING_GTK3") and pkg == "libgtk-3-0":
    sys.exit(1)
print("install ok installed")
''')
        (stubs / "dpkg-query").chmod(0o755)
        (stubs / "apt-cache").write_text(f"#!{sys.executable}\n" + '''import sys
pkg = sys.argv[-1]
sys.exit(0 if pkg == "libgtk-3-0" else 1)
''')
        (stubs / "apt-cache").chmod(0o755)
        result = self.run_installer("Linux", "--check")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("prerequisites OK", result.stdout)
        env = dict(self.env, TEST_OS="Linux", MISSING_GTK3="1")
        missing = subprocess.run(
            ["/bin/bash", str(self.source / "install.sh"), "--check"],
            env=env, cwd=self.root, text=True, capture_output=True, timeout=10,
        )
        self.assertNotEqual(missing.returncode, 0)
        self.assertIn("libgtk-3-0", missing.stderr)
        self.assertNotIn("libgtk-3-0t64", missing.stderr)

    def test_linux_upgrade_replaces_legacy_cargo_bin_and_preserves_fresh_installs(self):
        stubs = self.root / "bin"
        (self.source / "apps/desktop").mkdir(parents=True)
        (self.source / "packaging/desktop").mkdir(parents=True)
        (self.source / "packaging/apparmor").mkdir(parents=True)
        (self.source / "resources/icons").mkdir(parents=True)
        (self.source / "packaging/desktop/flowmux-desktop.desktop").write_text(
            "[Desktop Entry]\nName=Flowmux\nExec=flowmux-desktop %F\n"
        )
        (self.source / "packaging/apparmor/flowmux-desktop-user").write_text("# stub\n")
        (self.source / "resources/icons/flowmux.svg").write_text("<svg/>")
        for size in (16, 24, 32, 48, 64, 96, 128, 256, 512):
            (self.source / f"resources/icons/flowmux-{size}.png").write_bytes(b"png")

        (stubs / "cargo").write_text(f"#!{sys.executable}\n" + '''import sys
if "--version" in sys.argv:
    print("cargo 1.99.0")
''')
        (stubs / "cargo").chmod(0o755)
        (stubs / "npm").write_text(f"#!{sys.executable}\n" + '''import os, pathlib, sys
if "package" in sys.argv:
    out = pathlib.Path(os.environ["FLOWMUX_PACKAGE_OUT"]) / "Flowmux-linux-x64"
    cli = out / "resources/app/bin/cli"
    cli.mkdir(parents=True, exist_ok=True)
    for rel in [out / "flowmux-desktop", cli / "flowmux", cli / "flowmuxctl",
                cli / "flowmux-daemon", cli / "flowmux-md-viewer"]:
        rel.write_text("#!/bin/sh\\nexit 0\\n")
        rel.chmod(0o755)
''')
        (stubs / "npm").chmod(0o755)
        (stubs / "sudo").write_text("#!/bin/sh\nexit 0\n")
        (stubs / "sudo").chmod(0o755)

        home = self.root / "home"
        data_dir = home / ".local/share"
        cargo_bin = home / ".cargo/bin"
        cargo_bin.mkdir(parents=True)
        for name in ("flowmux", "flowmuxctl", "flowmux-daemon", "flowmux-md-viewer"):
            old = cargo_bin / name
            old.write_text("legacy-gtk-binary")
            old.chmod(0o755)
        stale_prev = data_dir / "flowmux/.app.previous.unused"
        stale_prev.mkdir(parents=True)
        existing_app = data_dir / "flowmux/app"
        existing_app.mkdir(parents=True)
        (existing_app / "marker").write_text("previous-release")
        old_md_desktop = data_dir / "applications/com.flowmux.App.Markdown.desktop"
        old_md_desktop.parent.mkdir(parents=True, exist_ok=True)
        old_md_desktop.write_text("[Desktop Entry]\n")

        self.env.update(XDG_DATA_HOME=str(data_dir), XDG_CONFIG_HOME=str(home / ".config"))
        self.env.pop("FLOWMUX_DESKTOP_PROFILE", None)
        if sys.platform == "linux":
            old_exe = existing_app / "flowmux-desktop"
            shutil.copy2("/bin/sleep", old_exe)
            profile = home / ".config/flowmux-desktop"
            profile.mkdir(parents=True)
            with subprocess.Popen([old_exe, "30"]) as running:
                try:
                    (profile / "SingletonLock").symlink_to(f"test-host-{running.pid}")
                    result = self.run_installer("Linux", "--yes")
                    self.assertIsNone(running.poll())
                    self.assertIn(f"still running (PID {running.pid})", result.stdout)
                    self.assertIn("Keep running only hides", result.stdout)
                finally:
                    running.terminate()
        else:
            result = self.run_installer("Linux", "--yes")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        app_dir = data_dir / "flowmux/app"
        for bin_dir in (home / ".local/bin", cargo_bin):
            for name in ("flowmux", "flowmuxctl", "flowmux-daemon", "flowmux-md-viewer"):
                link = bin_dir / name
                self.assertTrue(link.is_symlink(), f"{link} should be a symlink")
                self.assertEqual(link.resolve(), (app_dir / "resources/app/bin/cli" / name).resolve())
            desktop_link = bin_dir / "flowmux-desktop"
            self.assertTrue(desktop_link.is_symlink())
            self.assertEqual(desktop_link.resolve(), (app_dir / "flowmux-desktop").resolve())
        self.assertFalse(stale_prev.exists(), "unused previous copy should be removed")
        retained = list((data_dir / "flowmux").glob(".app.previous.*"))
        self.assertEqual(len(retained), 1)
        self.assertEqual((retained[0] / "app/marker").read_text(), "previous-release")
        self.assertFalse(old_md_desktop.exists())
        icons = data_dir / "icons/hicolor"
        self.assertEqual((icons / "scalable/apps/com.flowmux.App.svg").read_text(), "<svg/>")
        self.assertEqual((icons / "128x128/apps/com.flowmux.App.png").read_bytes(), b"png")

        # Fresh install with an empty ~/.cargo/bin must not create links there.
        for item in cargo_bin.iterdir():
            item.unlink()
        fresh = self.run_installer("Linux", "--yes")
        self.assertEqual(fresh.returncode, 0, fresh.stdout + fresh.stderr)
        self.assertNotIn("still running", fresh.stdout)
        self.assertEqual(list(cargo_bin.iterdir()), [])

    @unittest.skipUnless(sys.platform == "linux", "AppArmor is Linux-only")
    def test_apparmor_profile_attaches_to_the_real_app_directory(self):
        def attachment(path):
            script = "sed -n '/^apparmor_attachment()/,/^}/p' \"$1\"; echo 'apparmor_attachment \"$1\"'"
            source = subprocess.run(["/bin/bash", "-c", script, "-", str(REPO / "install.sh")],
                                    text=True, capture_output=True, check=True).stdout
            return subprocess.run(["/bin/bash", "-c", "realpath() { readlink -m -- \"$1\"; }\n" + source,
                                   "-", str(path)], text=True, capture_output=True, check=True).stdout

        default = "/home/*/.local/share/flowmux/app/flowmux-desktop"
        self.assertEqual(attachment("/home/nobody-here/.local/share/flowmux/app"), default)
        profile = (REPO / "packaging/apparmor/flowmux-desktop-user").read_text()
        self.assertIn(f"profile flowmux-desktop-user {default} flags=(unconfined) {{\n", profile)
        self.assertEqual(attachment("/home/a/b/.local/share/flowmux/app"),
                         '"/home/a/b/.local/share/flowmux/app/flowmux-desktop"')
        real = (self.root / "data [x] {y}").resolve()
        real.mkdir()
        link = self.root / "link"
        link.symlink_to(real)
        custom = attachment(link)
        self.assertTrue(custom.endswith('/data \\[x\\] \\{y\\}/flowmux-desktop"'), custom)
        parser = shutil.which("apparmor_parser", path="/usr/sbin:/sbin:/usr/bin")
        # Older releases, such as Ubuntu 22.04, lack the ABI that the profile names.
        if parser and Path("/etc/apparmor.d/abi/4.0").exists():
            text = profile.replace(default, custom)
            check = subprocess.run([parser, "-QK"], input=text, text=True, capture_output=True)
            self.assertEqual(check.returncode, 0, check.stderr)


class MacosDependencyTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="flowmux-deps-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.bin = self.root / "bin"
        self.bin.mkdir()
        scripts = self.root / "source/scripts"
        scripts.mkdir(parents=True)
        self.script = scripts / "install-macos.sh"
        # A Node.js that Homebrew installed on this machine must not satisfy the test.
        text = (REPO / "scripts/install-macos.sh").read_text()
        for prefix in ("/opt/homebrew", "/usr/local"):
            text = text.replace(f"{prefix}/opt/node@", f"{self.root}/opt/node@")
        self.script.write_text(text)
        (self.root / "source/Cargo.toml").write_text('rust-version = "1.0"\n')
        for name in ["uname", "xcrun", "brew", "cargo", "xcode-select",
                     "codesign", "ditto", "iconutil", "launchctl", "open", "plutil", "xattr"]:
            path = self.bin / name
            path.write_text(f"#!{sys.executable}\n" + '''import os, pathlib, sys
name = pathlib.Path(sys.argv[0]).name
root = pathlib.Path(os.environ["TEST_ROOT"])
with (root / "calls").open("a") as log: log.write(name + " " + " ".join(sys.argv[1:]) + "\\n")
if name == "uname": print("Darwin")
elif name == "xcrun": sys.exit(1 if os.environ.get("MISSING_SDK") else 0)
elif name == "brew":
    if os.environ.get("BREW_FAIL"): sys.exit(42)
    for tool, output in [("node", "24"), ("npm", "11.0.0")]:
        path = pathlib.Path(sys.argv[0]).parent / tool
        path.write_text("#!/bin/sh\\necho " + output + "\\n")
        path.chmod(0o755)
elif name == "cargo": sys.exit(23)  # Stop before any real build or app mutation.
''')
            path.chmod(0o755)
        # An older Node.js on PATH must not satisfy the app build.
        for tool, output in [("node", "20"), ("npm", "10.0.0")]:
            (self.bin / tool).write_text(f"#!/bin/sh\necho {output}\n")
            (self.bin / tool).chmod(0o755)
        # Include the host tool paths so configure_macos_path does not prepend them.
        self.env = dict(os.environ, TEST_ROOT=str(self.root),
                        FLOWMUX_MACOS_APP_DIR=str(self.root / "Applications"),
                        FLOWMUX_MACOS_BIN_DIR=str(self.root / "installed-bin"),
                        PATH=f"{self.bin}:{Path.home() / '.cargo/bin'}:/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:/usr/local/sbin:/usr/bin:/bin")

    def run_installer(self, *args, answer=None, **env):
        command = ["/bin/bash", str(self.script), *args]
        environment = dict(self.env, **env)
        if answer is None:
            return subprocess.run(command, env=environment, text=True, capture_output=True,
                                  start_new_session=True, timeout=10)
        pid, terminal = pty.fork()
        if pid == 0:
            os.execve(command[0], command, environment)
        output = b""
        deadline = time.monotonic() + 10
        try:
            while time.monotonic() < deadline:
                if not select.select([terminal], [], [], 0.1)[0]:
                    continue
                try:
                    data = os.read(terminal, 8192)
                except OSError as error:
                    if error.errno == errno.EIO:
                        break
                    raise
                if not data:
                    break
                output += data
                if output.endswith(b"[Y/n] "):
                    os.write(terminal, answer)
            else:
                os.kill(pid, 9)
                self.fail(f"installer timed out: {output!r}")
        finally:
            os.close(terminal)
            _, status = os.waitpid(pid, 0)
        return subprocess.CompletedProcess(command, os.waitstatus_to_exitcode(status),
                                           output.decode(), output.decode())

    def calls(self):
        return (self.root / "calls").read_text()

    def test_check_reports_missing_without_installing(self):
        result = self.run_installer("--check")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Node.js 24 or newer is required", result.stderr)
        self.assertNotIn("brew install", self.calls())

    def test_enter_installs_missing_libraries_before_build(self):
        result = self.run_installer(answer=b"\n")
        self.assertEqual(result.returncode, 23, result.stderr)
        self.assertIn("brew install node@24", self.calls())
        self.assertLess(self.calls().index("brew install"), self.calls().index("cargo build"))

    def test_ready_dependencies_do_not_prompt(self):
        for tool, output in [("node", "24"), ("npm", "11.0.0")]:
            (self.bin / tool).write_text(f"#!/bin/sh\necho {output}\n")
            (self.bin / tool).chmod(0o755)
        result = self.run_installer()
        self.assertEqual(result.returncode, 23, result.stderr)
        self.assertNotIn("brew install", self.calls())

    def test_missing_dependencies_require_confirmation(self):
        result = self.run_installer()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("needs a terminal", result.stderr)
        self.assertNotIn("brew install", self.calls())
        self.assertNotIn("cargo build", self.calls())

    def test_yes_flag_installs_missing_dependencies_without_tty(self):
        result = self.run_installer("--yes")
        self.assertEqual(result.returncode, 23, result.stderr)
        self.assertIn("brew install node@24", self.calls())
        self.assertLess(self.calls().index("brew install"), self.calls().index("cargo build"))

    def test_decline_stops_before_install_or_build(self):
        result = self.run_installer(answer=b"n\n")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("installation cancelled", result.stdout)
        self.assertNotIn("brew install", self.calls())
        self.assertNotIn("cargo build", self.calls())

    def test_failed_package_install_stops_before_build(self):
        result = self.run_installer(answer=b"y\n", BREW_FAIL="1")
        self.assertEqual(result.returncode, 42)
        self.assertNotIn("cargo build", self.calls())

    def test_missing_sdk_offers_apple_installer(self):
        result = self.run_installer(answer=b"y\n", MISSING_SDK="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("xcode-select --install", self.calls())
        self.assertIn("rerun ./install.sh", result.stderr)
        self.assertNotIn("cargo build", self.calls())

    def test_check_reports_a_rust_older_than_the_build_needs(self):
        for tool, output in [("node", "24"), ("npm", "11.0.0"), ("rustc", "rustc 1.80.1 (abc 2024-08-06)")]:
            (self.bin / tool).write_text(f"#!/bin/sh\necho '{output}'\n")
            (self.bin / tool).chmod(0o755)
        self.assertEqual(self.run_installer("--check").returncode, 0)
        (self.root / "source/Cargo.toml").write_text('rust-version = "1.93"\n')
        result = self.run_installer("--check")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Rust 1.93 or newer is required; found 1.80.1", result.stderr)
        # Cargo reports a missing or broken compiler itself.
        (self.bin / "rustc").write_text("#!/bin/sh\nexit 127\n")
        self.assertEqual(self.run_installer("--check").returncode, 0)

    @unittest.skipUnless(sys.platform == "darwin", "replaces a real app bundle")
    def test_update_keeps_the_previous_app_only_while_it_runs(self):
        desktop = self.root / "source/apps/desktop"
        desktop.mkdir(parents=True)
        (self.bin / "ditto").unlink()
        (self.bin / "cargo").write_text("#!/bin/sh\nexit 0\n")
        (self.bin / "node").write_text("#!/bin/sh\necho 24\n")
        (self.bin / "npm").write_text(f"#!{sys.executable}\n" + '''import os, pathlib, plistlib, sys
if "package" in sys.argv:
    contents = pathlib.Path(os.environ["FLOWMUX_PACKAGE_OUT"]) / "Flowmux-darwin-arm64/Flowmux.app/Contents"
    cli = contents / "Resources/app/bin/cli"
    cli.mkdir(parents=True)
    (contents / "MacOS").mkdir()
    for name in ("flowmux", "flowmuxctl", "flowmux-daemon", "flowmux-md-viewer"):
        # Bash keeps its script open, as a running binary keeps its file mapped.
        (cli / name).write_text('#!/bin/bash\\n[ "$1" != wait ] || { echo ready; read -r line; }\\n')
        (cli / name).chmod(0o755)
    with (contents / "Info.plist").open("wb") as plist:
        plistlib.dump({"CFBundleShortVersionString": "1.0.0", "CFBundleDisplayName": "x"}, plist)
''')
        apps, links = self.root / "Applications", self.root / "installed-bin"
        def install():
            result = self.run_installer()
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            return result.stdout, list(apps.glob(".Flowmux.app.*"))

        output, retained = install()
        self.assertEqual(retained, [])
        self.assertEqual((apps / "Flowmux.app").stat().st_mode & 0o777, 0o755)
        for name in ("flowmux", "flowmuxctl", "flowmux-daemon", "flowmux-md-viewer"):
            self.assertEqual((links / name).resolve(),
                             (apps / "Flowmux.app/Contents/Resources/app/bin/cli" / name).resolve())
        with (apps / "Flowmux.app/Contents/Info.plist").open("rb") as plist:
            self.assertEqual(plistlib.load(plist)["CFBundleDisplayName"], "Flowmux")

        # The Agent Host outlives the windows, so it alone must keep its build.
        with subprocess.Popen([links / "flowmux-daemon", "wait"], stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, text=True) as running:
            self.assertEqual(running.stdout.readline(), "ready\n")
            for _ in range(2):
                output, retained = install()
                self.assertEqual(len(retained), 1)
                self.assertIn("Keep running only hides", output)
            running.stdin.write("\n")
        output, retained = install()
        self.assertEqual(retained, [], "unused copies should be removed")
        self.assertNotIn("Keep running", output)


if __name__ == "__main__":
    unittest.main()
