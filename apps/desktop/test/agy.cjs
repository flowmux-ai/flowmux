// SPDX-License-Identifier: GPL-3.0-or-later
// Reduced agy 1.5.31 prompt with an explicit approval required for each call.
const menu = [
  '\x1b[?2004h\x1b[?25l\x1b[2J\x1b[HCommand',
  '────────────────────────',
  '',
  'Requesting permission for:',
  '   pwd',
  '',
  '\x1b[1mRun this command?\x1b[m',
  '\x1b[94m> 1. Yes, run command\x1b[m',
  '  2. No, cancel',
  '',
  '  \x1b[94;1m↑/↓\x1b[m Navigate · tab Amend · ctrl+g edit/expand command',
  'esc to cancel\r',
].join('\r\n')
module.exports = menu

if (require.main === module) {
  const fs = require('node:fs')
  const draft = '\x1b[2J\x1b[H\x1b[?25h────────────────────────\r\n> 작성 중인 초안'
  process.stdin.setRawMode(true)
  fs.writeFileSync('received', '')
  process.stdout.write(menu)
  process.stdin.on('data', (bytes) => {
    if (bytes.toString() === 'q') {
      process.stdin.setRawMode(false)
      process.stdin.pause()
      process.stdout.write('\x1b[?25h\x1b[?2004l\r\n')
      return
    }
    fs.appendFileSync('received', bytes)
    if (bytes.toString() === 'r') {
      process.stdout.write(draft)
      setTimeout(() => process.stdout.write(menu), 90)
    } else if (process.argv[2] === 'draft') process.stdout.write(draft)
    else {
      // A redraw can briefly show the cursor without ever restoring the composer.
      process.stdout.write(menu + '\x1b[?25h')
      setTimeout(() => process.stdout.write('\x1b[?25l'), 60)
    }
  })
}
