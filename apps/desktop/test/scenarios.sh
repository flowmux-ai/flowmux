#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Run a set of UI scenarios. CI and scripts/test-ci.sh share these lists.
#   native     behavior that depends on the operating system (the macOS gate)
#   workspace, chat, browser   the full regression in three parts
#   all        the three parts in turn
# Every scenario runs even after a failure, so one run reports all of them.
set -uo pipefail
cd "$(dirname "$0")/.."
case "$(uname -s)" in Linux) os=linux ;; Darwin) os=macos ;; *) os=windows ;; esac
suffix='' run=()
[[ $os != windows ]] || suffix=.exe
[[ $os != linux ]] || run=(xvfb-run -a)
target=${CARGO_TARGET_DIR:-../../target}/debug
export FLOWMUX_DESKTOP_CWD=${FLOWMUX_DESKTOP_CWD:-$(git rev-parse --show-toplevel)}
failed=()

# check [NAME=VALUE...] COMMAND... runs one scenario on the virtual display.
check() {
  local flags=() started=$SECONDS name="$*"
  while [[ $1 == *=* ]]; do flags+=("$1"); shift; done
  echo "::group::$name"
  if ! env ${flags[@]+"${flags[@]}"} ${run[@]+"${run[@]}"} "$@"; then
    failed+=("$name")
    echo "::error::Scenario failed: $name"
  fi
  echo "::endgroup::"
  echo "SCENARIO $((SECONDS - started))s $name"
}
# ui [FLAG[=VALUE]...] runs the live app with FLOWMUX_TEST_ flags.
ui() {
  local flags=() flag
  for flag in "$@"; do
    [[ $flag == *=* ]] || flag+==1
    flags+=("FLOWMUX_TEST_$flag")
  done
  check ${flags[@]+"${flags[@]}"} node test/run-ui.cjs
}
hosted_chat_recovery() {
  # A development Agent Host makes macOS ask for folder access, which can stall
  # the sessions of a person using this Mac. Run it there only in CI.
  if [[ $os == linux || ( $os == macos && -n ${CI:-} ) ]]; then
    check FLOWMUX_TEST_CHAT_RECOVERY=1 FLOWMUX_TEST_CHAT_HOST=1 node test/reconnect.cjs
    check FLOWMUX_TEST_CHAT_RECOVERY=1 FLOWMUX_TEST_CHAT_HOST=1 FLOWMUX_TEST_SWITCH=1 node test/reconnect.cjs
  fi
}

native() {
  ui OPTIONS
  ui SHORTCUTS
  ui
  ui CWD
  ui FEATURES
  ui UPDATES
  ui BROWSER
  ui BROWSER FULLSCREEN
  ui BROWSER COMPOSITE
  ui UNLOAD
  check node test/run-native.cjs
  check node test/reconnect.cjs
  check FLOWMUX_TEST_HOST_LOSS=1 node test/reconnect.cjs
  hosted_chat_recovery
  check node test/import-gtk.cjs
}

workspace() {
  ui OPTIONS
  ui SHORTCUTS
  ui SHORTCUTS=remap
  if [[ $os == windows ]]; then
    # Exercise terminal input and search in PowerShell 5.1 and PowerShell 7.
    check FLOWMUX_TEST_UTF8=extended "FLOWMUX_DESKTOP_SHELL=$(cygpath -w "$SYSTEMROOT/System32/WindowsPowerShell/v1.0/powershell.exe")" node test/run-ui.cjs
    check FLOWMUX_TEST_UTF8=extended "FLOWMUX_DESKTOP_SHELL=$(cygpath -w "$(command -v pwsh.exe)")" node test/run-ui.cjs
  fi
  ui
  # Windows runs the cwd case through PowerShell and OSC 9;9.
  ui CWD
  [[ $os == macos ]] || ui MENU_REFERENCE
  [[ $os == windows ]] || ui SSH
  if [[ $os == linux ]]; then
    # This one starts its own display and session bus.
    run=()
    check "FLOWMUX_DESKTOP_HOST=$(realpath "$target")/flowmux-desktop-host" /usr/bin/python3 test/notification-bus.py
    run=(xvfb-run -a)
    ui GITHUB=offline
    ui FILES
    ui FONTS
    ui MOVE
    ui COMPOSITION
    ui TERMINAL
    ui BACKGROUND
    ui AGENT_PICKER
    ui EXIT_DIALOG
    ui UPDATES SOURCE_BUILD
    ui UPDATES USER_COPY
    ui NAVIGATION
    [[ -z ${FLOWMUX_TEST_SSHD:-} ]] || ui SSH_PORTS
  fi
  ui UPDATES
  ui FEATURES
  ui PARITY
  check node test/import-gtk.cjs
  [[ $os == macos ]] || check node test/import-large.cjs
  [[ $os != linux ]] || check FLOWMUX_TEST_LARGE=15x2x8 node test/import-large.cjs
}

chat() {
  ui CHAT_HOST SWITCH
  ui CHAT_HOST CHAT_CLI
  [[ $os != linux ]] || ui CHAT_HOST CHAT_ISOLATION
  ui ACP
  ui ACP ORCHESTRATOR
  ui REWIND
  ui CLINE
  ui CLINE=acp
  ui LIMITS
  ui SIDE
  ui OFFICE
  ui OFFICE=motion
  ui CHAT_HOST WORK
  ui RAIL
  ui STREAM
  [[ $os != linux ]] || ui RAIL RICH
  ui SESSIONS
  check node test/run-native.cjs
  check node test/run-native.cjs "$target/examples/hook_fixture$suffix" "$target/flowmux-desktop-ctl$suffix" --restore
  check FLOWMUX_TEST_TEAM=1 node test/run-native.cjs
}

browser() {
  ui BROWSER
  ui BROWSER DIALOG
  ui BROWSER RETURN
  ui BROWSER FULLSCREEN
  ui BROWSER COMPOSITE
  ui UNLOAD
  if [[ $os == linux ]]; then
    ui BROWSER SITE_TOOLS
    check node_modules/.bin/electron test/browser-parity-ui.cjs
  fi
  check node test/webdriver-ui.cjs
  check node test/reconnect.cjs
  # A killed Windows host must close its ConPTY job and never signal a reused PID.
  check FLOWMUX_TEST_HOST_LOSS=1 node test/reconnect.cjs
  check FLOWMUX_TEST_CHAT_RECOVERY=1 FLOWMUX_TEST_HOST_LOSS=1 node test/reconnect.cjs
  check FLOWMUX_TEST_CUT_TAIL=1 node test/reconnect.cjs
  check FLOWMUX_TEST_CHAT_RECOVERY=1 node test/reconnect.cjs
  check FLOWMUX_TEST_CHAT_RECOVERY=1 FLOWMUX_TEST_SWITCH=1 node test/reconnect.cjs
  check FLOWMUX_TEST_CHAT_RECOVERY=renderer node test/reconnect.cjs
  hosted_chat_recovery
}

case "${1:-}" in
  native | workspace | chat | browser) "$1" ;;
  all) workspace; chat; browser ;;
  *) echo 'usage: scenarios.sh native|workspace|chat|browser|all' >&2; exit 2 ;;
esac
if ((${#failed[@]})); then
  printf 'FAILED %s\n' "${failed[@]}"
  exit 1
fi
