// SPDX-License-Identifier: GPL-3.0-or-later
// Local Flowmux envelope subset. No evaluation, arbitrary input or program launch.
const net = require('node:net'),
  fs = require('node:fs'),
  os = require('node:os'),
  path = require('node:path')
const { randomUUID } = require('node:crypto')
function leaves(n) {
  return n.kind === 'leaf' ? [n] : leaves(n.first).concat(leaves(n.second))
}
function answer(q, layout, send, post, pages) {
  const spaces = layout?.spaces || [],
    panes = spaces.flatMap((w) => leaves(w.root))
  const pane = panes.find((p) => p.id === q.pane)
  const fail = () => ({ error: { code: 'not_found', message: 'No such target' } })
  switch (q.verb) {
    case 'ping':
      return 'pong'
    case 'workspace_current':
      return { workspace_current: { id: layout?.current ?? null } }
    case 'workspace_list':
      return { workspace_list: { ids: spaces.map((w) => w.id) } }
    case 'workspace_tree':
      return {
        tree: {
          workspaces: spaces.map((w) => {
            const list = leaves(w.root),
              root =
                list.flatMap((p) => p.content.surfaces).find((t) => t.kind.cwd)?.kind.cwd ||
                process.cwd()
            return {
              id: w.id,
              name: w.name,
              root,
              location: { type: w.team ? 'team' : 'local', root_dir: root },
              panes: list.map((p) => ({
                id: p.id,
                tabs: p.content.surfaces.map((t) => ({
                  id: t.id,
                  title: t.title,
                  kind: t.kind.type,
                  active: t.id === p.content.active,
                })),
              })),
            }
          }),
        },
      }
    case 'workspace_focus':
      if (!spaces.some((w) => w.id === q.workspace)) return fail()
      send({ op: 'select', workspace: q.workspace })
      return 'ok'
    case 'surface_focus':
    case 'pane_focus': {
      const id = q.verb === 'pane_focus' ? pane?.content.active : q.surface
      if (!pane?.content.surfaces.some((t) => t.id === id)) return fail()
      send({ op: 'activate', id })
      return 'ok'
    }
    case 'browser_url':
    case 'browser_title':
    case 'browser_back':
    case 'browser_forward':
    case 'browser_navigate':
    case 'browser_reload': {
      const id = pane?.content.active
      if (!id || !pages?.has(id)) return fail()
      return pages.remote(id, q.verb.slice(8), q.url)
    }
    case 'notify': {
      const id = q.surface || pane?.content.active
      if (!panes.some((p) => p.content.surfaces.some((t) => t.id === id))) return fail()
      post({ notice: id, message: [q.title, q.body].filter(Boolean).join(' · ').slice(0, 300) })
      return 'ok'
    }
    default:
      return { error: { code: 'unimplemented', message: 'Unsupported desktop request' } }
  }
}
function control(layout, send, post, pages) {
  const win = process.platform === 'win32'
  const dir = win ? null : fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-'))
  const endpoint = win ? '\\\\.\\pipe\\flowmux-' + randomUUID() : path.join(dir, 'desktop.sock')
  const server = net.createServer((socket) => {
    let buffer = ''
    socket.setTimeout(15000, () => socket.destroy())
    socket
      .setEncoding('utf8')
      .on('error', () => {})
      .on('data', (chunk) => {
        buffer += chunk
        if (buffer.length > 65536) return socket.destroy()
        const end = buffer.indexOf('\n')
        if (end < 0) return
        try {
          const { id, kind, ...q } = JSON.parse(buffer.slice(0, end))
          if (kind !== 'request' || !Number.isSafeInteger(id)) return socket.destroy()
          const result = answer(q, layout(), send, post, pages)
          const payload = typeof result === 'string' ? { [result]: null } : result
          socket.end(JSON.stringify({ id, kind: 'response', ...payload }) + '\n')
        } catch {
          socket.destroy()
        }
      })
  })
  server.on('error', (e) => console.warn(e.message))
  server.listen(endpoint)
  return {
    endpoint,
    close() {
      server.close(() => {
        if (dir) fs.rmdir(dir, () => {})
      })
    },
  }
}
module.exports = { control, answer }
