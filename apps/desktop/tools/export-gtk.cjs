// SPDX-License-Identifier: GPL-3.0-or-later
// Offline export into a new directory. Never write to an active GTK profile.
const fs = require('node:fs')
const path = require('node:path')
const { randomUUID } = require('node:crypto')
const { execFileSync } = require('node:child_process')
const { save, savedBrowserUrl } = require('../profile.cjs')
const { restore } = require('../scrollback.cjs')
const { importAssets } = require('./import-assets.cjs')

function exportGtk(source, destination) {
  function load(key, required = false) {
    const file = path.join(source, key + '.json')
    const stat = fs.lstatSync(file, { throwIfNoEntry: false })
    if (!stat && !required) return {}
    if (!stat?.isFile() || stat.size > 8 * 1024 * 1024) throw Error('Invalid profile file: ' + key)
    return JSON.parse(fs.readFileSync(file, 'utf8'))
  }
  function checkTarget() {
    if (fs.lstatSync(destination, { throwIfNoEntry: false }))
      throw Error('Choose a new GTK export directory')
  }
  checkTarget()
  const layout = load('layout', true)
  if (
    !layout.spaces?.length ||
    layout.spaces.some((s) => s.ssh) ||
    Object.keys(layout.ssh || {}).length
  )
    throw Error(
      'Export requires local or Team workspaces. Keep SSH workspaces in the original backup.',
    )
  const stage = fs.mkdtempSync(path.join(path.dirname(destination), '.flowmux-export-'))
  try {
    const check = path.join(stage, 'layout.json')
    save(check, layout)
    execFileSync(require('../transport.cjs').binary(), ['--check-layout', check], {
      timeout: 10000,
    })
    fs.unlinkSync(check)
    const history = load('history')
    const messages = load('chat-history')
    const warnings = []
    const assets = importAssets(source, stage, warnings)
    let terminals = 0
    function visit(pane) {
      if (pane.kind === 'split') {
        visit(pane.first)
        visit(pane.second)
        return
      }
      for (const tab of pane.content.surfaces) {
        const { kind, id } = tab
        delete tab.agent_binding
        delete tab.shell_binding
        delete tab.scrollback
        if (kind.type === 'terminal') {
          delete kind.shell
          const plain = restore(history[id]).replace(/\x1b\[[\d;:]*m/g, '')
          if (plain) {
            const bytes = Buffer.from(plain)
            let start = Math.max(0, bytes.length - 256 * 1024)
            if (start) warnings.push('Kept newest 256 KiB of terminal ' + id)
            while ((bytes[start] & 192) === 128) start++
            tab.scrollback = bytes.toString('utf8', start)
            terminals++
          }
        } else if (kind.type === 'editor') assets.editor(id, kind)
        else if (kind.type === 'browser') {
          kind.initial_url = savedBrowserUrl(kind.initial_url)
          if (!tab.title_locked) tab.title = 'Browser'
        } else if (kind.type === 'chat') {
          // No database binding, queued work or approvals can be replayed in GTK.
          delete kind.history_id
          if (kind.agent === 'agy') kind.agent = 'antigravity'
        } else throw Error('Unsupported GTK tab type')
      }
    }
    const workspaces = layout.spaces.map(({ id, name, cwd, team, color, root }) => {
      visit(root)
      return {
        id,
        name,
        color,
        location: { type: team ? 'team' : 'local', root_dir: cwd },
        surfaces: [
          {
            id: randomUUID(),
            title: 'main',
            kind: { type: 'terminal', cwd },
            root_pane: root,
          },
        ],
      }
    })
    const copied = assets.copy(messages)
    const chats = Object.keys(messages).length
    if (chats) {
      const archive = Object.fromEntries(
        Object.entries(messages).map(([id, rows]) => [
          id,
          rows.map(({ own, body, files }) => ({ own, body, files })),
        ]),
      )
      save(path.join(stage, 'desktop-transcripts.json'), archive)
      warnings.push('Conversations are archived separately. GTK chat tabs start new conversations.')
    }
    save(path.join(stage, 'state.json'), {
      schema_version: 5,
      workspaces,
      active_workspace: layout.current,
      workspace_order: workspaces.map((s) => s.id),
      last_saved: new Date().toISOString(),
    })
    checkTarget()
    fs.renameSync(stage, destination)
    return { workspaces: workspaces.length, terminals, chats, ...copied, warnings }
  } catch (err) {
    fs.rmSync(stage, { recursive: true, force: true })
    throw err
  }
}

module.exports = { exportGtk }
if (require.main === module) {
  if (process.argv.length !== 4) throw Error('Expected OFFLINE_DESKTOP_PROFILE NEW_DIRECTORY')
  console.log(exportGtk(...process.argv.slice(2).map((p) => path.resolve(p))))
}
