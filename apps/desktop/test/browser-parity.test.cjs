// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const cookieImport = require('../browser-import.cjs')
const { rect, prompt } = require('../browser-feedback.cjs')
test('interactive import is unavailable without a helper next to the host', async (t) => {
  t.mock.method(require('../transport.cjs'), 'binary', () => __filename)
  assert.equal(cookieImport.available(), false)
  await assert.rejects(cookieImport.helper({ action: 'discover' }), /cookie helper/)
})
const cookie = {
  host: '.example.test',
  name: 'sid',
  value: 'fixture',
  path: '/',
  secure: true,
  http_only: true,
  same_site: 'strict',
  expires_at: null,
}
function fixture(request) {
  const applied = []
  const tab = {
    generation: 1,
    view: {
      webContents: {
        getURL: () => 'https://sub.example.test/',
        isDestroyed: () => false,
        session: {
          isPersistent: () => true,
          cookies: { set: async (c) => applied.push(c), flushStore: async () => {} },
        },
      },
    },
  }
  return { tab, applied, importer: cookieImport(tab, request) }
}
test('cookie import requires exact consent and refuses stale page or source scope', async () => {
  let reads = 0
  const f = fixture(async (q) =>
    q.action === 'discover'
      ? { profiles: [{ browser: 'firefox', name: 'fixture', database: '/tmp/fixture' }] }
      : (reads++, { cookies: [cookie], skipped: 2 }),
  )
  const scope = await f.importer.begin()
  assert.equal(scope.persistent, true)
  assert.deepEqual(scope.profiles, [{ index: 0, label: 'firefox · fixture' }])
  assert.equal(JSON.stringify(scope).includes('/tmp/fixture'), false)
  await assert.rejects(f.importer.apply({ token: scope.token, index: 0 }), /explicitly approve/)
  await assert.rejects(f.importer.apply({ token: 'wrong', index: 0, consent: true }))
  assert.equal(reads, 0)
  const result = await f.importer.apply({ token: scope.token, index: 0, consent: true })
  assert.deepEqual(result, { count: 1, skipped: 2 })
  assert.equal(f.applied[0].httpOnly, true)
  assert.equal(f.applied[0].sameSite, 'strict')
  await assert.rejects(f.importer.apply({ token: scope.token, index: 0, consent: true }))
  const stale = await f.importer.begin()
  f.tab.generation++
  await assert.rejects(f.importer.apply({ token: stale.token, index: 0, consent: true }))
  assert.equal(reads, 1)
})
test('validate every cookie before any write; cancel during extraction', async () => {
  let resolve
  const f = fixture(async (q) =>
    q.action === 'discover'
      ? { profiles: [{ browser: 'firefox', name: 'fixture' }] }
      : new Promise((r) => {
          resolve = r
        }),
  )
  for (const cancel of [false, true]) {
    const scope = await f.importer.begin()
    const pending = f.importer.apply({ token: scope.token, index: 0, consent: true })
    if (cancel) f.importer.cancel()
    resolve({
      cookies: cancel ? [cookie] : [cookie, { ...cookie, host: '.other.test' }],
      skipped: 0,
    })
    await assert.rejects(pending, /0 cookies were applied/)
    assert.equal(f.applied.length, 0)
  }
  assert.throws(() =>
    cookieImport.nativeCookie({ ...cookie, value: 'secret\nvalue' }, 'sub.example.test'),
  )
  assert.equal(
    cookieImport.nativeCookie({ ...cookie, host: 'sub.example.test' }, 'sub.example.test').domain,
    undefined,
  )
  assert.equal(
    cookieImport.nativeCookie({ ...cookie, same_site: 'none' }, 'sub.example.test').sameSite,
    'no_restriction',
  )
})
test('element capture bounds and request size are bounded', () => {
  const selection = {
    url: 'https://example.test/',
    tag: 'button',
    selector: '#save',
    text: 'Save',
    context: 'Top-level document.',
    styles: {},
    viewport: { width: 800, height: 600 },
    rect: { x: 10, y: 20, width: 50, height: 40 },
  }
  assert.deepEqual(rect(selection, 2), { x: 20, y: 40, width: 100, height: 80 })
  assert.throws(() => rect({ ...selection, rect: { ...selection.rect, width: 900 } }, 1))
  assert.throws(() => rect(selection, NaN))
  assert.throws(() => prompt(selection, '', '/tmp/fixture.png'))
  assert.throws(() => prompt(selection, '한'.repeat(6000), '/tmp/fixture.png'))
  const text = prompt(selection, 'Make this larger', '/tmp/fixture.png')
  assert.match(text, /untrusted reference data/)
  assert.match(text, /Screenshot file: \/tmp\/fixture.png/)
})

test('a cookie the browser refuses does not stop the import', async () => {
  const insecure = { ...cookie, name: 'legacy', secure: false, same_site: 'none' }
  const f = fixture(async (q) =>
    q.action === 'discover'
      ? { profiles: [{ browser: 'firefox', name: 'fixture' }] }
      : { cookies: [insecure, { ...cookie, name: 'refused' }, cookie], skipped: 1 },
  )
  f.tab.view.webContents.session.cookies.set = async (c) => {
    if (c.name === 'refused' || (c.sameSite === 'no_restriction' && !c.secure)) throw Error('secret')
    f.applied.push(c.name)
  }
  const scope = await f.importer.begin()
  const result = await f.importer.apply({ token: scope.token, index: 0, consent: true })
  assert.deepEqual(result, { count: 2, skipped: 2 })
  assert.deepEqual(f.applied, ['legacy', 'sid'])
})
