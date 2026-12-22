// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')
const { install, filePath } = require('../chat-links.cjs')
const { linkedFile } = require('../chat-files.cjs')

const md = require('markdown-it')({ html: false, breaks: true, linkify: true })
md.linkify.set({ fuzzyLink: false, fuzzyEmail: false })
md.use(install)
function links(text) {
  const found = []
  for (const { children } of md.parse(text, {}))
    children?.forEach((token, i) => {
      if (token.type !== 'link_open') return
      const end = children.findIndex((t, j) => j > i && t.type === 'link_close')
      const label = children.slice(i + 1, end).map((t) => t.content).join('')
      found.push([label, filePath(token.attrGet('href'))])
    })
  return found
}

test('Local Markdown links render from URLs, spaced paths and bare paths', () => {
  for (const [text, ...expected] of [
    ['[보고서](file:///home/u/a%20b.md)', ['보고서', '/home/u/a b.md']],
    ['[a](file:///C:/docs/a.md)', ['a', 'C:/docs/a.md']],
    ['[보고서](/home/u/한글 문서.md)', ['보고서', '/home/u/한글 문서.md']],
    ['[`a b.md`](docs/a b.md:12), [c](d.md)', ['a b.md', 'docs/a b.md:12'], ['c', 'd.md']],
    ['[a](</home/u/a b.md>)', ['a', '/home/u/a b.md']],
    ['/home/u/__x__/a_b_c.md를 확인', ['/home/u/__x__/a_b_c.md', '/home/u/__x__/a_b_c.md']],
    ['(~/notes/한글.md:3).', ['~/notes/한글.md:3', '~/notes/한글.md:3']],
    ['file:///home/u/a.md 참고', ['file:///home/u/a.md', '/home/u/a.md']],
    ['**/h/a.md** · [/h/b.md](/h/b.md)', ['/h/a.md', '/h/a.md'], ['/h/b.md', '/h/b.md']],
    ['| x |\n|---|\n| /h/a.md |', ['/h/a.md', '/h/a.md']],
  ])
    assert.deepEqual(links(text), expected, text)
  for (const text of [
    './docs/a.md',
    'and/or/a.md',
    '**/docs/a.md',
    'src/*/a.md',
    '/home/u/a.mdx /home/u/a.md.bak /home/u/a.rs',
    '//host/a.md x://host/a.md',
    '`/home/u/a.md`',
    '[a](javascript:alert(1) b.md)',
    '[a](file://host/share/a.md)',
  ])
    assert.deepEqual(links(text), [], text)
  assert.deepEqual(links('https://example.org/a.md'), [
    ['https://example.org/a.md', 'https://example.org/a.md'],
  ])
  const start = Date.now()
  md.render('(/a'.repeat(100000) + '[a](b '.repeat(50000))
  assert.ok(Date.now() - start < 4000)
})

test('A chat link opens home paths and headings, and stays inside the project', async (t) => {
  const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-links-')))
  t.after(() => fs.rm(root, { recursive: true, force: true }))
  const file = path.join(root, 'a b.md')
  await fs.writeFile(file, '# 제목\n')
  t.mock.method(os, 'homedir', () => root)
  assert.deepEqual(await linkedFile(root, '~/a b.md'), { file, line: 1 })
  assert.deepEqual(await linkedFile(root, 'a b.md#제목'), { file, line: 1 })
  assert.deepEqual(await linkedFile(root, file + ':12:3'), { file, line: 12 })
  assert.deepEqual(await linkedFile(root, file + '#L7-L9'), { file, line: 7 })
  await assert.rejects(linkedFile(root, path.join(root, '..', 'x.md')), /inside the chat project/)
})
