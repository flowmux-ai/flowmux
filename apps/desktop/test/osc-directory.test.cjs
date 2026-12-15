// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const test = require('node:test')
const { oscDirectory } = require('../osc-directory.cjs')

test('OSC 7 decodes paths once and preserves the host for local validation', () => {
  const cwd = '/tmp/# ? % %23 작업'
  for (const host of ['', 'localhost', 'my-local-host', 'remote.example']) {
    assert.deepEqual(
      oscDirectory('file://' + host + cwd.split('/').map(encodeURIComponent).join('/')),
      {
        cwd,
        host: host === 'localhost' ? '' : host,
      },
    )
  }
  for (const url of [
    'https://example.com/tmp',
    'file:///tmp/%xx',
    'file:///tmp/a?b',
    'file:///tmp/a#b',
  ])
    assert.equal(oscDirectory(url), undefined)
})
