// SPDX-License-Identifier: GPL-3.0-or-later
// GTK's first-launch tour (ui/welcome.rs) with the same pages and screenshots.
import React, { useState } from 'react'
const pages = [
  [
    'Agent completion',
    'See when agents finish in other workspaces. The side panel shows each agent’s status.',
    'notifications',
    [],
  ],
  [
    'Split panes',
    'Split right or down to work in several terminals side by side.',
    'split',
    ['split-right', 'split-down'],
  ],
  [
    'Agent sessions',
    'Open Sessions to find and resume a saved conversation.',
    'sessions',
    ['toggle-session-panel'],
  ],
  [
    'Search',
    'Search your terminals, then select a result to jump to it.',
    'search',
    ['search-all-terminals', 'terminal-search'],
  ],
  [
    'Files and editor',
    'Open Files to browse your project. Double-click a file to edit it.',
    'files',
    ['toggle-file-browser'],
  ],
  [
    'Workspace overview',
    'See all workspaces and agent activity. Select a workspace to open it.',
    'overview',
    ['toggle-workspace-overview'],
  ],
]
const names = Object.fromEntries(FLOWMUX_SHORTCUTS.map(([id, label]) => [id, label]))
export function Welcome({ labels, close }) {
  const [index, setIndex] = useState(0)
  const [title, description, image, actions] = pages[index]
  const last = index === pages.length - 1
  const keys = actions
    .filter((id) => labels[id])
    .map((id) => names[id] + ' (' + labels[id] + ')')
    .join(' · ')
  return (
    <div className="welcome-content">
      <img src={'dist/welcome/' + image + '.png'} alt={title} />
      <h3>{title}</h3>
      <p>{description}</p>
      {keys && <p className="welcome-keys">{keys}</p>}
      <div className="row">
        <button disabled={!index} onClick={() => setIndex(index - 1)}>
          Back
        </button>
        <span className="grow" aria-live="polite">
          {index + 1} / {pages.length}
        </span>
        <button data-default onClick={() => (last ? close() : setIndex(index + 1))}>
          {last ? 'Get started' : 'Next'}
        </button>
      </div>
    </div>
  )
}
