// SPDX-License-Identifier: GPL-3.0-or-later
import React from 'react'
export const KeyHints = React.createContext({})
const icons = {
  pending: 'M5 12H6M11 12H12M17 12H18',
  stop: 'M6 6H18V18H6Z',
  edit: 'M4 16L16 4L20 8L8 20H4ZM13 7L17 11',
  send: 'M3 4L21 12L3 20L6 12ZM6 12H21',
  next: 'M4 12H20M13 5L20 12L13 19',
  lower: 'M12 4V20M5 13L12 20L19 13',
  download: 'M2 6H9L11 8H22V21H2ZM12 10V18M8.5 14.5L12 18L15.5 14.5',
  import: 'M8 7V2H21V22H8V17M2 12H15M11 8L15 12L11 16',
  bookmark: 'M6 3H18V21L12 17L6 21Z',
  trash: 'M4 6H20M9 6V3H15V6M6 6L7 21H17L18 6M10 10V17M14 10V17',
  left: 'M3 4H21V20H3ZM9 4V20',
  right: 'M3 4H21V20H3ZM15 4V20',
  bottom: 'M3 4H21V20H3ZM3 14H21',
  pin: 'M6 4h12M8 4v7l-3 4h14l-3-4V4M12 15v6',
  split: 'M3 4H21V20H3ZM12 4V20',
  search: 'M17 10A7 7 0 1 1 3 10A7 7 0 1 1 17 10M15 15L21 21',
  inbox: 'M3 13L6 5H18L21 13V20H3ZM3 13H8L10 16H14L16 13H21',
  branch:
    'M6 3V15M9 18A3 3 0 1 1 3 18A3 3 0 1 1 9 18M21 6A3 3 0 1 1 15 6A3 3 0 1 1 21 6M18 9Q18 18 9 18',
  terminal: 'M4 6L10 12L4 18M12 18H20',
  focus: 'M14 2H22V10M22 2L14 10M10 22H2V14M2 22L10 14',
  plus: 'M5 12H19M12 5V19',
  x: 'M5 5L19 19M19 5L5 19',
  up: 'M12 20V4M5 11L12 4L19 11',
  down: 'M5 9L12 16L19 9',
  dropdown: 'M4 8H20L12 16Z',
  rightArrow: 'M9 5L16 12L9 19',
  paperclip: 'M20 11 11 20A6 6 0 0 1 3 12L13 2A4 4 0 1 1 19 8L9 18A2 2 0 1 1 6 15L15 6',
  copy: 'M9 9H20V21H9ZM15 6V3H3V15H6',
  reset: 'M3 4V10H9M3 10A9 9 0 1 1 4 17',
  folder: 'M2 5H9L11 8H22V20H2Z',
  check: 'M4 12L10 18L20 6',
  code: 'M7 7L2 12L7 17M17 7L22 12L17 17M14 4L10 20',
  diff: 'M5 2H15L20 7V22H5ZM9 9H15M12 6V12M9 16H15',
}
Object.assign(icons, {
  bell: 'M5 17H19L17 14V10A5 5 0 0 0 7 10V14ZM10 20Q12 22 14 20M12 3V5',
  keyboard: 'M2 5H22V19H2ZM5 9h1m3 0h1m3 0h1m3 0h1M5 12h1m3 0h1m3 0h1m3 0h1M8 15h8',
  swatches: 'M12 3a9 9 0 1 0 0 18q3 0 2-3t3-3q5 0 4-5T12 3ZM7 10h.3M11 7h.3M16 9h.3M7 15h.3',
  refresh: 'M20 10a8 8 0 1 0-1 7M20 4v6h-6',
  wrap: 'M3 5H21M3 11H17A3.5 3.5 0 0 1 17 18H12M15 15L12 18L15 21M3 18H8',
  gear: 'M10 2H14L15 5L17 6L20 5L22 9L20 11V13L22 15L20 19L17 18L15 19L14 22H10L9 19L7 18L4 19L2 15L4 13V11L2 9L4 5L7 6L9 5ZM16 12A4 4 0 1 1 8 12A4 4 0 1 1 16 12',
  home: 'M4 10L12 3L20 10V21H14V14H10V21H4Z',
  list: 'M4 5H6V7H4ZM4 11H6V13H4ZM4 17H6V19H4ZM10 6H21M10 12H21M10 18H21',
  flow: 'M4 12H9Q12 12 12 9V8Q12 5 15 5H20M9 12Q12 12 12 15V16Q12 19 15 19H20M18 3L20 5L18 7M18 17L20 19L18 21',
  grid: 'M3 3H10V10H3ZM14 3H21V10H14ZM3 14H10V21H3ZM14 14H21V21H14Z',
  usage: 'M5 20V15H7V20ZM11 20V10H13V20ZM17 20V4H19V20Z',
  pause: 'M7 5V19M17 5V19',
})
Object.assign(icons, {
  term: 'M4 2H20Q23 2 23 5V19Q23 22 20 22H4Q1 22 1 19V5Q1 2 4 2ZM6 9L10 13L6 17M12 17H17',
  vsplit: 'M3 4H21V20H3ZM3 12H21',
  more: 'M12 5h.1M12 12h.1M12 19h.1',
  newtab: 'M5 2H19Q22 2 22 5V19Q22 22 19 22H5Q2 22 2 19V5Q2 2 5 2ZM7 12H17M12 7V17',
  chat: 'M12 16H10L6 21V16H5Q2 16 2 13V5Q2 2 5 2H19Q22 2 22 5V11M18 13V23M13 18H23',
  web: 'M22 12A10 10 0 1 1 2 12A10 10 0 1 1 22 12M2 12H22M12 2Q3 12 12 22Q21 12 12 2',
  back: 'M20 12H4M11 5L4 12L11 19',
  alert: 'M12 3L22 21H2ZM12 10V14M12 17V17.5',
  restore: 'M9 3V9H3M15 3V9H21M9 21V15H3M15 21V15H21',
})

