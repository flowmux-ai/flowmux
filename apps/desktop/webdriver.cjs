// SPDX-License-Identifier: GPL-3.0-or-later
// The WebDriver subset of GTK's macOS automation server (docs/webkit-automation.md):
// new ephemeral windows only, loopback only, no browser origins.
const http = require('node:http')
const { randomUUID } = require('node:crypto')
const ELEMENT = 'element-6066-11e4-a52e-4f735466cecf'
const MAX_TIMEOUT = 300000

class Failure extends Error {
  constructor(error, message, status = 500) {
    super(message)
    this.error = error
    this.status = status
  }
}
const unsupported = (what) => new Failure('unsupported operation', what + ' is not supported')
const invalid = (message) => new Failure('invalid argument', message, 400)

// Accept numeric loopback addresses only, as the GTK server does.
function listenAddress(value) {
  const m = /^(?:\[(::1)\]|(127(?:\.\d{1,3}){3})):(\d{1,5})$/.exec(value || '')
  const port = m && Number(m[3])
  if (!m || !port || port > 65535 || (m[2] && m[2].split('.').some((n) => Number(n) > 255)))
    throw Error('FLOWMUX_WEBDRIVER_SERVER must be a numeric loopback address and port')
  return { host: m[1] || m[2], port }
}
function timeouts(old, body) {
  const next = { ...old }
  for (const [key, value] of Object.entries(body || {})) {
    if (!['script', 'pageLoad', 'implicit'].includes(key)) throw invalid('Unknown timeout ' + key)
    if (!Number.isInteger(value) || value < 0 || value > MAX_TIMEOUT)
      throw invalid('Timeouts must be finite and at most ' + MAX_TIMEOUT + ' ms')
    next[key] = value
  }
  return next
}
function checkUrl(url) {
  let parsed
  try {
    parsed = new URL(url)
  } catch {
    throw invalid('Invalid URL')
  }
  if (!['http:', 'https:', 'about:', 'data:'].includes(parsed.protocol))
    throw invalid('Use an HTTP, HTTPS, about: or data: URL')
  return parsed.href
}
// WebDriver key codes for the keys GTK's endpoint accepts.
const special = {
  '\uE003': ['Backspace', 8],
  '\uE004': ['Tab', 9],
  '\uE006': ['Enter', 13, '\r'],
  '\uE007': ['Enter', 13, '\r'],
  '\uE008': ['Shift', 16],
  '\uE009': ['Control', 17],
  '\uE00A': ['Alt', 18],
  '\uE00C': ['Escape', 27],
  '\uE00D': [' ', 32, ' '],
  '\uE00E': ['PageUp', 33],
  '\uE00F': ['PageDown', 34],
  '\uE010': ['End', 35],
  '\uE011': ['Home', 36],
  '\uE012': ['ArrowLeft', 37],
  '\uE013': ['ArrowUp', 38],
  '\uE014': ['ArrowRight', 39],
  '\uE015': ['ArrowDown', 40],
  '\uE016': ['Insert', 45],
  '\uE017': ['Delete', 46],
  '\uE03D': ['Meta', 91],
}
for (let n = 1; n <= 12; n++) special[String.fromCharCode(0xe030 + n)] = ['F' + n, 111 + n]
// Windows virtual key codes on a US keyboard. A character code here would name
// an editing key instead: '.' is Delete and "'" is the Right arrow.
const punctuation = {}
for (const [code, chars] of [
  ...[...')!@#$%^&*('].map((c, i) => [48 + i, c]),
  ...[';:', '=+', ',<', '-_', '.>', '/?', '`~'].map((pair, i) => [186 + i, pair]),
  ...['[{', '\\|', ']}', '\'"'].map((pair, i) => [219 + i, pair]),
])
  for (const c of chars) punctuation[c] = code
