// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { load } = require('../project-commands.cjs')

test('cmux.json commands become the shell lines GTK types into a terminal', (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-cmux-'))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  assert.equal(load(dir), null)
  fs.writeFileSync(
    path.join(dir, 'cmux.json'),
    `{
      // Comments are ignored, but not inside strings.
      "env": { "Z": "last", "A": "it's" },
      "commands": [
        { "id": "test", "label": "Run tests", "run": ["npm", "test", "// kept"], "cwd": "web",
          "target": "split_down", "confirm": true },
        /* skipped: empty argv */
        { "id": "bad", "label": "Bad", "run": [] },
        { "id": "up", "label": "Up", "run": ["make"], "target": "elsewhere" }
      ]
    }`,
  )
  assert.deepEqual(load(dir), [
    {
      id: 'test',
      label: 'Run tests',
      run: ['npm', 'test', '// kept'],
      confirm: true,
      target: 'split_down',
      line: `cd '${path.join(dir, 'web')}' && env 'A=it'\\''s' 'Z=last' 'npm' 'test' '// kept'`,
    },
    {
      id: 'up',
      label: 'Up',
      run: ['make'],
      confirm: false,
      target: 'focused_pane',
      line: `cd '${dir}' && env 'A=it'\\''s' 'Z=last' 'make'`,
    },
  ])
  fs.writeFileSync(path.join(dir, 'cmux.json'), '{ nope')
  assert.throws(() => load(dir))
})
