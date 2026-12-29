// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const MarkdownIt = require('markdown-it')
const { settled, install } = require('../chat-partial.cjs')
const md = new MarkdownIt({ html: false, breaks: true })
install(md)
const partial = text => md.render(settled(text), { streaming: true })
test('An arriving reply holds back markers that would first appear as text', () => {
  for (const [text, shown] of [
    ['Text\n-', 'Text\n'],
    ['Text\n---', 'Text\n'],
    ['Text\n\n##', 'Text\n\n'],
    ['Text\n1.', 'Text\n'],
    ['```js\na\n``', '```js\na\n'],
    ['Text\n\n| A | B', 'Text\n\n'],
    ['Text\n\n| A | B |\n| --', 'Text\n\n'],
  ]) assert.equal(settled(text), shown)
  for (const text of ['Text - more', '- item', '1. item', '| A |\n| - |\n', '| A |\n| - |\n| 1', '```\na\n```', 'Total: 42'])
    assert.equal(settled(text), text)
})
test('An unfinished code block, link or emphasis has its final form', () => {
  assert.equal(partial('Text\n\n```js'), '<p>Text</p>\n')
  assert.equal(partial('Text\n\n```js\n'), '<p>Text</p>\n')
  assert.match(partial('```mermaid\ngraph'), /<code data-open="" class="language-mermaid">graph/)
  assert.doesNotMatch(partial('```mermaid\ngraph\n```'), /data-open/)
  assert.equal(partial('See [the file](/a/long/pa'), '<p>See the file</p>\n')
  assert.equal(partial('A **bold'), '<p>A <strong>bold</strong></p>\n')
  assert.equal(partial('A `name'), '<p>A <code>name</code></p>\n')
})
test('A finished reply is unchanged', () => {
  const plain = new MarkdownIt({ html: false, breaks: true })
  for (const text of ['A **bold', 'See [1]', '```js', '```\na', '| A |', 'Text\n-'])
    assert.equal(md.render(text), plain.render(text))
})
test('Streaming skips expensive highlighting without changing escaping, diffs or final output', () => {
  const highlighted = []
  const chat = new MarkdownIt({ highlight: (_, lang) => { highlighted.push(lang); return '' } })
  install(chat)
  const code = '<script>&'.repeat(500)
  const source = ['js', 'diff', 'patch'].map(lang => '~~~' + lang + '\n' + code + '\n~~~\n').join('')
    + '~~~js\nshort\n~~~\n'
  const partial = chat.render(source, { streaming: true })
  assert.deepEqual(highlighted, ['diff', 'patch', 'js'])
  assert.match(partial, /&lt;script&gt;&amp;/)
  highlighted.length = 0
  assert.equal(chat.render(source), partial)
  assert.deepEqual(highlighted, ['js', 'diff', 'patch', 'js'])
})
