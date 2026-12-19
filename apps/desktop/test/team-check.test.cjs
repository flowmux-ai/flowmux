// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const path = require('node:path')
const fs = require('node:fs/promises')
const { diagnose, codexHooksDisabled } = require('../team-check.cjs')
const events = require('../dist/hook-events.json')

test('Codex config.toml settings that disable user hooks are recognized', () => {
  for (const toml of [
    'allow_managed_hooks_only = true',
    '[features]\nhooks = false',
    '[features]\r\ncodex_hooks = false # off',
    'features.hooks = false',
    'features = { codex_hooks = false }',
    '["features"] # disabled by user\n"hooks" = false',
    "['features']\n'codex_hooks' = false",
    '"allow_managed_hooks_only" = true',
    'features . "hooks" = false',
  ])
    assert.ok(codexHooksDisabled(toml), toml)
  for (const toml of [
    '',
    'allow_managed_hooks_only = false',
    '[features]\nhooks = true',
    '[other]\nhooks = false',
    '[features]\nweb_search = false',
    '[features]\n[profiles.x]\nhooks = false',
  ])
    assert.ok(!codexHooksDisabled(toml), toml)
})

test('Team check reports disabled Codex hooks and missing hook executables without changes', async (t) => {
  const home = await fs.mkdtemp(path.join(require('node:os').tmpdir(), 'flowmux-team-check-'))
  t.after(() => fs.rm(home, { recursive: true, force: true, maxRetries: 4 }))
  const codex = path.join(home, '.codex')
  await fs.mkdir(codex)
  const cli = path.join(home, 'bin dir', 'flowmuxctl')
  const write = (bin) => {
    const hooks = {}
    for (const { name, action, matcher, timeout } of events.codex)
      hooks[name] = [
        {
          matcher,
          hooks: [
            {
              type: 'command',
              timeout,
              command:
                bin +
                ' hooks codex ' +
                action +
                ' ${FLOWMUX_PANE_ID:+--pane=$FLOWMUX_PANE_ID} ${FLOWMUX_SURFACE_ID:+--surface=$FLOWMUX_SURFACE_ID}  # flowmux-hook',
            },
          ],
        },
      ]
    return fs.writeFile(path.join(codex, 'hooks.json'), JSON.stringify({ hooks }))
  }
  const check = async () => (await diagnose(home, { PATH: '' }, new Map())).Codex
  await write("'" + cli + "'")
  if (process.platform !== 'win32') {
    assert.match(await check(), /Lifecycle hooks need setup/)
    await fs.mkdir(path.dirname(cli))
    await fs.writeFile(cli, '', { mode: 0o755 })
    assert.match(await check(), /lifecycle entries found/)
  }
  await write('flowmuxctl')
  assert.match(await check(), /lifecycle entries found/)
  const config = path.join(codex, 'config.toml')
  await fs.writeFile(config, '[features]\nhooks = false\n')
  assert.match(await check(), /explicitly disabled in config\.toml/)
  assert.equal(await fs.readFile(config, 'utf8'), '[features]\nhooks = false\n')
})
