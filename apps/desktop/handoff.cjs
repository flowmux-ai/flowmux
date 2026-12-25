// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs')
const path = require('node:path')
const { createHash } = require('node:crypto')
const delay = require('node:timers/promises').setTimeout

// The renderer gets an opaque selection, never a command, socket or lease.
function selection(a) {
  const k = a.attachment?.key
  return createHash('sha256')
    .update(JSON.stringify([a.instance, a.epoch, k?.lease, k?.generation]))
    .digest('hex')
}

function describe(a, pids) {
  const link = a.attachment
  const moving = !!link
  const provider = a.presence?.provider || a.provider
  const local = link && Object.keys(pids).find((id) => pids[id] === link.relay_pid)
  const ready = !moving || link.ready === true
  return {
    key: selection(a),
    provider,
    detail: a.presence?.detail,
    sessionId: a.presence?.sessionId,
    // Without hooks only the process is known.
    state: !a.presence || a.presence.status === 'unknown' ? 'running' : a.presence.status || 'idle',
    outcome: a.presence?.outcome,
    epoch: a.epoch,
    notices: a.notices || [],
    label: a.label,
    cwd: a.cwd,
    instance: a.instance,
    local,
    shell: !!a.shell && (!a.presence || !!a.view),
    moving,
    ready: ready && a.state === 'running',
    force: !!a.force,
    stopping: a.state === 'stopping',
    status: a.state === 'stopping' ? 'Stopping…' : !ready
      ? 'Connecting'
      : !link
        ? 'Running · Background'
        : a.view?.visible || local
          ? 'Running · Visible'
          : 'Running · Open',
  }
}

function stopTarget(agents, key, force) {
  const a = agents.find((row) => selection(row) === key)
  if (!a || (force ? !a.force : a.state !== 'running'))
    throw Error('Agent state changed. Check Agents before retrying.')
  return { type: 'stop', binding: { instance: a.instance, epoch: a.epoch }, force }
}

function target(agents, key, destination) {
  const a = agents.find((a) => selection(a) === key)
  if (!a || a.state !== 'running')
    throw Error("The agent's view changed. Choose its destination again.")
  const { instance, epoch, cwd, label, attachment } = a
  const old = attachment?.key
  if (
    attachment &&
    (!attachment.ready ||
      old?.instance !== instance ||
      old.epoch !== epoch ||
      !old.lease ||
      !Number.isSafeInteger(old.generation) ||
      old.generation < 1)
  )
    throw Error('The previous view is still attaching.')
  if (destination !== null && (!destination?.pane || !destination.workspace))
    throw Error('Choose a local terminal pane again.')
  return {
    binding: { instance, epoch },
    cwd,
    label,
    replace: old && { lease: old.lease, generation: old.generation },
    destination: destination && { workspace: destination.workspace, pane: destination.pane },
  }
}

// A CLI open without a lease may only claim a background session. Explicit
// moves name the exact view observed by the caller, including its host epoch.
function requestedKey(agents, instance, expected) {
  const agent = agents.find((a) => a.instance === instance)
  if (!agent) throw Error('No such running agent')
  const key = agent.attachment?.key
  if (expected == null) {
    if (agent.attachment) throw Error('Already displayed. Move the session from Agents.')
  } else if (
    !key ||
    ['instance', 'epoch', 'lease', 'generation'].some((k) => key[k] !== expected[k])
  ) {
    throw Error("The agent's view changed. Choose its destination again.")
  }
  return selection(agent)
}

function monitor({ binary, layout, publish, list, open, visible }) {
  if (process.platform === 'win32' || !binary || !fs.existsSync(binary)) return
  const dir = path.dirname(fs.realpathSync(binary))
  const cli = [path.join(dir, 'cli/flowmuxctl'), path.join(dir, 'flowmuxctl')].find((p) =>
    fs.existsSync(p),
  )
  if (!cli) return
  let pending,
    timer,
    stopped = false,
    attaching = false,
    last = '[]'
  async function read() {
    const agents = await list()
    if (agents?.error) throw Error(agents.error.message)
    const pids = layout()?.pids || {}
    const rows = agents.map((a) => describe(a, pids))
    update(rows)
    return { agents, rows }
  }
  let locals = []
  function update(rows) {
    const data = JSON.stringify(rows)
    if (!stopped && last !== data) {
      last = data
      locals = rows.flatMap((row) => (row.local ? [row.local] : []))
      publish({ hosted: rows })
    }
  }
  async function refresh() {
    if (stopped || pending || attaching) return
    clearTimeout(timer)
    let active = false
    pending = (async () => {
      if (!visible()) return
      active = (await read()).rows.length > 0
    })().catch(() => update([]))
    await pending
    pending = null
    if (!stopped) timer = setTimeout(refresh, active ? 3000 : 8000)
  }
  async function attach(resolveKey, destination, cli = false) {
    if (stopped || attaching) throw Error('A session transfer is already in progress.')
    attaching = true
    try {
      await pending
      const { agents, rows } = await read()
      const key = resolveKey(agents)
      const row = rows.find((r) => r.key === key)
      if (row?.local) {
        if (cli) throw Error('Already displayed in this desktop.')
        return row.local
      }
      const request = target(agents, key, destination)
      if (stopped) throw Error('Desktop closed')
      const id = await open(request)
      if (id?.error) throw Error(id.error.message)
      // PTY spawn precedes the Host's first-frame acknowledgement. Wait
      // until the new relay actually owns input before reporting success.
      for (let i = 0; i < 18 && !stopped; i++) {
        await delay(120)
        if (!layout()?.pids[id]) break
        const next = await read()
        if (next.rows.some((r) => r.instance === row.instance && r.local === id && r.ready))
          return id
      }
      throw Error("The agent's view changed. Check the Agents list before trying again.")
    } finally {
      attaching = false
      refresh()
    }
  }
  return {
    refresh,
    reconcile(pids) {
      if (locals.some((id) => !pids[id])) refresh()
    },
    attach: (key, destination) => attach(() => key, destination),
    openView(instance, expected, destination) {
      return attach((agents) => requestedKey(agents, instance, expected), destination, true)
    },
    close() {
      stopped = true
      clearTimeout(timer)
    },
  }
}
module.exports = { stopTarget, monitor, describe, target, selection, requestedKey }
