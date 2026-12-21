// SPDX-License-Identifier: GPL-3.0-or-later
const { spawn } = require('node:child_process')
const { createInterface } = require('node:readline')
const { binary } = require('./transport.cjs')

// Keep a single native document worker while editors exist. Unmounting the
// iframe does not destroy unsaved documents or their recovery snapshots.
module.exports = function editors(profile, tabs, post, update) {
  const mounted = new Map()
  let worker,
    startedAt,
    failures = 0
  function start() {
    startedAt = Date.now()
    const child = spawn(binary(), ['--editor', profile], {
      windowsHide: true,
      stdio: ['pipe', 'pipe', 'inherit'],
    })
    const failed = (e) => {
      if (worker !== child) return
      worker = null
      child.stdin.end()
      // Like GTK's MAX_WEB_PROCESS_RELOADS: reload a crashed editor up to three
      // times in a row, then wait for Retry so a crashing document cannot loop.
      failures = Date.now() - startedAt >= 60000 ? 1 : failures + 1
      const restart = failures <= 3
      console.warn('editor worker stopped' + (restart ? '; reloading' : ''), e?.message || '')
      for (const [editor, epoch] of mounted)
        post(
          restart
            ? { editor, epoch, restart: true }
            : {
                editor,
                epoch,
                stopped: true,
                warning:
                  e?.message ||
                  'Editor stopped responding. Retry or close this tab. Changes received by Flowmux are kept, but recent keystrokes may be missing.',
              },
        )
      mounted.clear()
    }
    child.once('error', failed)
    child.stdin.on('error', failed)
    child.once('close', () => failed())
    const output = createInterface({ input: child.stdout, crlfDelay: Infinity })
    output.on('line', (line) => {
      if (worker !== child) return
      try {
        const { session, ...event } = JSON.parse(line)
        const id = event.editor
        if (!mounted.has(id) || !tabs.has(id)) return
        if (session) update({ op: 'editorSession', id, session })
        if (event.epoch === mounted.get(id)) post(event)
      } catch (e) {
        failed(e)
      }
    })
    return child
  }
  function write(request) {
    if (worker?.stdin.writable) worker.stdin.write(JSON.stringify(request) + '\n')
  }
  return {
    handle({ id, epoch, action, raw, request, choice }) {
      const kind = tabs.get(id)?.kind
      if (kind?.type !== 'editor' || !Number.isSafeInteger(epoch)) return
      if (action === 'retry') failures = 0
      else if (action === 'mount') {
        if (!worker) worker = start()
        mounted.set(id, epoch)
        write({ action, id, epoch, root: kind.workspace_root, session: kind.session })
      } else if (
        action === 'finish' &&
        typeof request === 'string' &&
        ['check', 'save', 'discard'].includes(choice)
      ) {
        if (mounted.get(id) !== epoch)
          return post({ editor: id, epoch, request, warning: 'Editor is no longer available.' })
        write({ id, epoch, action, request, choice })
      } else if (
        mounted.get(id) === epoch &&
        (action === 'poll' ||
          action === 'refresh' ||
          (action === 'message' && typeof raw === 'string'))
      )
        write({ id, epoch, action, raw })
    },
    prune() {
      for (const [id, epoch] of mounted) {
        if (tabs.has(id)) continue
        mounted.delete(id)
        write({ id, epoch, action: 'close' })
      }
      if (!mounted.size) this.stop()
    },
    stop() {
      // EOF preserves snapshots on process shutdown. Only explicit tab
      // closure via prune is a request to discard that surface's edits.
      worker?.stdin.end()
      worker = null
      mounted.clear()
    },
  }
}
