// SPDX-License-Identifier: GPL-3.0-or-later
const { promisify } = require('node:util')
const { execFile } = require('node:child_process')
const { shared, contains } = require('./ssh-ports.cjs')

function target(layout, id) {
  const space = layout.spaces.find((w) => w.ssh && contains(w.root, id))
  if (!space) return
  const connection = layout.ssh?.[id]
  if (!connection || !layout.ssh_ready?.includes(id)) throw Error('Connect this SSH tab before reviewing changes.')
  const socket = shared(space.id)
  if (!socket) throw Error('Remote review requires a shared OpenSSH connection.')
  return { socket, workspace: space.id, cwd: connection.cwd || space.ssh.cwd }
}

async function review({ socket, workspace, cwd }, q, run = promisify(execFile)) {
  if (cwd && (!cwd.startsWith('/') || /[\x00-\x1f\x7f]/.test(cwd))) throw Error('Invalid remote directory')
  const dir = cwd ? "'" + cwd.replaceAll("'", "'\\''") + "'" : '"$HOME"'
  const git = 'git --no-pager -c core.quotepath=false'
  const flags = '--no-ext-diff --no-textconv --no-color --src-prefix=a/ --dst-prefix=b/'
  let command
  if (q.op === 'history') {
    const skip = Number.isSafeInteger(q.skip) && q.skip >= 0 ? q.skip : 0
    command = git + ' log -50 --skip=' + skip + ' --format=%H%x09%s'
  } else if (q.commit) {
    if (!/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(q.commit)) throw Error('Invalid revision')
    command = git + ' -c log.diffMerges=separate show --format= -m --first-parent ' + flags + ' ' + q.commit + ' --'
  } else {
    // As in project.cjs, a file removed only from the index is compared with
    // its committed version instead of showing a deletion and a new file.
    command = `if git rev-parse --verify --quiet HEAD >/dev/null; then
      { printf ".\\0"; git ls-files -z --others --exclude-standard | xargs -0 sh -c '
        for file do
          ! git cat-file -e "HEAD:$file" 2>/dev/null || printf ":(exclude,literal)%s\\0" "$file"
        done' sh; } | xargs -0 ${git} diff ${flags} HEAD --
    else
      empty=$(git hash-object -t tree --stdin </dev/null) && ${git} diff ${flags} "$empty" --
    fi || exit 1
    git ls-files -z --others --exclude-standard | xargs -0 sh -c '
      for file do
        if git cat-file -e "HEAD:$file" 2>/dev/null; then
          ${git} diff ${flags} "HEAD:$file" "./$file" || exit 1
          continue
        fi
        ${git} diff --no-index ${flags} -- /dev/null "$file" || [ "$?" = 1 ] || exit 1
      done' sh`
  }
  // Force use of the existing master. A lost socket must not start a new login.
  const script = 'cd ' + dir + ' && root=$(git rev-parse --show-toplevel) && cd "$root" && printf "%s\\0" "$root" && {\n' + command + '\n}'
  const { stdout } = await run('/usr/bin/ssh', [
    '-F', '/dev/null', '-T', '-S', socket, '-o', 'ProxyCommand=false', '-o', 'BatchMode=yes',
    '--', 'flowmux', 'sh -c ' + "'" + script.replaceAll("'", "'\\''") + "'",
  ], { timeout: 20000, maxBuffer: 4 * 1024 * 1024 })
  const boundary = stdout.indexOf('\0')
  if (boundary < 1 || !stdout.startsWith('/')) throw Error('Invalid SSH review result')
  const root = 'ssh://' + workspace + stdout.slice(0, boundary)
  const diff = stdout.slice(boundary + 1)
  return q.op === 'history' ? diff.trimEnd().split('\n').filter(Boolean) : { root, diff }
}
module.exports = { target, review }
