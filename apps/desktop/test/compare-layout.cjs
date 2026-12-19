// SPDX-License-Identifier: GPL-3.0-or-later
// Compare bounds captured by the real renderer, in rounded CSS pixels.
// Both runs must use identical fixtures, viewport sizes and workspace names.
const fs = require('node:fs')
const assert = require('node:assert/strict')
const paths = process.argv.slice(2)
if (paths.length < 2) throw Error('Provide at least two paths to captured bounds.json files')
const [base, ...others] = paths.map((file) => JSON.parse(fs.readFileSync(file, 'utf8')))
const scenarios = Object.keys(base)
assert.ok(scenarios.length > 0)
for (const candidate of others) {
  assert.deepEqual(Object.keys(candidate), scenarios)
  for (const name of scenarios) {
    assert.ok(base[name].length > 0)
    assert.deepEqual(candidate[name], base[name], name + ' geometry changed')
  }
}
const count = Object.values(base).reduce((sum, rows) => sum + rows.length, 0)
console.log(
  count +
    ' component bounds matched across ' +
    scenarios.length +
    ' scenes and ' +
    paths.length +
    ' runs',
)
