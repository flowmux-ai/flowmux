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
// GTK keeps one connection state per SSH workspace. Here each SSH tab owns
// its OpenSSH client, so the state is derived from the workspace's SSH tabs:
// any tab that printed the login marker is "connected", any other live tab is
// "connecting", and no live tab is "disconnected". A legacy destination-only
// tab has no marker and reports "connected" while it runs. A state the host
// reported through `sshState` replaces the derived one. "generation" counts
// connect and disconnect requests and reported new logins.
async function sshStatus(w, layout, ports, s, state) {
  const tabs = leaves(w.root)
    .flatMap((p) => p.content.surfaces)
    .filter((t) => layout.ssh?.[t.id])
  const ready = (t) => layout.ssh_ready?.includes(t.id) || typeof w.ssh === 'string'
  const live = tabs.filter((t) => layout.pids?.[t.id])
  const forwards = await ports({ workspace: w.id, action: 'list' })
  return {
    workspace: w.id,
    state:
      state ??
      s.reported?.state ??
      (live.some(ready)
        ? 'connected'
        : live.length || Date.now() < s.connecting
          ? 'connecting'
          : 'disconnected'),
    generation: s.generation ?? 0,
    error: s.reported?.error ?? null,
    tabs: Object.fromEntries(
      tabs.map((t) => [t.id, !layout.pids?.[t.id] ? 'exited' : ready(t) ? 'running' : 'starting']),
    ),
    forwards: forwards.map((f) => ({
      id: f.id,
      remote_port: f.remote_port,
      local_port: f.local_port,
      active: f.local_port != null,
    })),
  }
}
// `flowmuxctl ssh …`, replying in GTK's shapes and error messages.
async function sshAnswer(r, layout, send, ssh) {
  if (r.op === 'create') {
    const { target, cwd, tmux } = r.config ?? {}
    // The host rejects a mistyped line without replying, so check every field
    // here and fail as GTK does when a request does not deserialize.
    if (
      typeof r.request_id !== 'string' ||
      typeof target?.host !== 'string' ||
      [target.user, target.identity_file, target.config_file, cwd, r.name].some(
        (v) => v != null && typeof v !== 'string',
      ) ||
      (target.port != null &&
        (!Number.isInteger(target.port) || target.port < 1 || target.port > 65535)) ||
      (r.command != null &&
        (!Array.isArray(r.command) || r.command.some((a) => typeof a !== 'string')))
    )
      return { error: { code: 'invalid_argument', message: 'Invalid SSH workspace request' } }
    if (r.command?.some((a) => a.includes('\0'))) throw Error('Command contains a NUL byte')
    const host = target.host.includes(':') ? '[' + target.host + ']' : target.host
    return ssh.create(r.request_id, {
      ssh: {
        host: target.user ? target.user + '@' + host : host,
        port: target.port ?? null,
        identity_file: target.identity_file ?? null,
        config_file: target.config_file ?? null,
        cwd: cwd ?? null,
        tmux: tmux === true,
      },
      name: r.name ?? null,
      command: r.command ?? [],
    })
  }
  const w = layout?.spaces.find((w) => w.id === r.workspace)
  if (!w) throw Error('Workspace not found')
  if (!w.ssh) throw Error('Target is not an SSH workspace')
  const ports = (q) => ssh.ports({ ...q, workspace: w.id })
  const tabs = leaves(w.root)
    .flatMap((p) => p.content.surfaces)
    .filter((t) => layout.ssh?.[t.id])
  const s = ssh.states.get(w.id) ?? {}
  ssh.states.set(w.id, s)
  switch (r.op) {
    case 'status':
      return sshStatus(w, layout, ports, s)
    case 'connect':
      // The replies below precede the host's next layout, so they state the
      // outcome of the request just sent, as GTK's reply does. Until that
      // layout arrives a second connect would open another tab, so it is
      // refused while the first is connecting, as in GTK.
      // ponytail: the guard lapses after 10 s, as host requests do, or on disconnect.
      if (tabs.some((t) => layout.pids?.[t.id]) || Date.now() < s.connecting)
        throw Error('Disconnect before reconnecting')
      s.connecting = Date.now() + 10000
      s.generation = (s.generation ?? 0) + 1
      delete s.reported
      if (!tabs.length) send({ op: 'new', pane: w.focus })
      else for (const t of tabs) send({ op: 'reconnectSsh', id: t.id })
      return sshStatus(w, layout, ports, s, 'connecting')
    case 'disconnect':
      delete s.connecting
      delete s.reported
      s.generation = (s.generation ?? 0) + 1
      send({ op: 'disconnectSsh', workspace: w.id })
      return sshStatus(w, { ...layout, pids: {}, ssh_ready: [] }, ports, s)
    case 'forward_add': {
      const { id, remote_port, local_port, https } = r.spec ?? {}
      await ports({ action: 'add', id, remote_port, local_port, https })
      return sshStatus(w, layout, ports, s)
    }
    case 'forward_remove':
      await ports({ action: 'remove', id: r.id })
      return sshStatus(w, layout, ports, s)
    case 'preview':
      return ports({ action: 'preview', id: r.id })
  }
  throw Error('Unsupported SSH request')
}
function answer(
  q,
  layout,
  send,
  post,
  pages,
  create,
  terminal,
  web,
  closeTarget,
  inbox,
  chat,
  ssh,
  handoff,
  integrations,
) {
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
    case 'desktop_integrations':
      if (!integrations) return fail()
      return integrations(q).then(
        (integrations) => ({ integrations }),
        (e) => ({ error: { code: 'invalid_argument', message: e.message } }),
      )
    case 'ping':
      return 'pong'
    case 'agent_view_open': {
      if (!handoff) return { error: { code: 'unimplemented', message: 'Agent Host unavailable' } }
      const workspace = spaces.find((w) => leaves(w.root).includes(pane))
      if (!workspace || !pane || typeof q.instance !== 'string') return fail()
      return handoff
        .openView(q.instance, q.expected_attachment, { workspace: workspace.id, pane: q.pane })
        .then(
          (id) => ({ surface_created: { pane: q.pane, id } }),
          (e) => ({ error: { code: 'invalid_argument', message: e.message } }),
        )
    }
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
      ) {
        if (!pane?.content.surfaces.some((t) => t.id === id && t.kind.type === 'chat')) return fail()
        const message = 'This pane shows a chat. Use `flowmux chat send` and `flowmux chat read`.'
        return { error: { code: 'invalid_argument', message } }
      }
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
    case 'ssh':
      if (typeof q.request?.op !== 'string' || !ssh) return fail()
      // GTK reports every SSH failure as an internal error. A status reply
      // carries its own "error" text, so only a coded error is a failure.
      return sshAnswer(q.request, layout, send, ssh).then(
        (value) => (value?.error?.code ? value : { ssh: { value } }),
        (e) => ({ error: { code: 'internal', message: e.message } }),
      )
    default:
      return { error: { code: 'unimplemented', message: 'Unsupported desktop request' } }
  }
}
function control(layout, send, post, pages, stableEndpoint, cliToken, sshPorts, getHandoff, integrations, resolveChat) {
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
    request.op === 'resolve_session' ? resolveChat(request).then(
      value => ({ chat: { value } }),
      e => ({ error: { code: 'not_found', message: e.message } }),
    ) : wait(
      (e) => ({ chat: { value: e.value } }),
      (id) => post({ chatControl: { id, request } }),
      30000,
    )
  // A repeated request_id names the same workspace, as GTK's Create is idempotent.
  const sshCreated = new Map()
  const ssh = {
    ports: sshPorts,
    states: new Map(),
    async create(key, spec) {
      const first = !sshCreated.has(key)
      if (first)
        sshCreated.set(
          key,
          wait(
            (e) => e.workspace,
            (request) => send({ op: 'createSsh', request, ...spec }),
          ),
        )
      const workspace = await sshCreated.get(key)
      if (workspace?.error) {
        sshCreated.delete(key)
        return workspace
      }
      return first ? { workspace, state: 'connecting' } : { workspace }
    },
  }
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
    let bytes = 0
    socket.setTimeout(15000, () => socket.destroy())
    socket
      .setEncoding('utf8')
      .on('error', () => {})
      .on('data', async (chunk) => {
        bytes += Buffer.byteLength(chunk)
        if (bytes > 1024 * 1024) return socket.destroy()
        buffer += chunk
        const end = buffer.indexOf('\n')
        if (end < 0) return
        socket.pause()
        try {
          const { id, kind, ...q } = JSON.parse(buffer.slice(0, end))
          if (bytes > 65536 && !(q.verb === 'chat' && q.request?.op === 'send'))
            return socket.destroy()
          if (kind !== 'request' || !Number.isSafeInteger(id)) return socket.destroy()
          if (
            win &&
            (['desktop_integrations', 'pane_read_screen', 'pane_send_keys', 'pane_close', 'surface_close', 'ssh', 'chat'].includes(q.verb) ||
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
            ['desktop_integrations', 'pane_close', 'surface_close', 'ssh', 'chat', 'agent_view_open'].includes(q.verb)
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
            ssh,
            getHandoff?.(),
            win ? integrations : undefined,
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
    createTerminal: (spec) => create(spec, (event) => event.surface),
    sendKeys: (id, keys) => terminal({ id, keys }, () => null),
    controlHosted: (action) =>
      wait(
        (e) => e.value,
        (request) => send({ op: 'controlHosted', request, action }),
      ),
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
    openTab: (command) =>
      wait(
        (e) => e.value,
        (request) => send({ ...command, request }),
      ),
    branchChat: (source) =>
      wait(
        (e) => e.value,
        (request) => send({ op: 'chatBranch', request, source }),
      ),
    complete,
    confirmClose,
    // The host's SSH reports: `sshState(workspace, { state: 'failed', error })`
    // when the workspace's login fails or stops answering, and
    // `sshState(workspace, null)` when a new login starts, including one the
    // side panel started. A reported state is replied until then.
    sshState(workspace, report) {
      const s = ssh.states.get(workspace) ?? {}
      ssh.states.set(workspace, s)
      delete s.connecting
      if (report) s.reported = { state: report.state, error: report.error ?? null }
      else {
        delete s.reported
        s.generation = (s.generation ?? 0) + 1
      }
    },
    close() {
      for (const created of pending.keys()) complete({ created, failure: 'Application closed' })
      server.close(() => {
        if (dir) fs.rmdir(dir, () => {})
      })
    },
  }
}
module.exports = { control, answer }
