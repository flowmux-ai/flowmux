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
function answer(q, layout, send, post, pages, create) {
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
    case 'workspace_create': {
      if (
        typeof q.root !== 'string' ||
        !path.isAbsolute(q.root) ||
        (q.name != null && (typeof q.name !== 'string' || q.name.length > 256))
      )
        return { error: { code: 'invalid_argument', message: 'Check workspace root and name' } }
      return create(
        { cwd: q.root, name: q.name, team: !!q.team, background: !!q.background },
        (r) => ({ workspace_created: { id: r.workspace } }),
      )
    }
    case 'surface_create': {
      const workspace = spaces.find((w) => w.id === q.workspace && !w.background)
      if (!workspace) return fail()
      if (q.shell || (q.cwd != null && (typeof q.cwd !== 'string' || !path.isAbsolute(q.cwd))))
        return {
          error: {
            code: 'invalid_argument',
            message: 'Use the default shell and an absolute path',
          },
        }
      return create({ pane: workspace.focus, cwd: q.cwd, background: true }, (r) => ({
        surface_created: { pane: r.pane, id: r.surface },
      }))
    }
    case 'pane_split': {
      if (!pane || !['horizontal', 'vertical'].includes(q.direction)) return fail()
      return create({ pane: q.pane, direction: q.direction, background: true }, (r) => ({
        pane_split_done: { new_pane: r.pane },
      }))
    }
    case 'workspace_focus':
      if (!spaces.some((w) => w.id === q.workspace)) return fail()
      send({ op: 'select', workspace: q.workspace })
      return 'ok'
    case 'surface_focus':
    case 'pane_focus': {
      const id = q.verb === 'pane_focus' ? pane?.content.active : q.surface
      if (!pane?.content.surfaces.some((t) => t.id === id)) return fail()
      send({ op: 'selectTab', pane: q.pane, id })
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
function control(layout, send, post, pages, stableEndpoint) {
  const win = process.platform === 'win32'
  const dir = win || stableEndpoint ? null : fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-'))
  const endpoint =
    stableEndpoint ||
    (win ? '\\\\.\\pipe\\flowmux-' + randomUUID() : path.join(dir, 'desktop.sock'))
  const pending = new Map()
  function create(spec, encode) {
    if (pending.size >= 32) return { error: { code: 'busy', message: 'Too many pending requests' } }
    return new Promise((resolve) => {
      const request = randomUUID()
      const timer = setTimeout(
        () => complete({ created: request, failure: 'No response from terminal host' }),
        10000,
      )
      pending.set(request, { resolve, encode, timer })
      send({ op: 'create', request, spec })
    })
  }
  function complete(event) {
    const item = pending.get(event.created)
    if (!item) return
    pending.delete(event.created)
    clearTimeout(item.timer)
    item.resolve(
      event.failure ? { error: { code: 'internal', message: event.failure } } : item.encode(event),
    )
  }
  const server = net.createServer((socket) => {
    let buffer = ''
    socket.setTimeout(15000, () => socket.destroy())
    socket
      .setEncoding('utf8')
      .on('error', () => {})
      .on('data', async (chunk) => {
        buffer += chunk
        if (buffer.length > 65536) return socket.destroy()
        const end = buffer.indexOf('\n')
        if (end < 0) return
        socket.pause()
        try {
          const { id, kind, ...q } = JSON.parse(buffer.slice(0, end))
          if (kind !== 'request' || !Number.isSafeInteger(id)) return socket.destroy()
          const result = await answer(q, layout(), send, post, pages, create)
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
    complete,
    close() {
      for (const created of pending.keys()) complete({ created, failure: 'Application closed' })
      server.close(() => {
        if (dir) fs.rmdir(dir, () => {})
      })
    },
  }
}
module.exports = { control, answer }
