// SPDX-License-Identifier: GPL-3.0-or-later
// Match flowmux-cli/src/agent/skill.rs. The renderer selects a bundled
// product and an agent by name. It never specifies file paths or content.
const fs = require('node:fs/promises')
const path = require('node:path')
const { randomUUID } = require('node:crypto')
const files = new Map([
  ['flowmux-browser', ['SKILL.md']],
  [
    'flowmux-team',
    [
      'scripts/team.py',
      'scripts/examples.py',
      'references/sample.md',
      'references/cookbook.md',
      'references/runtime.md',
      'SKILL.md',
    ],
  ],
])
const team = ['Claude Code', 'Codex', 'Gemini CLI', 'Antigravity CLI (agy)']
async function inspect(file) {
  try {
    return await fs.lstat(file)
  } catch (e) {
    if (e.code !== 'ENOENT') throw e
  }
}
async function directories(dir, root) {
  const chain = []
  for (let p = dir; p !== path.dirname(p); p = path.dirname(p)) {
    chain.push(p)
    if (p === root) break
  }
  for (const p of chain.reverse()) {
    const stat = await inspect(p)
    if (!stat) break
    if (!stat.isDirectory() || stat.isSymbolicLink())
      throw Error('Linked or invalid directory: ' + p)
  }
}
function manager(home, env = {}) {
  const roots = new Map([
    ['Claude Code', env.CLAUDE_CONFIG_DIR || path.join(home, '.claude')],
    ['OpenCode', path.join(env.XDG_CONFIG_HOME || path.join(home, '.config'), 'opencode')],
    ['Codex', path.join(home, '.agents')],
    ['Antigravity CLI (agy)', path.join(home, '.gemini', 'config')],
    ['Gemini CLI', path.join(env.GEMINI_CLI_HOME || home, '.gemini')],
    ['Cline', path.join(home, '.cline')],
  ])
  async function bundle(name) {
    return Promise.all(
      files.get(name).map(async (relative) => {
        const file = path.join(__dirname, 'dist', 'skills', name, relative)
        return { relative, body: await fs.readFile(file) }
      }),
    )
  }
  async function check(name, agent, resources) {
    const config = roots.get(agent)
    if (!config || !path.isAbsolute(config)) throw Error('Expected absolute configuration path')
    const dir = path.join(config, 'skills', name)
    const payload = []
    for (const { relative, body } of resources) {
      const dest = path.join(dir, relative)
      await directories(path.dirname(dest), home)
      const stat = await inspect(dest)
      if (stat && (!stat.isFile() || stat.isSymbolicLink()))
        throw Error('Linked or invalid file: ' + dest)
      const equal = stat?.size === body.length && (await fs.readFile(dest)).equals(body)
      payload.push({ dest, body, present: !!stat, equal })
    }
    const installed = payload.some((f) => f.present)
    const status = payload.every((f) => f.equal) ? 'Up to date' : installed ? 'Update' : 'Install'
    return { agent, dir, status, installed, payload }
  }
  function targets(name) {
    return name === 'flowmux-team' ? team : [...roots.keys()]
  }
  async function scan() {
    return Promise.all(
      [...files.keys()].map(async (name) => {
        const resources = await bundle(name)
        const hooks = hookTargets()
        const rows = await Promise.all(
          targets(name).map(async (agent) => {
            try {
              const { dir, status, installed } = await check(name, agent, resources)
              return { agent, dir, status, installed, hooks: hooks.get(agent)?.shown }
            } catch (e) {
              return { agent, status: 'Unavailable', error: e.message }
            }
          }),
        )
        return { name, rows, preview: resources.at(-1).body.toString('utf8') }
      }),
    )
  }
  let busy = false
  async function change({ name, agent, action }) {
    if (busy) throw Error('Skill update already in progress')
    if (
      !files.has(name) ||
      !targets(name).includes(agent) ||
      !['install', 'remove'].includes(action)
    )
      throw Error('Unknown skill or agent')
    busy = true
    try {
      const { payload, dir } = await check(name, agent, await bundle(name))
      const remove = action === 'remove',
        backups = []
      // Only touch files on the fixed manifest. Discover the entry point last
      // during installation and stop advertising it first on removal.
      for (const { dest, present, body, equal } of remove ? payload.reverse() : payload) {
        if ((remove && !present) || (!remove && equal)) continue
        let backup
        if (present && !equal) {
          backup = dest + '.flowmux-backup-' + randomUUID()
          await fs.rename(dest, backup)
          backups.push(backup)
        }
        if (remove) {
          if (equal) await fs.unlink(dest)
        } else {
          await fs.mkdir(path.dirname(dest), { recursive: true, mode: 0o700 })
          try {
            await fs.writeFile(dest, body, { flag: 'wx', mode: 0o600 })
          } catch (e) {
            if (backup && !(await inspect(dest))) await fs.rename(backup, dest)
            throw e
          }
        }
      }
      if (remove)
        for (const p of [...new Set(payload.map((f) => path.dirname(f.dest))), dir]) {
          try {
            await fs.rmdir(p)
          } catch (e) {
            if (!['ENOENT', 'ENOTEMPTY', 'EEXIST'].includes(e.code)) throw e
          }
        }
      return backups
    } finally {
      busy = false
    }
  }
  let checking
  function checkTeam() {
    if (!checking)
      checking = require('./team-check.cjs')
        .diagnose(home, env, roots)
        .finally(() => {
          checking = null
        })
    return checking
  }
  // Targets of `flowmuxctl hooks setup`, with the provider homes hook_install.rs
  // uses. `files` are user settings backed up before setup; `shown` is the
  // hook location named in Options. Windows uses matcher tables or provider plugins.
  function hookTargets() {
    const codex = env.CODEX_HOME || path.join(home, '.codex')
    const cline =
      env.CLINE_HOOKS_DIR || path.join(env.CLINE_DIR || path.join(home, '.cline'), 'hooks')
    const all = [
      ['Claude Code', 'claude', roots.get('Claude Code'), ['settings.json']],
      ['Codex', 'codex', codex, ['hooks.json', 'config.toml']],
      [
        'OpenCode',
        'opencode',
        roots.get('OpenCode'),
        ['tui.json', 'opencode.json'],
        'plugins/flowmux-session.js',
      ],
      ['Gemini CLI', 'gemini', roots.get('Gemini CLI'), ['settings.json']],
      [
        'Antigravity CLI (agy)',
        'antigravity',
        path.join(home, '.gemini', 'config', 'plugins', 'flowmux'),
        [],
      ],
      ['Cline', 'cline', cline, []],
    ]
    return new Map(
      all.map(([agent, slug, dir, files, shown = files[0] || '']) => [
        agent,
        { slug, dir, files, shown: path.join(dir, shown) },
      ]),
    )
  }
  async function setupHooks(agent, bundledName) {
    const hook = hookTargets().get(agent)
    if (busy || !hook) throw Error('Unavailable hook target')
    busy = true
    try {
      const { slug, dir, files } = hook
      if (!path.isAbsolute(dir)) throw Error('Expected an absolute provider home')
      await directories(dir, home)
      if (slug === 'opencode' && process.platform === 'win32')
        await directories(path.join(dir, 'plugins'), home)
      // Setup from Options creates the Claude and Codex homes. The CLI skips
      // other providers whose home or command is missing, as in GTK.
      if (slug === 'claude' || slug === 'codex')
        await fs.mkdir(dir, { recursive: true, mode: 0o700 })
      const target = env.CARGO_TARGET_DIR || path.resolve(__dirname, '../../target')
      const windows = process.platform === 'win32'
      const name = windows ? bundledName || 'flowmuxctl.exe' : 'flowmuxctl'
      const cli = path.join(require('./transport.cjs').cliDirectory(), name)
      let executable = cli
      if (!windows && !(await inspect(cli))) {
        const release = path.join(target, 'release', name)
        executable = (await inspect(release)) ? release : path.join(target, 'debug', name)
      }
      if (!path.isAbsolute(executable)) throw Error('Expected an absolute CLI path')
      return await require('./hook-setup.cjs').install(slug, dir, home, env, executable, files)
    } finally {
      busy = false
    }
  }
  // Refresh installed copies once per app version, as update/skills.rs does.
  // Only an existing entry point opts in; change() backs up edited files.
  async function refreshInstalled(record, running) {
    const { version, newer } = require('./updates.cjs')
    const current = version(running)
    const previous = await fs.readFile(record, 'utf8').then(
      (raw) => version(raw.trim()) || Promise.reject(Error('Invalid installed skill version')),
      (e) => (e.code === 'ENOENT' ? null : Promise.reject(e)),
    )
    if (!current || (previous && !newer(current, previous))) return
    const failures = []
    for (const [name, manifest] of files)
      for (const agent of targets(name))
        try {
          const entry = path.join(roots.get(agent), 'skills', name, manifest.at(-1))
          if (await inspect(entry)) await change({ name, agent, action: 'install' })
        } catch (e) {
          failures.push(agent + ' · ' + name + ': ' + e.message)
        }
    if (failures.length) throw Error('Skill updates need attention: ' + failures.join('; '))
    await fs.mkdir(path.dirname(record), { recursive: true })
    await fs.writeFile(record, current)
  }
  // The CLI can choose a manifest and a provider, never a destination or executable.
  async function integrations({ action, skill, agent = [], force, flowmuxBin }) {
    const selected = new Set(
      agent.map((a) => ({ 'claude-code': 'claude', agy: 'antigravity' })[a] || a),
    )
    const all = [...hookTargets()]
    for (const slug of selected)
      if (!all.some(([, target]) => target.slug === slug)) throw Error('Unknown provider')
    const rows = []
    if (skill != null) {
      if (!files.has(skill) || !['doctor', 'install', 'uninstall'].includes(action))
        throw Error('Unknown skill operation')
      const resources = await bundle(skill)
      const chosen = all.filter(([, t]) => !selected.size || selected.has(t.slug))
      if (selected.size && chosen.some(([label]) => !targets(skill).includes(label)))
        throw Error('Unsupported provider for ' + skill)
      for (const [label, target] of chosen) {
        if (!targets(skill).includes(label)) continue
        const before = await check(skill, label, resources)
        let backups = []
        if (action !== 'doctor') {
          if (action === 'install' && before.status === 'Update' && force !== true)
            throw Error('Edited skill for ' + label + '. Use --force to back it up and replace it.')
          backups = await change({
            name: skill,
            agent: label,
            action: action === 'install' ? 'install' : 'remove',
          })
        }
        const { status, installed } = await check(skill, label, resources)
        rows.push({
          agent: target.slug,
          status: installed ? status : 'Missing',
          backups,
          ok: action === 'uninstall' ? !installed : status === 'Up to date',
        })
      }
    } else {
      if (
        ![
          'doctor',
          'fix',
          'hooks-setup',
          'hooks-doctor',
          'hooks-uninstall',
          'refresh-shims',
        ].includes(action)
      )
        throw Error('Unknown integration operation')
      const bin = require('./transport.cjs').cliDirectory()
      let name = 'flowmuxctl.exe'
      if (flowmuxBin != null) {
        if (action !== 'hooks-setup' || !path.isAbsolute(flowmuxBin))
          throw Error('Expected an absolute bundled CLI path')
        const selected = ['flowmux.exe', 'flowmuxctl.exe'].find(
          (file) => path.relative(path.join(bin, file), flowmuxBin) === '',
        )
        if (!selected) throw Error('Only a bundled Flowmux CLI can be registered')
        name = selected
      }
      const cli = path.join(bin, name)
      for (const [label, hook] of all) {
        if (selected.size && !selected.has(hook.slug)) continue
        const { slug, dir } = hook
        try {
          if (!path.isAbsolute(dir)) throw Error('Expected an absolute provider home')
          await directories(dir, home)
          if (slug === 'opencode') await directories(path.join(dir, 'plugins'), home)
          const root =
            slug === 'antigravity' ? roots.get(label) : slug === 'cline' ? path.dirname(dir) : dir
          if (!(await inspect(root)) && !selected.size) {
            rows.push({ agent: slug, status: 'Not installed', ok: true })
            continue
          }
          const hooks = require('./windows-hooks.cjs')
          const report = await hooks.inspectHooks(hook, cli, action === 'hooks-uninstall')
          const setup =
            ['fix', 'hooks-setup'].includes(action) ||
            (action === 'refresh-shims' && report.present)
          const result = setup ? await setupHooks(label, name) : report
          const ok = setup ? !result.skipped : action === 'refresh-shims' || report.ok
          rows.push({
            agent: slug,
            status: setup ? (ok ? 'Updated' : 'Skipped') : report.status,
            ok,
            backups: result.backups,
          })
        } catch (e) {
          rows.push({ agent: slug, ok: false, error: e.message })
        }
      }
    }
    return { ok: rows.every((row) => row.ok), rows }
  }
  return { scan, change, checkTeam, setupHooks, refreshInstalled, integrations }
}
module.exports = { manager, files }
