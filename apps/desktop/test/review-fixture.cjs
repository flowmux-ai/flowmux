// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs')
const path = require('node:path')
const { execFileSync } = require('node:child_process')

module.exports = function reviewFixture(profile) {
  // Code Review needs an added text line even when HEAD only changes binary files.
  const cwd = path.join(profile, 'review')
  fs.mkdirSync(cwd)
  const git = (...args) => execFileSync('git', args, { cwd, windowsHide: true })
  git('init', '-q')
  fs.writeFileSync(path.join(cwd, 'sample.md'), 'Review this line\n')
  git('add', 'sample.md')
  git(
    '-c',
    'user.name=Test',
    '-c',
    'user.email=local@example.invalid',
    '-c',
    'commit.gpgsign=false',
    'commit',
    '-qm',
    'Add sample text',
  )
  return cwd
}

if (require.main === module) console.log(module.exports(process.argv[2]))