export function providerKey(name) {
  const key = name?.toLowerCase()
  return key === 'agy' ? 'antigravity' : key
}

export function Emblem({ name }) {
  const key = providerKey(name)
  if (key === 'codex') return <span className="emblem blossom" aria-hidden="true" />
  const src = FLOWMUX_AGENT_ICONS[key]
  return typeof src === 'string' ? <img className="emblem" alt="" src={src} /> : <Icon name="term" />
}

export function Icon({ name }) {
  return (
    // Prefixed so layout rules for elements such as .split or .bell never match an icon.
    <svg aria-hidden="true" viewBox="0 0 24 24" className={'icon-' + name}>
      <path d={icons[name]} />
    </svg>
  )
}
const actions = {
  'New workspace': 'new-workspace',
  'Maximize pane': 'toggle-pane-zoom',
  'Restore pane': 'toggle-pane-zoom',
  'Split right': 'split-right',
  'Split down': 'split-down',
  'Add tab': 'new-surface',
  'Add chat': 'new-chat-surface',
  'Add browser tab': 'new-browser-surface',
  'Close tab': 'close-surface',
  'Session Flow': 'toggle-session-flow',
  'AI usage': 'toggle-usage-popover',
  'Toggle Code Review': 'open-diff-review',
  'Workspace overview': 'toggle-workspace-overview',
  Worktrees: 'toggle-worktree-panel',
  'File browser': 'toggle-file-browser',
  'Search all terminals': 'search-all-terminals',
  'Agent sessions': 'toggle-session-panel',
  AgentOffice: 'toggle-agent-office',
  'Back to workspace': 'toggle-agent-office',
  'Close Worktrees': 'toggle-worktree-panel',
  'Close File browser': 'toggle-file-browser',
  'Close Agent sessions': 'toggle-session-panel',
  'Close Session Flow': 'toggle-session-flow',
}
const localKeys = {
  'Word wrap': 'Alt+Z',
  'Previous match': 'Shift+Enter',
  'Next match': 'Enter',
  'Close find': 'Esc',
  'Close search': 'Esc',
  'Back to previous tab': 'Esc',
}
export function useToolTitle(label) {
  const hint = React.useContext(KeyHints)[actions[label]] || localKeys[label]
  return hint ? label + ' (' + hint + ')' : label
}
export function Tool({ label, name, run, pressed, title }) {
  const description = useToolTitle(label)
  return (
    <button
      className="tool"
      type="button"
      aria-label={label}
      aria-pressed={pressed}
      title={title || description}
      onClick={run}
      disabled={!run}
    >
      <Icon name={name} />
    </button>
  )
}