function virtualKey(value) {
  if (/^[a-z0-9 ]$/i.test(value)) return value.toUpperCase().charCodeAt(0)
  return punctuation[value] ?? 0
}
const modifierBits = { Alt: 1, Control: 2, Meta: 4, Shift: 8 }
// One CDP key event; text keys carry their text so pages see trusted input.
function keyEvent(value, down, modifiers) {
  const known = special[value]
  if (!known && /[\uE000-\uF8FF]/.test(value)) throw unsupported('This key')
  const [key, code, text] = known || [value, virtualKey(value), value]
  const typed = text && !(modifiers & (modifierBits.Control | modifierBits.Meta))
  return {
    type: down ? (typed ? 'keyDown' : 'rawKeyDown') : 'keyUp',
    key,
    modifiers,
    windowsVirtualKeyCode: code,
    ...(down && typed && { text, unmodifiedText: text }),
  }
}

// Page-side helpers. They run in the page's world through CDP and keep no
// state in the DOM; element references are CDP remote objects.
const locate = `function (using, value) {
  const root = this === window ? document : this
  if (using === 'css selector') return [...root.querySelectorAll(value)]
  if (using === 'tag name') return [...root.getElementsByTagName(value)]
  if (using === 'link text' || using === 'partial link text')
    return [...root.querySelectorAll('a')].filter((a) => {
      const text = a.innerText.trim()
      return using === 'link text' ? text === value : text.includes(value)
    })
  if (using === 'xpath') {
    const found = document.evaluate(value, root, null, XPathResult.ORDERED_NODE_SNAPSHOT_TYPE, null)
    return Array.from({ length: found.snapshotLength }, (_, i) => found.snapshotItem(i))
  }
  throw Error('Unknown locator')
}`
const wrap = (body) => `async function (...args) {
  const value = await (${body}).apply(this, args)
  const nodes = []
  const walk = (x) =>
    x instanceof Element ? { '${ELEMENT}': nodes.push(x) - 1 }
    : Array.isArray(x) || x instanceof NodeList || x instanceof HTMLCollection ? Array.from(x, walk)
    : x && typeof x === 'object' && Object.getPrototypeOf(x) === Object.prototype
      ? Object.fromEntries(Object.entries(x).map(([k, y]) => [k, walk(y)]))
    : x === undefined ? null : x
  return [JSON.stringify(walk(value)), nodes]
}`

