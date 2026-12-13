// SPDX-License-Identifier: GPL-3.0-or-later
const { execFile } = require('node:child_process')
const { promisify } = require('node:util')
const path = require('node:path')
const { reference } = require('./github-links.cjs')
const exec = promisify(execFile)

function originRepo(origin) {
  const match =
    /^(?:https:\/\/github\.com\/|ssh:\/\/git@github\.com\/|git@github\.com:)([\w.-]+\/[\w.-]+?)(?:\.git)?\/?$/i.exec(
      origin,
    )
  if (match && !match[1].split('/').some((x) => x === '.' || x === '..')) return match[1]
}

async function run(file, args) {
  const env = {
    ...process.env,
    GH_PROMPT_DISABLED: '1',
    GH_NO_UPDATE_NOTIFIER: '1',
    GIT_TERMINAL_PROMPT: '0',
  }
  if (process.platform === 'darwin')
    env.PATH = (env.PATH || '') + ':/opt/homebrew/bin:/usr/local/bin'
  // Never search a workspace for executables or use its directory as gh's context.
  const { stdout } = await exec(file, args, {
    cwd: path.dirname(process.execPath),
    env,
    windowsHide: true,
    timeout: 15000,
    maxBuffer: 65536,
  })
  return stdout.trim()
}

function summary(ref, data) {
  const state =
    data.merged_at || data.merged
      ? 'Merged'
      : data.state === 'open'
        ? data.draft
          ? 'Draft'
          : 'Open'
        : 'Closed'
  const title = String(data.title || '')
    .slice(0, 200)
    .replace(/\s+/g, ' ')
  return (
    (ref.pull ? 'Pull request ' : 'Issue ') +
    ref.short +
    ' · ' +
    state +
    ' · ' +
    title +
    (data.user?.login ? ' · by ' + data.user.login : '')
  )
}

// Share work across workspaces, windows and repeated chat links. A failed
// lookup is optional metadata and must never block a terminal or open a prompt.
function createGitHub(command = run, now = Date.now) {
  const cache = new Map(),
    pending = new Map(),
    queue = []
  let running = 0
  function pump() {
    while (running < 2 && queue.length) {
      const { key, load, ttl, resolve } = queue.shift()
      running++
      load()
        .catch(() => null)
        .then((value) => {
          running--
          pending.delete(key)
          if (cache.size >= 128) cache.delete(cache.keys().next().value)
          cache.set(key, { value, expires: now() + ttl })
          resolve(value)
          pump()
        })
    }
  }
  function lookup(key, ttl, load) {
    const cached = cache.get(key)
    if (cached?.expires > now()) return Promise.resolve(cached.value)
    cache.delete(key)
    if (pending.has(key)) return pending.get(key)
    if (pending.size >= 128) return Promise.resolve(null)
    const result = new Promise((resolve) => queue.push({ key, load, ttl, resolve }))
    pending.set(key, result)
    pump()
    return result
  }

  function linked(root) {
    if (!root || !path.isAbsolute(root)) return null
    return lookup('root:' + root, 30000, async () => {
      const git = (...args) => command('git', ['-C', root, ...args])
      const branch = await git('symbolic-ref', '--quiet', '--short', 'HEAD')
      if (!branch || branch.startsWith('-') || /[\s:]/.test(branch)) return null
      const repo = originRepo(await git('config', '--local', '--get', 'remote.origin.url'))
      if (!repo) return null
      const data = JSON.parse(
        await command('gh', [
          'pr',
          'view',
          branch,
          '--repo',
          'github.com/' + repo,
          '--json',
          'number,state,url,isDraft,headRefName',
        ]),
      )
      const ref = reference(data.url)
      if (
        !ref?.pull ||
        ref.repo.toLowerCase() !== repo.toLowerCase() ||
        ref.number !== data.number ||
        data.headRefName !== branch ||
        !['OPEN', 'CLOSED', 'MERGED'].includes(data.state)
      )
        return null
      // The user may have checked out another branch while gh was waiting.
      if ((await git('symbolic-ref', '--quiet', '--short', 'HEAD')) !== branch) return null
      return { number: data.number, state: data.isDraft ? 'draft' : data.state.toLowerCase() }
    })
  }
  function describe(url) {
    const ref = reference(url)
    if (!ref) return null
    return lookup(ref.endpoint, 300000, async () => {
      const data = JSON.parse(
        await command('gh', [
          'api',
          '--hostname',
          'github.com',
          ref.endpoint,
          '--jq',
          '{title,state,merged_at,merged,draft,user:{login:.user.login}}',
        ]),
      )
      if (!['open', 'closed'].includes(data.state) || typeof data.title !== 'string') return null
      return summary(ref, data)
    })
  }
  return { linked, describe }
}
module.exports = { createGitHub, originRepo }
