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
        const rows = await Promise.all(
          targets(name).map(async (agent) => {
            try {
              const { dir, status, installed } = await check(name, agent, resources)
              return { agent, dir, status, installed }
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
  async function setupHooks(agent) {
    if (busy || !['Codex', 'Claude Code'].includes(agent)) throw Error('Unavailable hook target')
    busy = true
    try {
      const codex = agent === 'Codex'
      const dir = codex ? env.CODEX_HOME || path.join(home, '.codex') : roots.get(agent)
      if (!path.isAbsolute(dir)) throw Error('Expected an absolute provider home')
      await directories(dir, home)
      await fs.mkdir(dir, { recursive: true, mode: 0o700 })
      const target = env.CARGO_TARGET_DIR || path.resolve(__dirname, '../../target')
      const windows = process.platform === 'win32'
      const name = windows ? 'flowmuxctl.exe' : 'flowmuxctl'
      const cli = path.join(__dirname, 'bin', 'cli', name)
      let executable = cli
      if (!windows && !(await inspect(cli))) {
        const release = path.join(target, 'release', name)
        executable = (await inspect(release)) ? release : path.join(target, 'debug', name)
      }
      if (!path.isAbsolute(executable)) throw Error('Expected an absolute CLI path')
      return await require('./hook-setup.cjs').install(
        codex ? 'codex' : 'claude',
        dir,
        home,
        env,
        executable,
      )
    } finally {
      busy = false
    }
  }
  return { scan, change, checkTeam, setupHooks }
}
module.exports = { manager, files }
