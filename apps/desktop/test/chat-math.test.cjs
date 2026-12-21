// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { install, formula } = require('../chat-math.cjs')
test('Formula and task syntax is escaped and confined to Markdown content', () => {
  const md = require('markdown-it')().use(install)
  assert.equal(formula('\\sum_{i=1}^{n} i \\le \\infty'), '∑ᵢ₌₁ⁿ i ≤ ∞')
  assert.equal(formula('\\frac{1}{2} \\sqrt{a^2 + b^2}'), '1/2 √(a² + b²)')
  assert.match(md.render('$E=mc^2$'), /E=mc²/)
  assert.match(md.render('- [x] one\n- [ ] two'), /☑.*☐/s)
  assert.doesNotMatch(md.render('$<img src=x>$'), /<img/)
  assert.doesNotMatch(md.render('Save $2 or $5'), /chat-math/)
  assert.doesNotThrow(() => formula('{'.repeat(5000)))
})
