// SPDX-License-Identifier: GPL-3.0-or-later
// Read an agent's models and reasoning efforts before a chat starts, as GTK's
// chat_runtime read_catalog (codex.rs) and boot (claude.rs) do.
const { spawn } = require('node:child_process')
const { createInterface } = require('node:readline')
const { chatEnv, program } = require('./chat.cjs')

const text = (v) => (typeof v === 'string' ? v : '')
const entry = (id, label, description, efforts, effort) => ({
  id,
  label: text(label) || id,
  description: text(description),
  efforts,
  effort: text(effort) || null,
})
function codexModels(pages) {
  return pages
    .flatMap((page) => (Array.isArray(page?.data) ? page.data : []))
    .filter((m) => m?.hidden !== true && text(m?.model))
    .map((m) => ({
      ...entry(
        m.model,
        m.displayName,
        m.description,
        (Array.isArray(m.supportedReasoningEfforts) ? m.supportedReasoningEfforts : [])
          .map((e) => text(e?.reasoningEffort))
          .filter(Boolean),
        m.defaultReasoningEffort,
      ),
      default: m.isDefault === true,
    }))
}
function claudeModels(models) {
  return (Array.isArray(models) ? models : [])
    .filter((m) => text(m?.value))
    .map((m) => ({
      ...entry(
        m.value,
        m.displayName,
        m.description,
        (Array.isArray(m.supportedEffortLevels) ? m.supportedEffortLevels : []).filter((e) =>
          text(e),
        ),
      ),
      default: m.value === 'default',
    }))
}
// Resolves to { models: [...] }; agents without a catalog resolve to { models: [] }.
function chatCatalog(provider, cwd, spawnChild = spawn, timeout = 20000) {
  if (provider !== 'codex' && provider !== 'claude') return Promise.resolve({ models: [] })
  return new Promise((resolve, reject) => {
    const bin = program(provider)
    const args =
      provider === 'codex'
        ? ['app-server']
        : ['-p', '--input-format', 'stream-json', '--output-format', 'stream-json', '--verbose']
    const child = spawnChild(bin.shell ? `"${bin.file}"` : bin.file, args, {
      cwd,
      windowsHide: true,
      stdio: ['pipe', 'pipe', 'ignore'],
      env: chatEnv(provider),
      ...(bin.shell ? { shell: true } : {}),
    })
    let done = false
    const finish = (error, models) => {
      if (done) return
      done = true
      clearTimeout(timer)
      child.stdin.end()
      child.kill()
      if (error) reject(Error(error))
      else resolve({ models })
    }
    const timer = setTimeout(() => finish('The agent did not report its settings.'), timeout)
    const send = (packet) => child.stdin.write(JSON.stringify(packet) + '\n')
    child.on('error', (e) => finish(e.message))
    child.stdin.on('error', (e) => finish(e.message))
    child.on('close', () => finish('The agent connection ended during setup.'))
    const pages = []
    createInterface({ input: child.stdout }).on('line', (line) => {
      let event
      try {
        event = JSON.parse(line)
      } catch {
        return
      }
      if (provider === 'claude') {
        const r = event?.type === 'control_response' && event.response
        if (!r || r.request_id !== 'catalog') return
        if (r.subtype !== 'success') return finish(text(r.error) || 'Claude initialization failed')
        return finish(null, claudeModels(r.response?.models))
      }
      if (event?.id === 1) {
        if (event.error) return finish(text(event.error.message) || 'Codex initialization failed')
        send({ method: 'initialized', params: {} })
        send({ id: 2, method: 'model/list', params: { limit: 100, includeHidden: false } })
      } else if (event?.id >= 2) {
        if (event.error) return finish(text(event.error.message) || 'Codex has no model list')
        pages.push(event.result)
        const next = event.result?.nextCursor
        // Read at most 8 pages, as GTK does.
        if (next && pages.length < 8)
          send({
            id: event.id + 1,
            method: 'model/list',
            params: { cursor: next, limit: 100, includeHidden: false },
          })
        else finish(null, codexModels(pages))
      }
    })
    if (provider === 'claude')
      send({
        type: 'control_request',
        request_id: 'catalog',
        request: { subtype: 'initialize', hooks: {} },
      })
    else
      send({
        id: 1,
        method: 'initialize',
        params: {
          clientInfo: {
            name: 'flowmux',
            title: 'Flowmux',
            version: require('./package.json').version,
          },
          capabilities: { experimentalApi: true },
        },
      })
  })
}
module.exports = { chatCatalog, codexModels, claudeModels }
