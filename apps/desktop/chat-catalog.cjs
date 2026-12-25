// SPDX-License-Identifier: GPL-3.0-or-later
// Read an agent's models and reasoning efforts before a chat starts, as GTK's
// chat_runtime read_catalog (codex.rs) and boot (claude.rs) do.
const { spawn } = require('node:child_process')
const { createInterface } = require('node:readline')
const { providers, agentDirectory, chatEnv, program, killChild } = require('./chat.cjs')
const acpChat = require('./acp.cjs')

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
      ...codexSpeeds(m),
    }))
}
// Codex's service tiers are a model's speeds, after a Standard without a tier (codex.rs).
function codexSpeeds(m) {
  const tiers = (Array.isArray(m.serviceTiers) ? m.serviceTiers : [])
    .filter((t) => text(t?.id))
    .map((t) => ({ id: t.id, label: text(t.name) || t.id, description: text(t.description) }))
  if (!tiers.length) return { speeds: [], speed: null }
  return {
    speeds: [
      { id: 'default', label: 'Standard', description: "Codex's standard service tier." },
      ...tiers,
    ],
    speed: text(m.defaultServiceTier) || 'default',
  }
}
// Codex's own CLI starts with the configured model, effort and speed (apply_config).
function codexConfig(models, config) {
  const model = text(config?.model)
  if (models.some((m) => m.id === model)) for (const m of models) m.default = m.id === model
  const effort = text(config?.model_reasoning_effort)
  const tier = text(config?.service_tier).toLowerCase()
  for (const m of models) {
    if (m.efforts.includes(effort)) m.effort = effort
    // The config can name a tier as its label does, such as `fast` for `priority`.
    const speed = m.speeds.find((s) => s.id === tier || s.label.toLowerCase() === tier)
    if (tier && speed) m.speed = speed.id
  }
  return models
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
// GTK's static Access menus for Codex and Claude (chat_runtime codex.rs, claude.rs).
const fixedAccess = {
  codex: [
    'workspace',
    ['read-only', 'Read-only', 'Read files. Write and elevation requests are disabled.'],
    [
      'workspace',
      'Workspace',
      'Write in the working directory. Other actions can request approval.',
    ],
    ['full-access', 'Full Access', 'Run with full filesystem and network access for this chat.'],
  ],
  claude: [
    'default',
    ['default', 'Ask', "Use Claude's permission rules and ask for tools that require approval."],
    ['plan', 'Plan', 'Explore files and prepare a plan.'],
    ['acceptEdits', 'Accept edits', "Allow file edits under Claude's rules. Other tools may ask."],
    ['bypassPermissions', 'Full Access', 'Bypass Claude permission prompts for this session.'],
  ],
}
const choice = (id, label, description) => ({
  id,
  label: text(label) || id,
  description: text(description),
  elevated: acpChat.elevated({ id, name: label }),
})
const menu = (current, choices) => ({ current: text(current) || null, choices })
// Match OrchestratorCatalog::from_agy. ACP advertises the model IDs in
// configOptions and the role-specific effort names in availableModels.
function roleCatalog(models, available) {
  if (!Array.isArray(available)) return
  const planner = [],
    executor = []
  const order = ['none', 'low', 'medium', 'high', 'xhigh']
  for (const [family, target, canExecute] of [
    ['gemini-4-hydrogen', '', true],
    ['gemini-4-neon', 'gemini-pro-orchestrator-neon', true],
    ['gemini-4-carbon', 'gemini-pro-orchestrator', false],
    ['claude-opus-', 'gemini-pro-orchestrator-argon', false],
    ['claude-sonnet-', '', true],
  ]) {
    for (const { id, label } of models.filter((m) => m.id.startsWith(family))) {
      const levels = available.flatMap((v) => {
        const name = text(v?.name)
        if (!name.startsWith(label + ' (') || !name.endsWith(')')) return []
        const effort = name.slice(label.length + 2, -1)
        return [{ id: name, label: effort }]
      })
      if (!levels.length) continue
      const rank = (v) => order.indexOf(v.label.toLowerCase()) + 1 || 99
      levels.sort((a, b) => rank(a) - rank(b))
      const current = (levels.find((v) => v.label.toLowerCase() === 'high') || levels.at(-1)).id
      if (target && models.some((m) => m.id === target))
        planner.push({ id: target, label, levels, current })
      if (canExecute) executor.push({ id, label, levels, current })
    }
  }
  if (planner.length && executor.length) return { planner, executor }
}

function checkedRoles(catalog, model, { planner, executor }) {
  const roles = catalog.orchestrator
  if (
    !roles?.planner.some((p) => p.id === model && p.levels.some((v) => v.id === planner)) ||
    !roles.executor.some((e) => e.levels.some((v) => v.id === executor))
  )
    throw Error('Choose available Antigravity planner and executor settings.')
  return { planner, executor }
}

// ACP agents report their menus in session/new, as GTK's acp.rs reads them:
// configOptions first, then the older models and modes fields.
function acpCatalog(result, provider) {
  let models, access, efforts
  for (const config of Array.isArray(result?.configOptions) ? result.configOptions : []) {
    const choices = (Array.isArray(config?.options) ? config.options : [])
      .flatMap((o) => (Array.isArray(o?.options) ? o.options : [o]))
      .filter((o) => text(o?.value))
      .map((o) => choice(o.value, o.name, o.description))
    if (!text(config?.id) || !choices.length) continue
    const found = menu(config.currentValue, choices)
    if (config.category === 'model') models = found
    else if (config.category === 'mode') access = found
    else if (['thought_level', 'model_config'].includes(config.category) && !efforts)
      efforts = found
  }
  const legacy = (data, list, current, id) =>
    menu(
      data?.[current],
      (Array.isArray(data?.[list]) ? data[list] : [])
        .filter((v) => text(v?.[id]))
        .map((v) => choice(v[id], v.name, v.description)),
    )
  models ??= legacy(result?.models, 'availableModels', 'currentModelId', 'modelId')
  access ??= legacy(result?.modes, 'availableModes', 'currentModeId', 'id')
  // Antigravity's Full Access restarts it with --dangerously-skip-permissions.
  if (provider === 'agy') {
    if (!access.choices.length) {
      access.choices.push(
        choice(
          'default',
          'Default',
          'Ask before edits and commands, per your permission settings.',
        ),
      )
      access.current = 'default'
    }
    if (!access.choices.some((c) => c.id === 'full-access'))
      access.choices.push(
        choice(
          'full-access',
          'Full Access',
          'Bypass Antigravity permission prompts for this chat.',
        ),
      )
  }
  return {
    orchestrator:
      provider === 'agy' ? roleCatalog(models.choices, result?.models?.availableModels) : undefined,
    models: models.choices.map((m) => ({
      ...m,
      efforts: [],
      default: m.id === models.current,
      ...(provider === 'agy' && m.id.startsWith('gemini-pro-orchestrator')
        ? { managesEffort: true }
        : {}),
    })),
    efforts: efforts?.choices.map((e) => e.id) || [],
    effort: efforts?.current,
    access,
  }
}
// Resolves to { models, efforts, access }. Each model lists its own efforts;
// `efforts` is the agent-wide list an ACP agent reports.
async function chatCatalog(provider, cwd, spawnChild = spawn, timeout = 20000) {
  if (!providers.includes(provider)) throw Error('Unknown chat agent')
  const env = chatEnv(provider, process.env, { agentDir: await agentDirectory(provider) })
  if (provider === 'cline') return clineCatalog(cwd, spawnChild, Math.min(timeout, 5000), env)
  const acp = Object.hasOwn(acpChat.names, provider)
  const args = acp
    ? acpChat.acpArguments(provider, env)
    : Promise.resolve(
        provider === 'codex'
          ? ['app-server']
          : ['-p', '--input-format', 'stream-json', '--output-format', 'stream-json', '--verbose'],
      )
  return args
    .then((args) => read(provider, acp, args, cwd, spawnChild, timeout, env))
    .then(async (catalog) => {
      // Keep ACP's actual default so a different saved choice is sent explicitly.
      if (provider === 'agy' && catalog.models.some((m) => m.managesEffort)) {
        try {
          const file = require('node:path').join(
            require('node:os').homedir(),
            '.gemini',
            'antigravity-cli',
            'settings.json',
          )
          const prefs = JSON.parse(await require('node:fs/promises').readFile(file, 'utf8'))
          const saved = prefs.model
          const match = catalog.models.find(
            (m) => m.managesEffort && (saved === m.id || saved === m.label),
          )
          if (match) catalog.preferredModel = match.id
          for (const [role, choices] of Object.entries(catalog.orchestrator || {})) {
            const value = prefs.orchestrator?.[role]
            const choice = choices.find((m) => m.levels.some((v) => v.id === value))
            if (!choice) continue
            choice.current = value
            choice.preferred = true
            if (match && role === 'planner') catalog.preferredModel = choice.id
          }
        } catch {
          // Missing, unreadable or outdated CLI preferences leave the ACP choice intact.
        }
      }
      return catalog
    })
}
// Cline has no settings RPC. Match GTK's capability probe without starting a session.
function clineCatalog(cwd, spawnChild, timeout, env) {
  return new Promise((resolve, reject) => {
    const cline = require('./cline.cjs')
    const bin = cline.directProgram(program('cline'), program('node'))
    const child = spawnChild(bin.file, [...bin.prefix, '--help'], {
      cwd,
      windowsHide: true,
      stdio: ['pipe', 'pipe', 'pipe'],
      env,
      detached: process.platform !== 'win32',
    })
    let output = '',
      done = false
    const finish = async (error) => {
      if (done) return
      done = true
      clearTimeout(timer)
      // Windows taskkill runs asynchronously. Finish cleanup before a retry.
      await cline.killTree(child)
      if (error) reject(Error(error))
      else
        resolve({
          models: [],
          efforts: [],
          access: menu(null, []),
          ...(/(?:^|\s)--acp(?:[\s,=]|$)/.test(output) ? { clineAcp: true } : {}),
        })
    }
    const timer = setTimeout(() => finish('Cline did not report its chat capabilities.'), timeout)
    const read = (chunk) => {
      if (done) return
      output += chunk.toString()
      if (output.length > 256 * 1024) finish('Cline help output is too large.')
    }
    child.stdout.on('data', read)
    child.stderr.on('data', read)
    child.on('error', (error) => finish(error.message))
    child.stdin.on('error', (error) => finish(error.message))
    child.once('close', (code) =>
      finish(
        code === 0 && /(?:^|\s)--(?:json|acp)(?:[\s,=]|$)/.test(output)
          ? null
          : 'This Cline CLI does not support ACP or JSON chat.',
      ),
    )
    child.stdin.end()
  })
}
const CONFIG = 100
function read(provider, acp, args, cwd, spawnChild, timeout, env) {
  return new Promise((resolve, reject) => {
    const bin = program(acpChat.programs[provider] || provider)
    const child = spawnChild(bin.shell ? `"${bin.file}"` : bin.file, args, {
      cwd,
      windowsHide: true,
      stdio: ['pipe', 'pipe', 'ignore'],
      env,
      ...(bin.shell ? { shell: true } : {}),
    })
    let done = false
    const finish = (error, catalog) => {
      if (done) return
      done = true
      clearTimeout(timer)
      child.stdin.end()
      killChild(child, bin.shell)
      if (error) return reject(Error(error))
      if (fixedAccess[provider]) {
        const [current, ...rows] = fixedAccess[provider]
        catalog = {
          efforts: [],
          ...catalog,
          access: menu(
            current,
            rows.map((r) => choice(...r)),
          ),
        }
      }
      resolve(catalog)
    }
    const timer = setTimeout(() => finish('The agent did not report its settings.'), timeout)
    const send = (packet) =>
      child.stdin.write(JSON.stringify(acp ? { jsonrpc: '2.0', ...packet } : packet) + '\n')
    child.on('error', (e) => finish(e.message))
    child.stdin.on('error', (e) => finish(e.message))
    child.on('close', () => finish('The agent connection ended during setup.'))
    const pages = []
    let claude, commands
    const settled = (r) => {
      const ok = r?.subtype === 'success'
      const effort = ok ? text(r.response?.applied?.effort) || null : null
      finish(null, { models: claude.map((m) => ({ ...m, efforts: ok ? m.efforts : [], effort })), commands })
    }
    createInterface({ input: child.stdout }).on('line', (line) => {
      let event
      try {
        event = JSON.parse(line)
      } catch {
        return
      }
      if (provider === 'claude') {
        const r = event?.type === 'control_response' && event.response
        if (r?.request_id === 'settings') return settled(r)
        if (!r || r.request_id !== 'catalog') return
        if (r.subtype !== 'success') return finish(text(r.error) || 'Claude initialization failed')
        claude = claudeModels(r.response?.models)
        commands = require('./chat-commands.cjs').catalog(r.response?.commands)
        if (!claude.some((m) => m.efforts.length)) return finish(null, { models: claude, commands })
        // Effort is the session's; without Claude's settings no level is confirmed.
        setTimeout(settled, 3000).unref()
        return send({
          type: 'control_request',
          request_id: 'settings',
          request: { subtype: 'get_settings' },
        })
      }
      if (event?.method || event?.id == null) return
      // A failed config/read leaves the models' own defaults, as in GTK.
      if (event.id === CONFIG)
        return finish(null, { models: codexConfig(codexModels(pages), event.result?.config) })
      if (event.error) return finish(text(event.error.message) || 'The agent refused setup')
      if (acp) {
        if (event.id === 1) {
          if (event.result?.protocolVersion !== 1)
            return finish('This agent requires an unsupported ACP protocol version.')
          send({ id: 2, method: 'session/new', params: { cwd, mcpServers: [] } })
        } else if (event.id === 2) finish(null, acpCatalog(event.result, provider))
      } else if (event.id === 1) {
        send({ method: 'initialized', params: {} })
        send({ id: 2, method: 'model/list', params: { limit: 100, includeHidden: false } })
      } else {
        pages.push(event.result)
        const next = event.result?.nextCursor
        // Read at most 8 pages, as GTK does.
        if (next && pages.length < 8)
          send({
            id: event.id + 1,
            method: 'model/list',
            params: { cursor: next, limit: 100, includeHidden: false },
          })
        else send({ id: CONFIG, method: 'config/read', params: { cwd } })
      }
    })
    const version = require('./package.json').version
    if (provider === 'claude')
      send({
        type: 'control_request',
        request_id: 'catalog',
        request: { subtype: 'initialize', hooks: {} },
      })
    else if (acp)
      send({
        id: 1,
        method: 'initialize',
        params: {
          protocolVersion: 1,
          clientCapabilities: {},
          clientInfo: { name: 'flowmux', title: 'Flowmux', version },
        },
      })
    else
      send({
        id: 1,
        method: 'initialize',
        params: {
          clientInfo: { name: 'flowmux', title: 'Flowmux', version },
          capabilities: { experimentalApi: true },
        },
      })
  })
}
// Models and access can depend on the project. Like GTK's DirectoryCatalogs,
// keep the last directory's catalogs warm and share a read already running.
function catalogCache(read = chatCatalog) {
  let cwd = null
  let slots = new Map()
  const slot = (provider, dir) => {
    if (dir !== cwd) {
      cwd = dir
      slots = new Map()
    }
    if (!slots.has(provider)) slots.set(provider, {})
    return slots.get(provider)
  }
  function probe(provider, dir) {
    const entry = slot(provider, dir)
    entry.pending ??= read(provider, dir)
      .then(
        (catalog) => Object.assign(entry, { catalog, probed: Date.now() }).catalog,
        (error) => {
          // A failed read is not reused, but the attempt counts as recent.
          Object.assign(entry, { catalog: undefined, probed: Date.now() })
          throw error
        },
      )
      .finally(() => (entry.pending = null))
    return entry.pending
  }
  return {
    // Looking does not make the directory current, so other folders' warm reads stay.
    peek: (provider, dir) => (dir === cwd && slots.get(provider)?.catalog) || null,
    probe,
    // Read the other agents one at a time unless read since `since`.
    async warm(dir, providers, since = 0) {
      for (const [i, provider] of providers.entries()) {
        // Another directory became current; stop warming this one.
        if (i && cwd !== dir) return
        const entry = slot(provider, dir)
        if (entry.probed >= since) continue
        await probe(provider, dir).catch(() => {})
      }
    },
  }
}
module.exports = {
  checkedRoles,
  chatCatalog,
  catalogCache,
  codexModels,
  codexConfig,
  acpCatalog,
}
