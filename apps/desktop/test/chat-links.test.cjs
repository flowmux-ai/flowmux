// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')
const { install, filePath, spacedCode } = require('../chat-links.cjs')
const { linkedFile, existingFiles } = require('../chat-files.cjs')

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

test('Chat links ignore leading zero-width markers before validation, preserving the destination', () => {
  const file = '/project/ui_gallery/preview.png'
  assert.deepEqual(links('[변경된 갤러리 미리보기](\u200c' + file + ')'), [['변경된 갤러리 미리보기', file]])
  assert.deepEqual(links('[source](\u200b\u200csrc/main.rs#L9)'), [['source', 'src/main.rs#L9']])
  assert.deepEqual(links('[문서](\u200cfile:///a/한글 문서.md#절)'), [['문서', '/a/한글 문서.md#절']])
  assert.deepEqual(links('[win](\u200cfile:///C:/a b.png)'), [['win', 'C:/a b.png']])
  assert.deepEqual(links('[avatar](%E2%80%8C/a/👩‍💻.png)'), [['avatar', '/a/👩‍💻.png']])
  assert.match(md.renderInline('[web](\u200chttps://example.org/a%2Fb)'), /href="https:\/\/example.org\/a%2Fb"/)
  assert.match(md.renderInline('![preview](\u200c/preview.png)'), /src="\/preview.png"/)
  for (const url of ['javascript:alert(1)', 'file://host/share/a.png', 'file://host/share/a b.md'])
    assert.deepEqual(links('[blocked](\u200c' + url + ')'), [])
})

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
    ['[a](docs/보고서 (1).md), [b](/h/a b.pdf:3)', ['a', 'docs/보고서 (1).md'], ['b', '/h/a b.pdf:3']],
    ['/plan 다음 /h/a.md', ['/h/a.md', '/h/a.md']],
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
    'list[i](x, y.z)',
  ])
    assert.deepEqual(links(text), [], text)
  assert.deepEqual(links('https://example.org/a.md'), [
    ['https://example.org/a.md', 'https://example.org/a.md'],
  ])
  const start = Date.now()
  md.render('(/a'.repeat(100000) + '[a](b '.repeat(50000))
  md.render('/a b '.repeat(50000) + '[a](/' + 'b ('.repeat(50000))
  assert.ok(Date.now() - start < 4000)
})

test('Paths with spaces wait for a file check and keep other Markdown', () => {
  const paths = (text) =>
    [...md.renderInline(text).matchAll(/data-path="([^"]*)">([^<]*)</g)].map((m) => m.slice(1))
  for (const [text, ...expected] of [
    ['문서: /h/한글 문서.md를 확인', ['/h/한글 문서.md', '/h/한글 문서.md']],
    ['(~/a b (1).md:3), /h/c d.md', ['~/a b (1).md:3', '~/a b (1).md:3'], ['/h/c d.md', '/h/c d.md']],
    ['file:///h/a%20b c.md', ['/h/a b c.md', 'file:///h/a%20b c.md']],
    ['/h/a.md b.md'],
    ['/plan 후 **README.md** 확인'],
    ['/plan 후 `README.md` 확인'],
  ])
    assert.deepEqual(paths(text), expected, text)
  assert.match(md.renderInline('/plan 후 **README.md**'), /<strong>/)
  for (const text of ['docs/a b.md', '/h/a b.txt:3', 'C:\\my docs\\a.md', 'cat a.md']) assert.ok(spacedCode(text), text)
  for (const text of ['a.md', 'npm test', '\\\\host\\a b.md', 'https://x.org/a b.md']) assert.ok(!spacedCode(text), text)
})

test('A chat link opens home paths and headings, and stays inside the project', async (t) => {
  const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-links-')))
  t.after(() => fs.rm(root, { recursive: true, force: true }))
  const file = path.join(root, 'a b.md')
  await fs.writeFile(file, '# 제목\n')
  t.mock.method(os, 'homedir', () => root)
  assert.deepEqual(await linkedFile(root, '~/a b.md'), { file, line: null, heading: '' })
  assert.deepEqual(await linkedFile(root, 'a b.md#제목'), { file, line: null, heading: '#제목' })
  assert.deepEqual(await linkedFile(root, 'a b.md#L1'), { file, line: 1, heading: '' })
  assert.deepEqual(await linkedFile(root, file + ':12:3'), { file, line: 12, heading: '' })
  assert.deepEqual(await linkedFile(root, file + '#L7-L9'), { file, line: 7, heading: '' })
  const names = ['a b.md', '~/a b.md:3', file + '#제목', 'cat a b.md', '.', '//host/a b.md', null]
  assert.deepEqual(await existingFiles(root, names), names.slice(0, 3))
  await assert.rejects(linkedFile(root, path.join(root, '..', 'x.md')), /inside the chat project/)
})