function run(address) {
  const { app, BrowserWindow, session: sessions } = require('electron')
  const { host, port } = listenAddress(address)
  // A separate process with its own profile, like GTK's automation process.
  // Sessions use in-memory partitions; the profile holds no site data.
  app.setPath('userData', require('node:path').join(app.getPath('appData'), 'flowmux-webdriver'))
  app.on('window-all-closed', () => {})
  const active = new Map()

  async function cdp(wc, method, params) {
    if (!wc.debugger.isAttached()) wc.debugger.attach('1.3')
    try {
      return await wc.debugger.sendCommand(method, params)
    } catch (e) {
      if (/find (object|context)|context.*destroyed|same JavaScript world/i.test(e.message))
        throw new Failure('stale element reference', 'The element is no longer attached')
      throw e
    }
  }
  function open(s, url = 'about:blank') {
    const win = new BrowserWindow({
      width: 1280,
      height: 800,
      title: 'Flowmux · WebDriver',
      webPreferences: { session: s.store, sandbox: true, contextIsolation: true },
    })
    adopt(s, win)
    win.loadURL(url).catch(() => {})
    return win
  }
  function adopt(s, win) {
    const handle = randomUUID()
    s.windows.set(handle, win)
    s.current ??= handle
    win.on('page-title-updated', (e) => e.preventDefault())
    win.on('closed', () => s.windows.delete(handle))
    // Popups stay in the same automation session.
    win.webContents.setWindowOpenHandler(() => ({
      action: 'allow',
      overrideBrowserWindowOptions: { title: 'Flowmux · WebDriver' },
    }))
    win.webContents.on('did-create-window', (child) => adopt(s, child))
    return handle
  }
  const windowOf = (s) => {
    const win = s.windows.get(s.current)
    if (!win || win.isDestroyed()) throw new Failure('no such window', 'The window is closed', 404)
    return win
  }
  // Run a page function with WebDriver arguments and return WebDriver JSON.
  async function call(s, body, args = [], self) {
    const wc = windowOf(s).webContents
    const target =
      self ??
      (await cdp(wc, 'Runtime.evaluate', { expression: 'window', objectGroup: s.id })).result
        .objectId
    const values = args.map((a) => {
      const id = a && typeof a === 'object' && a[ELEMENT]
      if (!id) return { value: a }
      const el = s.elements.get(id)
      if (!el || el.wc !== wc) throw new Failure('no such element', 'Unknown element', 404)
      return { objectId: el.objectId }
    })
    const done = await cdp(wc, 'Runtime.callFunctionOn', {
      objectId: target,
      functionDeclaration: wrap(body),
      arguments: values,
      awaitPromise: true,
      objectGroup: s.id,
    })
    if (done.exceptionDetails)
      throw new Failure(
        'javascript error',
        done.exceptionDetails.exception?.description || done.exceptionDetails.text,
      )
    const parts = await cdp(wc, 'Runtime.getProperties', {
      objectId: done.result.objectId,
      ownProperties: true,
    })
    const json = parts.result.find((p) => p.name === '0').value.value
    const list = parts.result.find((p) => p.name === '1').value.objectId
    const nodes = (
      await cdp(wc, 'Runtime.getProperties', { objectId: list, ownProperties: true })
    ).result
      .filter((p) => /^\d+$/.test(p.name))
      .map((p) => p.value.objectId)
    const ids = nodes.map((objectId) => {
      const id = randomUUID()
      s.elements.set(id, { wc, objectId })
      return id
    })
    return JSON.parse(json, (key, value) =>
      value && typeof value === 'object' && ELEMENT in value
        ? { [ELEMENT]: ids[value[ELEMENT]] }
        : value,
    )
  }
  const element = (s, id) => {
    const el = s.elements.get(id)
    if (!el) throw new Failure('no such element', 'Unknown element', 404)
    return { [ELEMENT]: id }
  }
  async function find(s, body, from, many) {
    const { using, value } = body || {}
    if (typeof using !== 'string' || typeof value !== 'string') throw invalid('Missing locator')
    if (!['css selector', 'tag name', 'link text', 'partial link text', 'xpath'].includes(using))
      throw invalid('Unknown locator')
    const deadline = Date.now() + s.timeouts.implicit
    for (;;) {
      const found = await call(
        s,
        `function (root, using, value) { return (${locate}).call(root || this, using, value) }`,
        [from ? element(s, from) : null, using, value],
      )
      if (found.length || Date.now() >= deadline) {
        if (many) return found
        if (!found.length) throw new Failure('no such element', 'No element matches', 404)
        return found[0]
      }
      await new Promise((resolve) => setTimeout(resolve, 100))
    }
  }
  async function center(s, id) {
    const [x, y] = await call(
      s,
      `function (el) {
        el.scrollIntoView({ block: 'center', inline: 'center' })
        const r = el.getClientRects()[0]
        if (!r) throw Error('Element is not displayed')
        return [r.x + r.width / 2, r.y + r.height / 2]
      }`,
      [element(s, id)],
    )
    return { x, y }
  }
  async function keys(s, text) {
    const wc = windowOf(s).webContents
    for (const ch of text) {
      if (ch === '\uE000') {
        for (const name of Object.keys(s.held)) await press(s, name, false)
        continue
      }
      const known = special[ch]
      if (!known && !/[\uE000-\uF8FF]/.test(ch) && (ch.codePointAt(0) > 126 || ch < ' ')) {
        // Korean and other non-ASCII text goes in as committed input.
        await cdp(wc, 'Input.insertText', { text: ch })
        continue
      }
      if (known && modifierBits[known[0]]) {
        await press(s, ch, !s.held[ch])
        continue
      }
      await press(s, ch, true)
      await press(s, ch, false)
    }
  }
  async function press(s, value, down) {
    const name = special[value]?.[0]
    if (modifierBits[name]) {
      if (down) s.held[value] = true
      else delete s.held[value]
    }
    const modifiers = Object.keys(s.held).reduce((m, k) => m | modifierBits[special[k][0]], 0)
    await cdp(windowOf(s).webContents, 'Input.dispatchKeyEvent', keyEvent(value, down, modifiers))
  }
  async function navigate(s, go) {
    const wc = windowOf(s).webContents
    const loaded = new Promise((resolve) => wc.once('did-stop-loading', resolve))
    const timer = new Promise((_, reject) =>
      setTimeout(() => reject(new Failure('timeout', 'Page load timed out')), s.timeouts.pageLoad),
    )
    go(wc)
    await Promise.race([loaded, timer])
  }

  const start = (body) => {
    const id = randomUUID()
    const s = {
      id,
      store: sessions.fromPartition('flowmux-webdriver-' + id),
      windows: new Map(),
      elements: new Map(),
      held: {},
      timeouts: { script: 30000, pageLoad: MAX_TIMEOUT, implicit: 0 },
    }
    const always = body?.capabilities?.alwaysMatch || {}
    if (always.browserName && always.browserName !== 'Flowmux')
      throw new Failure('session not created', 'Use browserName Flowmux')
    active.set(id, s)
    open(s)
    return {
      sessionId: id,
      capabilities: {
        browserName: 'Flowmux',
        browserVersion: process.versions.electron,
        platformName: process.platform,
        acceptInsecureCerts: false,
        timeouts: s.timeouts,
      },
    }
  }
  const routes = [
    [
      'DELETE',
      /^$/,
      async (s) => {
        active.delete(s.id)
        for (const win of s.windows.values()) if (!win.isDestroyed()) win.destroy()
        await s.store.clearStorageData()
        return null
      },
    ],
    ['GET', /^\/timeouts$/, (s) => s.timeouts],
    ['POST', /^\/timeouts$/, (s, body) => ((s.timeouts = timeouts(s.timeouts, body)), null)],
    [
      'POST',
      /^\/url$/,
      async (s, body) => {
        const url = checkUrl(body?.url)
        await navigate(s, (wc) => wc.loadURL(url).catch(() => {}))
        return null
      },
    ],
    ['GET', /^\/url$/, (s) => windowOf(s).webContents.getURL()],
    ['GET', /^\/title$/, (s) => windowOf(s).webContents.getTitle()],
    [
      'POST',
      /^\/back$/,
      (s) => navigate(s, (wc) => wc.navigationHistory.goBack()).then(() => null),
    ],
    [
      'POST',
      /^\/forward$/,
      (s) => navigate(s, (wc) => wc.navigationHistory.goForward()).then(() => null),
    ],
    ['POST', /^\/refresh$/, (s) => navigate(s, (wc) => wc.reload()).then(() => null)],
    [
      'GET',
      /^\/source$/,
      (s) => call(s, 'function () { return document.documentElement.outerHTML }'),
    ],
    ['GET', /^\/window$/, (s) => (windowOf(s), s.current)],
    ['GET', /^\/window\/handles$/, (s) => [...s.windows.keys()]],
    [
      'POST',
      /^\/window$/,
      (s, body) => {
        if (!s.windows.has(body?.handle)) throw new Failure('no such window', 'Unknown window', 404)
        s.current = body.handle
        return null
      },
    ],
    [
      'DELETE',
      /^\/window$/,
      (s) => {
        windowOf(s).destroy()
        return [...s.windows.keys()]
      },
    ],
    [
      'POST',
      /^\/window\/new$/,
      (s) => {
        const win = open(s)
        const handle = [...s.windows].find(([, w]) => w === win)[0]
        return { handle, type: 'window' }
      },
    ],
    ['POST', /^\/element$/, (s, body) => find(s, body, null, false)],
    ['POST', /^\/elements$/, (s, body) => find(s, body, null, true)],
    ['POST', /^\/element\/([^/]+)\/element$/, (s, body, [id]) => find(s, body, id, false)],
    ['POST', /^\/element\/([^/]+)\/elements$/, (s, body, [id]) => find(s, body, id, true)],
    [
      'GET',
      /^\/element\/active$/,
      async (s) => {
        const el = await call(s, 'function () { return document.activeElement }')
        if (!el) throw new Failure('no such element', 'No element has focus', 404)
        return el
      },
    ],
    ...Object.entries({
      text: 'function (el) { return el.innerText }',
      name: 'function (el) { return el.localName }',
      rect: 'function (el) { const r = el.getBoundingClientRect(); return { x: r.x + scrollX, y: r.y + scrollY, width: r.width, height: r.height } }',
      enabled: 'function (el) { return !el.disabled }',
      selected: 'function (el) { return !!(el.checked || el.selected) }',
      displayed:
        'function (el) { return el.checkVisibility ? el.checkVisibility() : !!el.getClientRects().length }',
    }).map(([name, fn]) => [
      'GET',
      new RegExp('^/element/([^/]+)/' + name + '$'),
      (s, _, [id]) => call(s, fn, [element(s, id)]),
    ]),
    [
      'GET',
      /^\/element\/([^/]+)\/(attribute|property|css)\/([^/]+)$/,
      (s, _, [id, kind, name]) =>
        call(
          s,
          {
            attribute: 'function (el, n) { return el.getAttribute(n) }',
            property: 'function (el, n) { return el[n] }',
            css: 'function (el, n) { return getComputedStyle(el).getPropertyValue(n) }',
          }[kind],
          [element(s, id), decodeURIComponent(name)],
        ),
    ],
    [
      'POST',
      /^\/element\/([^/]+)\/click$/,
      async (s, _, [id]) => {
        const { x, y } = await center(s, id)
        const win = windowOf(s)
        win.focus()
        for (const type of ['mouseMoved', 'mousePressed', 'mouseReleased'])
          await cdp(win.webContents, 'Input.dispatchMouseEvent', {
            type,
            x,
            y,
            button: type === 'mouseMoved' ? 'none' : 'left',
            clickCount: 1,
          })
        return null
      },
    ],
    [
      'POST',
      /^\/element\/([^/]+)\/clear$/,
      async (s, _, [id]) => {
        windowOf(s).focus()
        const empty = await call(
          s,
          `function (el) {
            el.focus()
            if ('value' in el && el.select) el.select()
            else if (el.isContentEditable) getSelection().selectAllChildren(el)
            else throw Error('Element is not editable')
            return !(el.value ?? el.textContent)
          }`,
          [element(s, id)],
        )
        if (!empty) await keys(s, '\uE017')
        return null
      },
    ],
    [
      'POST',
      /^\/element\/([^/]+)\/value$/,
      async (s, body, [id]) => {
        if (typeof body?.text !== 'string') throw invalid('Missing text')
        windowOf(s).focus()
        await call(
          s,
          `function (el) {
            if (document.activeElement !== el) el.focus()
            if (el.setSelectionRange && typeof el.value === 'string')
              try { el.setSelectionRange(el.value.length, el.value.length) } catch {}
          }`,
          [element(s, id)],
        )
        await keys(s, body.text)
        return null
      },
    ],
    [
      'POST',
      /^\/execute\/sync$/,
      (s, body) => {
        if (typeof body?.script !== 'string' || !Array.isArray(body.args ?? []))
          throw invalid('Missing script')
        return Promise.race([
          call(s, 'function () {' + body.script + '\n}', body.args ?? []),
          new Promise((_, reject) =>
            setTimeout(
              () => reject(new Failure('script timeout', 'Script timed out')),
              s.timeouts.script,
            ),
          ),
        ])
      },
    ],
    [
      'GET',
      /^\/cookie(?:\/([^/]+))?$/,
      async (s, _, [name]) => {
        const url = windowOf(s).webContents.getURL()
        const list = (await s.store.cookies.get({ url })).map((c) => ({
          name: c.name,
          value: c.value,
          path: c.path,
          domain: c.domain,
          secure: c.secure,
          httpOnly: c.httpOnly,
          ...(c.expirationDate && { expiry: Math.floor(c.expirationDate) }),
          sameSite: { no_restriction: 'None', lax: 'Lax', strict: 'Strict' }[c.sameSite] || 'Lax',
        }))
        if (name === undefined) return list
        const one = list.find((c) => c.name === decodeURIComponent(name))
        if (!one) throw new Failure('no such cookie', 'No such cookie', 404)
        return one
      },
    ],
    [
      'GET',
      /^\/screenshot$/,
      async (s) => (await windowOf(s).webContents.capturePage()).toPNG().toString('base64'),
    ],
    [
      'POST',
      /^\/actions$/,
      async (s, body) => {
        const sources = body?.actions
        if (!Array.isArray(sources)) throw invalid('Missing actions')
        if (sources.length !== 1 || sources[0].type !== 'key')
          throw unsupported('Pointer, wheel and multi-source actions')
        windowOf(s).focus()
        for (const step of sources[0].actions || []) {
          if (step.type === 'pause') {
            const ms = step.duration ?? 0
            if (!Number.isInteger(ms) || ms < 0 || ms > MAX_TIMEOUT) throw invalid('Invalid pause')
            await new Promise((resolve) => setTimeout(resolve, ms))
          } else if (step.type === 'keyDown' || step.type === 'keyUp') {
            if (typeof step.value !== 'string' || [...step.value].length !== 1)
              throw invalid('Invalid key')
            if (!special[step.value] && step.value.codePointAt(0) > 126) {
              if (step.type === 'keyDown')
                await cdp(windowOf(s).webContents, 'Input.insertText', { text: step.value })
            } else await press(s, step.value, step.type === 'keyDown')
          } else throw invalid('Unknown key action')
        }
        return null
      },
    ],
    [
      'DELETE',
      /^\/actions$/,
      async (s) => {
        for (const value of Object.keys(s.held)) await press(s, value, false)
        return null
      },
    ],
  ]

  async function handle(req, body) {
    const url = new URL(req.url, 'http://localhost')
    const m = /^\/session\/([^/]+)(\/.*)?$/.exec(url.pathname)
    const route = m ? m[2] || '' : url.pathname
    let s
    if (m) {
      s = active.get(m[1])
      if (!s) throw new Failure('invalid session id', 'Unknown session', 404)
    }
    if (!m && req.method === 'GET' && route === '/status')
      return { ready: true, message: 'Flowmux WebDriver' }
    if (!m && req.method === 'POST' && route === '/session') return start(body)
    for (const [method, pattern, fn] of m ? routes : []) {
      const found = pattern.exec(route)
      if (found && method === req.method) return fn(s, body, found.slice(1))
    }
    // Frames, shadow roots, alerts, uploads, cookie writes and window sizing
    // are outside GTK's subset too.
    if (m) throw unsupported(req.method + ' ' + route)
    throw new Failure('unknown command', 'Unknown command', 404)
  }
  const server = http.createServer((req, res) => {
    const reply = (status, value) => {
      res.writeHead(status, { 'content-type': 'application/json; charset=utf-8' })
      res.end(JSON.stringify({ value }))
    }
    // Browsers send Origin; WebDriver clients do not. Pages must not drive this.
    if (req.headers.origin)
      return reply(403, { error: 'unknown error', message: 'Browser origins are rejected' })
    let data = ''
    req.setEncoding('utf8')
    req.on('data', (chunk) => {
      data += chunk
      if (data.length > 64 * 1024 * 1024) req.destroy()
    })
    req.on('end', async () => {
      try {
        let body = {}
        if (data) {
          try {
            body = JSON.parse(data)
          } catch {
            throw invalid('Invalid JSON')
          }
        }
        reply(200, (await handle(req, body)) ?? null)
      } catch (e) {
        const failure = e instanceof Failure ? e : new Failure('unknown error', e.message)
        reply(failure.status, { error: failure.error, message: failure.message, stacktrace: '' })
      }
    })
  })
  app.whenReady().then(() => {
    server.listen(port, host, () => console.log('Flowmux WebDriver listening on ' + address))
    server.on('error', (e) => {
      console.error('Could not start WebDriver:', e.message)
      app.exit(1)
    })
  })
}
module.exports = { run, listenAddress, timeouts, checkUrl, keyEvent }
