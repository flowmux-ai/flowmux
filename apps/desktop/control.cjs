// SPDX-License-Identifier: GPL-3.0-or-later
// Local Flowmux protocol. Only a live terminal in the target pane can
// service keyboard and buffer requests. Never fall back to another pane.
const net = require('node:net'),
  fs = require('node:fs'),
  os = require('node:os'),
  path = require('node:path')
const { randomUUID } = require('node:crypto')
function leaves(n) {
  return n.kind === 'leaf' ? [n] : leaves(n.first).concat(leaves(n.second))
}
function parentOf(node, id) {
  if (node.kind === 'leaf') return
  if (node.first.id === id || node.second.id === id) return node
  return parentOf(node.first, id) || parentOf(node.second, id)
}
function answer(q, layout, send, post, pages, create, terminal, web, closeTarget, inbox, chat) {
  const spaces = layout?.spaces || [],
    panes = spaces.flatMap((w) => leaves(w.root))
  const pane = panes.find((p) => p.id === q.pane)
  const fail = () => ({ error: { code: 'not_found', message: 'No such target' } })
  if (typeof q.verb === 'string' && q.verb.startsWith('browser_')) {
    const pinned = q.verb === 'browser_on_surface'
    let inner = pinned ? q.request : q
    let task = null,
      receipt = null
    if (inner?.verb === 'browser_with_task') {
      task = inner.task
      if (typeof task !== 'string' || !task) return fail()
      inner = inner.request
    }
    if (inner?.verb === 'browser_receipt') {
      receipt = { condition: inner.condition, timeout_ms: inner.timeout_ms }
      inner = inner.request
      if (['browser_task', 'browser_control', 'browser_diagnose'].includes(inner?.verb))
        return fail()
    }
    if (
      !inner ||
      typeof inner.verb !== 'string' ||
      !inner.verb.startsWith('browser_') ||
      ['browser_on_surface', 'browser_receipt', 'browser_with_task'].includes(inner.verb) ||
      !web
    )
      return fail()
    if (inner.verb === 'browser_open') return pinned || task || receipt ? fail() : web(inner)
    const owner = panes.find((p) => p.id === inner.pane)
    const id = pinned ? q.surface : owner?.content.active
    if (!id || !owner?.content.surfaces.some((t) => t.id === id && t.kind.type === 'browser'))
      return fail()
    return web(inner, id, pinned, { task, receipt, active: owner.content.active === id })
  }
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
                w.cwd ||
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
    case 'pane_resize': {
      if (!pane) return fail()
      const parent = spaces.map((w) => parentOf(w.root, pane.id)).find(Boolean)
      if (!parent) return fail()
      if (!Number.isFinite(q.ratio) || q.ratio <= 0 || q.ratio >= 1)
        return { error: { code: 'invalid_argument', message: 'Invalid split ratio' } }
      send({ op: 'ratio', pane: parent.id, ratio: q.ratio })
      return 'ok'
    }
    case 'surface_close':
    case 'pane_close': {
      if (!pane) return fail()
      const surface = q.verb === 'surface_close' ? q.surface : null
      if (q.verb === 'surface_close' && typeof surface !== 'string') return fail()
      const tabs = pane.content.surfaces.filter((t) => surface === null || t.id === surface)
      if (!tabs.length) return fail()
      if (spaces.some((w) => w.root === pane) && tabs.length === pane.content.surfaces.length)
        return {
          error: {
            code: 'invalid_argument',
            message: "Refusing to close the workspace's last pane",
          },
        }
      return closeTarget(
        { pane: pane.id, surface, expected: tabs.map((t) => t.id) },
        tabs.some((t) => ['chat', 'editor', 'browser'].includes(t.kind.type)),
      )
    }
    case 'pane_read_screen':
    case 'pane_send_keys': {
      const id = pane?.content.active
      if (
        !id ||
        !layout.pids?.[id] ||
        !pane.content.surfaces.some((t) => t.id === id && t.kind.type === 'terminal')
      )
        return fail()
      const input = q.verb === 'pane_send_keys'
      if (input && typeof q.keys !== 'string')
        return { error: { code: 'invalid_argument', message: 'Expected keys' } }
      return terminal({ id, keys: input ? q.keys : undefined }, (e) =>
        input ? 'ok' : { screen_contents: { text: e.text } },
      )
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
    case 'notify': {
      const id = q.surface || pane?.content.active
      if (!panes.some((p) => p.content.surfaces.some((t) => t.id === id))) return fail()
      const text = (v) => (typeof v === 'string' ? v.slice(0, 300) : '')
      post({
        notice: id,
        message: [q.title, q.body].filter(Boolean).join(' · ').slice(0, 300),
        // The inbox lists the request's own fields, as the GTK app does.
        detail: {
          title: text(q.title),
          body: text(q.body),
          level: typeof q.level === 'string' ? q.level : 'info',
          pane: q.pane ?? null,
          surface: q.surface ?? null,
        },
      })
      return 'ok'
    }
    case 'notifications_list':
    case 'notification_open':
    case 'notification_jump_to_unread':
    case 'notification_mark_read':
    case 'notifications_clear':
      // The renderer owns the inbox shown in the side panel.
      return inbox(q)
    case 'chat':
      // Chat tabs live in the renderer, which replies in GTK's shapes.
      if (typeof q.request?.op !== 'string') return fail()
      return chat(q.request)
    default:
      return { error: { code: 'unimplemented', message: 'Unsupported desktop request' } }
  }
}
function control(layout, send, post, pages, stableEndpoint, cliToken) {
  const win = process.platform === 'win32'
  const dir = win || stableEndpoint ? null : fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-'))
  const endpoint =
    stableEndpoint ||
    (win ? '\\\\.\\pipe\\flowmux-' + randomUUID() : path.join(dir, 'desktop.sock'))
  const pending = new Map()
  const create = (spec, encode) => wait(encode, (request) => send({ op: 'create', request, spec }))
  const terminal = (spec, encode) =>
    wait(encode, (request) => post({ terminal: { ...spec, request } }))
  const inbox = ({ verb, unread_only, notification_id }) =>
    wait(
      (e) => e.value,
      (request) =>
        post({ notices: { request, verb, unread_only: unread_only === true, notification_id } }),
    )
  const chat = (request) =>
    wait(
      (e) => ({ chat: { value: e.value } }),
      (id) => post({ chatControl: { id, request } }),
      30000,
    )
  async function web(query, id, pinned, options) {
    const invoke = (op, q, selector) =>
      wait(
        (e) => e.value,
        (request) => send({ op, request, query: q, selector }),
      )
    const valid = (popup) => {
      const owner = layout()
        ?.spaces.flatMap((w) => leaves(w.root))
        .find((p) => p.id === query.pane)
      return (
        owner &&
        (pinned || owner.content.active === id || (popup && owner.content.active === popup)) &&
        owner.content.surfaces.some((t) => t.id === id && t.kind.type === 'browser')
      )
    }
    try {
      const { token, ...q } = query
      if (!id) {
        const address = new URL(q.url)
        if (!['https:', 'http:'].includes(address.protocol) && address.href !== 'about:blank')
          throw Error('Use HTTP or HTTPS')
        const opened = await invoke('browserOpen', { ...q, url: address.href })
        if (opened.error) return opened
        return { browser_pane_opened: opened }
      }
      return await pages.remote(id, q, valid, options, (selector, packet = q) =>
        invoke('browserScript', packet, selector),
      )
    } catch (e) {
      return { error: { code: 'invalid_argument', message: e.message } }
    }
  }
  function closeTarget(spec, check) {
    if (check && Array.from(pending.values()).some((item) => item.closing))
      return { error: { code: 'busy', message: 'Another close request is under review' } }
    return wait(
      () => 'ok',
      (request) => {
        if (!check) return send({ op: 'checkedClose', request, ...spec })
        pending.get(request).closing = spec
        post({ checkClose: { request, ...spec } })
      },
      check ? 120000 : 10000,
    )
  }
  function confirmClose({ request, failure }) {
    const item = pending.get(request)
    if (!item?.closing) return
    const spec = item.closing
    delete item.closing
    if (failure) return complete({ created: request, failure })
    send({ op: 'checkedClose', request, ...spec })
  }
  function wait(encode, dispatch, duration = 10000) {
    if (pending.size >= 32) return { error: { code: 'busy', message: 'Too many pending requests' } }
    return new Promise((resolve) => {
      const request = randomUUID()
      const timer = setTimeout(
        () => complete({ created: request, failure: 'No response from terminal host' }),
        duration,
      )
      pending.set(request, { resolve, encode, timer })
      dispatch(request)
    })
  }
  function complete(event) {
    const item = pending.get(event.created)
    if (!item) return
    pending.delete(event.created)
    clearTimeout(item.timer)
    if (item.closing) post({ expireClose: event.created })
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
          if (
            win &&
            (['pane_read_screen', 'pane_send_keys', 'pane_close', 'surface_close'].includes(
              q.verb,
            ) ||
              String(q.verb).startsWith('browser_')) &&
            (!cliToken || q.token !== cliToken)
          ) {
            socket.end(
              JSON.stringify({
                id,
                kind: 'response',
                error: { code: 'invalid_argument', message: 'Run inside a Flowmux terminal' },
              }) + '\n',
            )
            return
          }
          if (
            String(q.verb).startsWith('browser_') ||
            ['pane_close', 'surface_close'].includes(q.verb)
          )
            socket.setTimeout(125000)
          const result = await answer(
            q,
            layout(),
            send,
            post,
            pages,
            create,
            terminal,
            web,
            closeTarget,
            inbox,
            chat,
          )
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
    listHosted: () =>
      wait(
        (e) => e.value,
        (request) => send({ op: 'listHosted', request }),
      ),
    attachHosted: (target) =>
      wait(
        (e) => e.value,
        (request) => send({ op: 'attachHosted', request, target }),
      ),
    assignTeam: (source, tasks) =>
      wait(
        (event) => event.value,
        (request) => send({ op: 'assignTeam', request, source, tasks }),
      ),
    branchChat: (source) =>
      wait(
        (e) => e.value,
        (request) => send({ op: 'chatBranch', request, source }),
      ),
    complete,
    confirmClose,
    close() {
      for (const created of pending.keys()) complete({ created, failure: 'Application closed' })
      server.close(() => {
        if (dir) fs.rmdir(dir, () => {})
      })
    },
  }
}
module.exports = { control, answer }
