// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const test = require('node:test')
const { oscDirectory, oscStatus } = require('../osc-directory.cjs')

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

test('Windows OSC 7 drive paths become local paths for the host check', () => {
  const dir = 'C:/Users/me/# % %23 [x] 작업'
  const url = 'file://my-pc/' + dir.split('/').map(encodeURIComponent).join('/')
  assert.deepEqual(oscDirectory(url, 'win32'), {
    cwd: 'C:\\Users\\me\\# % %23 [x] 작업',
    host: 'my-pc',
  })
  assert.deepEqual(oscDirectory('file:///d:/', 'win32'), { cwd: 'd:\\', host: '' })
  assert.deepEqual(oscDirectory('file:///D:', 'win32'), { cwd: 'D:\\', host: '' })
  // Unix keeps the URL path. A remote POSIX path on Windows stays as reported.
  assert.equal(oscDirectory('file:///C:/x', 'linux').cwd, '/C:/x')
  assert.equal(oscDirectory('file://remote/home/me', 'win32').cwd, '/home/me')
})

test('ConEmu progress and prompt marks are status updates, not notifications', () => {
  for (const message of ['4;1;50', '4;0', '4;3;', '4;2;100', '12']) assert.ok(oscStatus(message))
  for (const message of ['Build finished', '4;1;50 done', '4', '9;C:\\x', '42', '4;5;1'])
    assert.ok(!oscStatus(message), message)
})
