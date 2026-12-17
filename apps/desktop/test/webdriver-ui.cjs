// SPDX-License-Identifier: GPL-3.0-or-later
// The opt-in WebDriver process: a separate Electron process with its own
// windows, driven over loopback like a Selenium client.
const assert = require('node:assert/strict')
const http = require('node:http')
const path = require('node:path')
const { spawn } = require('node:child_process')
const { setTimeout: delay } = require('node:timers/promises')
const ELEMENT = 'element-6066-11e4-a52e-4f735466cecf'
const page = `<!doctype html><title>Fixture</title><h1>Hello WebDriver</h1>
<form onsubmit="event.preventDefault();document.title='sent:'+q.value"><input id=q value=old>
<button id=b type=button onclick="this.textContent='clicked:'+event.isTrusted">Go</button></form>
<a href="#x">Link one</a><script>document.cookie='k=v'
addEventListener('keydown',e=>{window.lastKey=e.key+':'+e.isTrusted})</script>`
async function main() {
  const site = http.createServer((req, res) => res.end(page))
  await new Promise((resolve) => site.listen(0, '127.0.0.1', resolve))
  const fixture = 'http://127.0.0.1:' + site.address().port + '/'
  const port = 20000 + Math.floor(Math.random() * 20000)
  const child = spawn(require('electron'), ['.'], {
    cwd: path.resolve(__dirname, '..'),
    env: { ...process.env, FLOWMUX_WEBDRIVER_SERVER: '127.0.0.1:' + port },
    stdio: 'inherit',
    windowsHide: true,
  })
  const base = 'http://127.0.0.1:' + port
  async function call(method, route, body, headers = {}) {
    const res = await fetch(base + route, {
      method,
      headers: { 'content-type': 'application/json', ...headers },
      body: body === undefined ? undefined : JSON.stringify(body),
    })
    return { status: res.status, value: (await res.json()).value }
  }
  try {
    for (let i = 0; ; i++) {
      try {
        if ((await call('GET', '/status')).value.ready) break
      } catch (e) {
        if (i > 150) throw e
      }
      await delay(200)
    }
    const { value } = await call('POST', '/session', {
      capabilities: { alwaysMatch: { browserName: 'Flowmux' } },
    })
    const s = '/session/' + value.sessionId
    const ok = async (method, route, body) => {
      const r = await call(method, s + route, body)
      assert.equal(r.status, 200, JSON.stringify(r.value))
      return r.value
    }
    const find = async (using, v) => (await ok('POST', '/element', { using, value: v }))[ELEMENT]
    await ok('POST', '/url', { url: fixture })
    assert.equal(await ok('GET', '/title'), 'Fixture')
    assert.equal(
      await ok('GET', '/element/' + (await find('tag name', 'h1')) + '/text'),
      'Hello WebDriver',
    )
    const q = await find('css selector', '#q')
    await ok('POST', '/element/' + q + '/clear', {})
    await ok('POST', '/element/' + q + '/value', { text: 'ab검색어' })
    assert.equal(await ok('GET', '/element/' + q + '/property/value'), 'ab검색어')
    assert.equal(
      await ok('POST', '/execute/sync', { script: 'return window.lastKey', args: [] }),
      'b:true',
    )
    await ok('POST', '/element/' + q + '/value', { text: '\uE007' })
    assert.equal(await ok('GET', '/title'), 'sent:ab검색어')
    const b = await find('xpath', '//button')
    await ok('POST', '/element/' + b + '/click', {})
    assert.equal(await ok('GET', '/element/' + b + '/text'), 'clicked:true')
    assert.equal(
      (await ok('POST', '/elements', { using: 'partial link text', value: 'one' })).length,
      1,
    )
    const [name, body] = await ok('POST', '/execute/sync', {
      script: 'return [arguments[0].id, document.body]',
      args: [{ [ELEMENT]: q }],
    })
    assert.equal(name, 'q')
    assert.ok(body[ELEMENT])
    assert.equal(
      await ok('POST', '/execute/sync', {
        script: 'return new Promise(r => setTimeout(() => r(42), 50))',
        args: [],
      }),
      42,
    )
    assert.equal((await ok('GET', '/cookie/k')).value, 'v')
    assert.equal(
      Buffer.from(await ok('GET', '/screenshot'), 'base64')
        .subarray(1, 4)
        .toString(),
      'PNG',
    )
    await ok('POST', '/window/new', {})
    await ok('POST', '/execute/sync', { script: 'window.open("about:blank"); return 1', args: [] })
    for (let i = 0; (await ok('GET', '/window/handles')).length < 3; i++) {
      assert.ok(i < 50, 'Popup did not join the session')
      await delay(100)
    }
    const pointer = await call('POST', s + '/actions', {
      actions: [{ type: 'pointer', id: 'm', actions: [] }],
    })
    assert.equal(pointer.value.error, 'unsupported operation')
    assert.equal(
      (await call('POST', s + '/frame', { id: null })).value.error,
      'unsupported operation',
    )
    assert.equal(
      (await call('GET', '/status', undefined, { origin: 'http://example.com' })).status,
      403,
    )
    await ok('POST', '/url', { url: 'about:blank' })
    assert.equal(
      (await call('GET', s + '/element/' + q + '/text')).value.error,
      'stale element reference',
    )
    assert.equal(
      (await call('POST', s + '/url', { url: 'file:///etc/hosts' })).value.error,
      'invalid argument',
    )
    await ok('DELETE', '')
    assert.equal((await call('GET', s + '/title')).value.error, 'invalid session id')
    console.log(
      'WebDriver session passed trusted input, Hangul, popups, cookies, screenshots and limits',
    )
  } finally {
    child.kill()
    site.close()
  }
}
main().catch((e) => {
  console.error(e)
  process.exitCode = 1
})
