// SPDX-License-Identifier: GPL-3.0-or-later
// Keep CLI scripts in the page world. The private DOM registry lives in
// a separate Chromium world and is replaced on each snapshot.
const { setTimeout: delay } = require('node:timers/promises')
const { randomUUID } = require('node:crypto')
const { DialogPending, whileReady } = require('./page-dialogs.cjs')
const world = 1101
let serial = 0
const value = (text) => ({ browser_result: { value: String(text) } })
const bool = (value) => ({ browser_bool_result: { value } })
const takeRef = (ref) => String(ref).replace(/^@/, '')
async function run(wc, code, signal) {
  const script =
    '(async()=>{try{return {ok:await (' +
    code +
    '\n)}}catch(e){return {failure:String(e.message||e)}}})()'
  const result = await whileReady(
    wc,
    () => wc.executeJavaScriptInIsolatedWorld(world, [{ code: script }]),
    signal,
  )
  if (!result || result.failure)
    throw Error(result?.failure || 'Page changed during browser action')
  return result.ok
}
function refElement(token, selector) {
  const r = globalThis.__flowmuxRefs?.get(token)
  if (
    !r?.el.isConnected ||
    r.el.getRootNode() !== r.root ||
    r.root.querySelector(selector) !== r.el ||
    r.frames.some((frame) => !frame.el.isConnected || frame.el.contentDocument !== frame.document)
  )
    throw Error('Stale element ref. Take a fresh snapshot')
  return r.el
}
function resolve(tab, ref) {
  if (!ref) return 'null'
  const token = takeRef(ref)
  const selector = tab.refs?.get(token)
  if (!selector) throw Error('Stale element ref. Take a fresh snapshot')
  return (
    '(' +
    refElement.toString() +
    ')(' +
    JSON.stringify(token) +
    ',' +
    JSON.stringify(selector) +
    ')'
  )
}
function probe(tab, condition) {
  let [type] = Object.keys(condition || {})
  let needle = condition?.[type]
  let element = 'null'
  if (type === 'Element') {
    if (!needle?.target || !needle.expect) throw Error('Expected element target and condition')
    element = resolve(tab, needle.target)
    const [key] = Object.keys(needle.expect)
    const expected = needle.expect[key]
    type = key === 'State' ? 'ElementState' : key
    needle = { value: expected, state: expected, before: expected?.before }
  }
  if (typeof needle === 'string') {
    const str = JSON.stringify(needle)
    switch (type) {
      case 'ReadyState':
        return 'document.readyState===' + str
      case 'Text':
        return 'document.body?.innerText.includes(' + str + ')'
      case 'Selector':
        return '!!document.querySelector(' + str + ')'
      case 'Url':
        return 'location.href.includes(' + str + ')'
      case 'UrlExact':
        return 'location.href===' + str
    }
  }
  if (element === 'null' && typeof needle?.selector !== 'string')
    throw Error('Unsupported browser wait condition')
  const state = type === 'ElementState' ? needle.state : type
  if (
    ![
      'Value',
      'Text',
      'TextChanged',
      'ValueChanged',
      'visible',
      'hidden',
      'enabled',
      'disabled',
      'checked',
      'unchecked',
      'selected',
      'expanded',
      'editable',
      'focused',
      'invalid',
    ].includes(state)
  )
    throw Error('Unknown element condition')
  return (
    '(' +
    matches.toString() +
    ')(' +
    JSON.stringify(state) +
    ',' +
    JSON.stringify(needle) +
    ',' +
    element +
    ')'
  )
}
function matches(state, q, target) {
  const el = target || document.querySelector(q.selector)
  const changing = state === 'TextChanged' || state === 'ValueChanged'
  if (!el && changing && q.before == null) throw Error('Change target not found')
  if (!el) return state === 'hidden'
  // Match the native selector checks through slots, shadow hosts and frames.
  // Read geometry only for visibility waits, never while polling text or values.
  if (
    state === 'visible' ||
    state === 'hidden' ||
    state === 'enabled' ||
    state === 'disabled' ||
    state === 'editable'
  ) {
    const visibility = state === 'visible' || state === 'hidden'
    if (visibility) {
      const rect = el.getBoundingClientRect()
      if (
        rect.width < 1 ||
        rect.height < 1 ||
        el.ownerDocument.defaultView.getComputedStyle(el).visibility === 'hidden'
      )
        return state === 'hidden'
    } else if (el.matches(':disabled')) return state === 'disabled'
    for (
      let node = el;
      node;
      node =
        node.assignedSlot ||
        node.parentElement ||
        node.getRootNode().host ||
        node.ownerDocument.defaultView.frameElement
    ) {
      if (visibility) {
        const style = node.ownerDocument.defaultView.getComputedStyle(node)
        if (
          Number(style.opacity) === 0 ||
          style.display === 'none' ||
          (node.matches('iframe,frame') && style.visibility !== 'visible')
        )
          return state === 'hidden'
      } else if (node.matches('[inert],[aria-disabled=true]')) return state === 'disabled'
    }
    if (state === 'editable')
      return (
        el.isContentEditable ||
        (el.matches('input,textarea') &&
          !el.readOnly &&
          ![
            'button',
            'checkbox',
            'color',
            'file',
            'hidden',
            'image',
            'radio',
            'range',
            'reset',
            'submit',
          ].includes(el.type))
      )
    return state === 'visible' || state === 'enabled'
  }
  if (['Value', 'ValueChanged'].includes(state) && el.matches('input[type=password]'))
    throw Error('Password values are redacted')
  if (changing && q.before == null) {
    const baseline = state === 'TextChanged' ? el.innerText : el.value
    if (typeof baseline !== 'string') throw Error('Change target has no text value')
    return { baseline }
  }
  switch (state) {
    case 'Text':
      return el.innerText === q.value
    case 'Value':
      return el.value === q.value
    case 'TextChanged':
      return el.innerText !== q.before
    case 'ValueChanged':
      return el.value !== q.before
    case 'checked':
      return el.checked === true || el.matches('[aria-checked=true]')
    case 'unchecked':
      return el.checked === false || el.matches('[aria-checked=false]')
    case 'selected':
      return el.selected === true || el.matches('[aria-selected=true]')
    case 'expanded':
      return el.matches('[aria-expanded=true]')
    case 'focused':
      return el === el.getRootNode().activeElement
    case 'invalid':
      return el.matches(':invalid,[aria-invalid=true]')
  }
}
function downloadId(condition) {
  if (!Object.hasOwn(condition ?? {}, 'DownloadComplete')) return null
  const id = condition.DownloadComplete?.id
  if (Object.keys(condition).length !== 1 || !Number.isSafeInteger(id) || id < 1)
    throw Error('Expected a positive download ID')
  return id
}
function popupCondition(condition, baseline) {
  if (!Object.hasOwn(condition ?? {}, 'PopupReady')) return null
  const popup = condition.PopupReady
  if (
    Object.keys(condition).length !== 1 ||
    typeof popup?.url !== 'string' ||
    (popup.after_sequence != null &&
      (!Number.isSafeInteger(popup.after_sequence) || popup.after_sequence < 0))
  )
    throw Error('Expected a popup URL and optional event sequence')
  popup.after_sequence ??= baseline
  return popup
}
// Match GTK expression and function-body forms. A transient exception
// means the page is not ready. Never retry a throwing expression as a body.
function pagePredicate(source) {
  let predicate
  try {
    predicate = Function('return (' + source + ')')
  } catch {
    predicate = Function(source)
  }
  try {
    const value = predicate()
    return Boolean(typeof value === 'function' ? value() : value)
  } catch {
    return false
  }
}
async function waitFor(ctx) {
  const { tabs, id, valid, query: q } = ctx
  const signal = tabs.get(id)?.control.changed.signal
  if (!signal) throw Error('Browser target changed')
  let script
  const scripted = Object.hasOwn(q.condition ?? {}, 'Js')
  if (scripted) {
    if (Object.keys(q.condition).length !== 1 || typeof q.condition.Js !== 'string')
      throw Error('Expected a JavaScript predicate')
    script = '(' + pagePredicate + ')(' + JSON.stringify(q.condition.Js) + ')'
  }
  const download = downloadId(q.condition)
  const popup = popupCondition(q.condition, tabs.get(id)?.control.sequence)
  if (
    !Number.isSafeInteger(q.timeout_ms) ||
    !Number.isSafeInteger(q.poll_ms) ||
    q.timeout_ms <= 0 ||
    q.poll_ms <= 0
  )
    throw Error('Expected positive timeouts')
  const limit = Math.min(120000, q.timeout_ms) // Limit long-lived CLI connections.
  const deadline = performance.now() + limit
  const timeout = AbortSignal.timeout(limit)
  const probeSignal = AbortSignal.any([signal, timeout])
  while (performance.now() < deadline) {
    if (!valid()) throw Error('Browser target changed')
    const wc = tabs.get(id)?.view.webContents
    if (download != null) {
      if (tabs.get(id)?.downloads.complete(download)) return bool(true)
    } else if (popup) {
      for (const e of tabs.get(id).control.events) {
        if (e.kind !== 'popup' || e.sequence <= popup.after_sequence) continue
        const child = tabs.get(e.identifier)
        if (!child || child.pending || child.view.webContents.isDestroyed()) continue
        const contents = child.view.webContents
        // An initial empty document can finish without a navigation or
        // did-finish-load. Never treat a pending HTTP popup as that document.
        const url = contents.getURL() || (child.blankPopup ? 'about:blank' : '')
        if (url !== popup.url) continue
        if (
          child.loaded ||
          (child.blankPopup && url === 'about:blank' && !contents.isLoadingMainFrame())
        )
          return bool(true)
      }
    } else if (tabs.get(id)?.dialogs?.current) {
      throw new DialogPending()
    } else if (wc?.getURL() && !wc.isLoadingMainFrame()) {
      // Chromium queues scripts during navigation, even past a timeout or handoff.
      try {
        script ??= probe(tabs.get(id), q.condition)
        const result = scripted
          ? await whileReady(wc, () => wc.executeJavaScript(script), probeSignal)
          : await run(wc, script, probeSignal)
        if (performance.now() >= deadline) return bool(false)
        if (typeof result?.baseline === 'string') {
          const pair = q.condition.Element?.expect || q.condition
          Object.values(pair)[0].before = result.baseline
          script = probe(tabs.get(id), q.condition)
        } else if (result === true) {
          if (!valid()) throw Error('Browser target changed')
          return bool(true)
        }
      } catch (e) {
        signal.throwIfAborted()
        if (timeout.aborted) return bool(false)
        if (e instanceof DialogPending || wc.isDestroyed() || !wc.isLoadingMainFrame()) throw e
      }
    }
    const left = deadline - performance.now()
    if (left <= 0) return bool(false)
    await delay(Math.min(left, Math.max(20, q.poll_ms)), undefined, { signal }).catch((e) => {
      throw signal.reason ?? e
    })
  }
  return bool(false)
}
function checked(result) {
  if (typeof result !== 'string') throw Error('Missing browser result')
  if (result.startsWith('error:')) throw Error(result.slice(6).trim())
  return result
}
function tryPointer(wc, tab, verb, geometry) {
  const { x, y, width, height, end } = JSON.parse(geometry)
  const bounds = tab.view.getBounds()
  if (![x, y, width, height].every(Number.isFinite) || x < 0 || y < 0 || x >= width || y >= height)
    throw Error('Target outside viewport')
  // WebContentsView can resize before Chromium lays out the new CSS viewport.
  const zoom = wc.getZoomFactor()
  if (Math.abs(bounds.width / zoom - width) > 1 || Math.abs(bounds.height / zoom - height) > 1)
    return false
  const pos = {
    x: Math.round((x * bounds.width) / width),
    y: Math.round((y * bounds.height) / height),
  }
  wc.sendInputEvent({ type: 'mouseMove', ...pos })
  if (verb === 'browser_hover') return true
  if (verb === 'browser_drag') {
    const to = {
      x: Math.round((end.x * bounds.width) / end.width),
      y: Math.round((end.y * bounds.height) / end.height),
    }
    wc.sendInputEvent({ ...pos, type: 'mouseDown', button: 'left', clickCount: 1 })
    for (let i = 1; i <= 12; i++)
      wc.sendInputEvent({
        type: 'mouseMove',
        button: 'left',
        modifiers: ['leftButtonDown'],
        x: Math.round(pos.x + ((to.x - pos.x) * i) / 12),
        y: Math.round(pos.y + ((to.y - pos.y) * i) / 12),
      })
    wc.sendInputEvent({ ...to, type: 'mouseUp', button: 'left', clickCount: 1 })
    return true
  }
  for (let clickCount = 1; clickCount <= (verb === 'browser_dbl_click' ? 2 : 1); clickCount++) {
    for (const type of ['mouseDown', 'mouseUp'])
      wc.sendInputEvent({ ...pos, type, clickCount, button: 'left' })
  }
  return true
}
function keypress(wc, plan) {
  const modifiers = Object.keys(plan.modifiers).filter((k) => plan.modifiers[k])
  const keyCode =
    { ArrowLeft: 'Left', ArrowRight: 'Right', ArrowUp: 'Up', ArrowDown: 'Down', ' ': 'Space' }[
      plan.key
    ] || plan.key
  wc.sendInputEvent({ type: 'keyDown', keyCode, modifiers })
  if (
    plan.key === 'Enter' ||
    (plan.key.length === 1 &&
      !plan.modifiers.control &&
      !plan.modifiers.alt &&
      !plan.modifiers.meta)
  )
    wc.sendInputEvent({
      type: 'char',
      keyCode: plan.key === 'Enter' ? '\r' : plan.event,
      modifiers,
    })
  wc.sendInputEvent({ type: 'keyUp', keyCode, modifiers })
}
function validate(el, action, expected) {
  const matched =
    action === 'check'
      ? el.checked === expected
      : el.value === expected ||
        (action === 'select' &&
          Array.from(el.selectedOptions || []).some((o) => o.textContent.trim() === expected))
  return { matched, valid: !el.matches(':invalid,[aria-invalid="true"]') }
}
async function form(ctx, tab, guard) {
  const { fields } = ctx.query
  if (!Array.isArray(fields) || !fields.length || fields.length > 20)
    throw Error('Form requires between 1 and 20 fields')
  const seen = new Set()
  const tasks = fields.map(({ target, action }) => {
    if (!target || seen.has(takeRef(target))) throw Error('Form targets must be unique')
    seen.add(takeRef(target))
    const element = resolve(tab, target)
    const [name] = Object.keys(action || {})
    if (
      Object.keys(action || {}).length !== 1 ||
      !['select', 'fill', 'check'].includes(name) ||
      typeof action[name] !== (name === 'check' ? 'boolean' : 'string')
    )
      throw Error('Invalid form action')
    const query = {
      verb: 'browser_' + (name === 'check' && !action.check ? 'uncheck' : name),
      target,
      value: action[name],
    }
    return {
      target,
      query,
      element,
      check:
        '(' +
        validate.toString() +
        ')(' +
        element +
        ',' +
        JSON.stringify(name) +
        ',' +
        JSON.stringify(action[name]) +
        ')',
    }
  })
  const wc = tab.view.webContents
  const deadline = performance.now() + 20000
  const rows = []
  for (const t of tasks) {
    const target = t.target
    if (
      tab.dialogs?.current ||
      performance.now() >= deadline ||
      !ctx.valid() ||
      wc.isDestroyed() ||
      ctx.generation !== tab.generation
    ) {
      rows.push({ target, status: 'not_run' })
      continue
    }
    try {
      const plan = await ctx.compile(tab.refs.get(takeRef(target)), t.query)
      if (plan.error) throw Error(plan.error.message)
      guard()
      checked(await run(wc, plan.code))
      guard()
      const validation = await run(wc, t.check)
      rows.push({
        target,
        status: validation.matched && validation.valid ? 'verified' : 'invalid',
        validation,
      })
    } catch (e) {
      if (e instanceof DialogPending) rows.push({ target, status: 'dialog_pending' })
      else rows.push({ target, status: 'failed', error: e.message })
    }
  }
  return value(JSON.stringify({ fields: rows, submit_command_sent: false, automatic_retry: false }))
}

async function navigate(ctx, tab) {
  const { call, id, query: q, valid } = ctx
  const wc = tab.view.webContents
  const start = performance.now()
  const action = typeof q.action === 'string' ? q.action.toLowerCase() : 'navigate'
  if (
    !['navigate', 'back', 'forward', 'reload'].includes(action) ||
    !Number.isInteger(q.timeout_ms) ||
    q.timeout_ms <= 0
  )
    throw Error('Invalid browser load')
  const moved =
    action === 'back'
      ? wc.navigationHistory.canGoBack()
      : action === 'forward'
        ? wc.navigationHistory.canGoForward()
        : true
  const generation = tab.generation || 0
  const { signal } = tab.control.changed
  let same = false
  const outcome = await new Promise((resolve, reject) => {
    if (!moved) return resolve('no_history')
    const finish = (reason) => {
      clearTimeout(timer)
      signal.removeEventListener('abort', changed)
      wc.off('did-finish-load', completed)
      wc.off('did-navigate-in-page', within)
      wc.off('did-fail-load', failed)
      wc.off('destroyed', closed)
      tab.dialogs?.waiters.delete(dialog)
      resolve(reason)
    }
    const completed = () => finish(null)
    const within = (_event, _url, main) => {
      if (main) {
        same = true
        finish(null)
      }
    }
    const failed = (_event, _code, _error, _url, main) => {
      if (main) finish('load_failed')
    }
    const closed = () => finish('closed')
    // Release the wait without cancelling a page the user has taken over.
    const changed = () => finish('control_changed')
    signal.addEventListener('abort', changed, { once: true })
    const dialog = () => finish('dialog')
    tab.dialogs?.waiters.add(dialog)
    const timer = setTimeout(() => finish('timeout'), Math.min(120000, q.timeout_ms))
    wc.once('did-finish-load', completed)
    wc.on('did-navigate-in-page', within)
    wc.on('did-fail-load', failed)
    wc.once('destroyed', closed)
    try {
      const promise = call(tab.parent, { id, action, url: q.action?.Navigate })
      if (promise) promise.catch(() => finish('load_failed'))
    } catch (e) {
      reject(e)
      finish('invalid_url')
    }
  })
  if (!valid() || wc.isDestroyed()) throw Error('Browser target changed')
  return value(
    JSON.stringify({
      moved,
      loaded: outcome === null,
      reason: outcome,
      dialog_pending: !!tab.dialogs?.current,
      url: wc.getURL(),
      title: wc.getTitle(),
      ready_state: outcome ? null : 'complete',
      document_generation: tab.generation || generation,
      elapsed_ms: Math.round(performance.now() - start),
      ...(same ? { same_document: true } : {}),
    }),
  )
}
let capturing = false
async function screenshot(ctx, tab, guard) {
  const fs = require('node:fs/promises'),
    path = require('node:path')
  const { path: file, full_page: full, element } = ctx.query
  if (
    !path.isAbsolute(file) ||
    file.startsWith('\\\\') ||
    path.extname(file).toLowerCase() !== '.png'
  )
    throw Error('Use a local PNG path')
  if (full && element) throw Error('Choose either a full page or an element')
  const wc = tab.view.webContents
  const driver = wc.debugger
  let clip
  if (element) {
    const selector = tab.refs?.get(takeRef(element))
    if (!selector) throw Error('Stale element ref. Take a fresh snapshot')
    const plan = await ctx.compile(selector, { verb: 'browser_screenshot', target: element })
    if (plan.error) throw Error(plan.error.message)
    guard()
    clip = JSON.parse(checked(await run(wc, plan.code)))
  }
  const dims = await run(
    wc,
    '({x:scrollX,y:scrollY,width:innerWidth,height:innerHeight,scale:devicePixelRatio,docW:Math.max(document.documentElement.scrollWidth,document.body?.scrollWidth||0),docH:Math.max(document.documentElement.scrollHeight,document.body?.scrollHeight||0)})',
  )
  const viewport = clip ? clip.viewport : !full
  const width = clip?.width ?? (full ? dims.docW : dims.width)
  const height = clip?.height ?? (full ? dims.docH : dims.height)
  const rect = clip?.clip || { x: 0, y: 0, width, height }
  const scale = dims.scale
  if (
    ![width, height, rect.x, rect.y, rect.width, rect.height, scale].every(Number.isFinite) ||
    rect.x < 0 ||
    rect.y < 0 ||
    rect.width <= 0 ||
    rect.height <= 0 ||
    rect.x + rect.width > width + 0.01 ||
    rect.y + rect.height > height + 0.01 ||
    Math.ceil(width * scale) * Math.ceil(height * scale) > 16777216
  )
    throw Error('Capture outside page or over 64 MiB bitmap limit')
  guard()
  // Ask Chromium to render a fresh frame rather than copying a potentially
  // stale compositor image. Only this tab is attached for the capture.
  let png
  // A hidden window may retain an old compositor surface. Request a
  // single pixel first, avoiding a second viewport-sized bitmap.
  const captureFrame = async (bounds) => {
    const copy = () => wc.capturePage(bounds, { stayHidden: true, stayAwake: true })
    try {
      return await copy()
    } catch (error) {
      // A navigation can discard Chromium's compositor surface between frames.
      if (error.message !== 'UnknownVizError') throw error
      guard()
      wc.invalidate()
      await delay(16)
      guard()
      return copy()
    }
  }
  const wake = () => captureFrame({ x: 0, y: 0, width: 1, height: 1 })
  await wake()
  guard()
  if (viewport) {
    wc.invalidate()
    await delay(110)
    guard()
    let image = await captureFrame()
    if (clip) {
      const size = image.getSize()
      const x = Math.floor((rect.x * size.width) / width),
        y = Math.floor((rect.y * size.height) / height)
      image = image.crop({
        x,
        y,
        width: Math.ceil(((rect.x + rect.width) * size.width) / width) - x,
        height: Math.ceil(((rect.y + rect.height) * size.height) / height) - y,
      })
    }
    png = image.toPNG()
  } else {
    // The tab's file chooser keeps the protocol attached; reuse that session.
    const owned = !driver.isAttached()
    if (owned) driver.attach()
    let timer
    // Keep at most one wake-up in flight while Chromium renders an
    // offscreen page. The timeout also releases the debugger attachment.
    let pending = false
    const frame = setInterval(() => {
      if (wc.isDestroyed() || pending) return
      pending = true
      wake()
        .catch(() => {})
        .finally(() => {
          pending = false
        })
    }, 80)
    try {
      const capture = driver.sendCommand('Page.captureScreenshot', {
        format: 'png',
        fromSurface: true,
        captureBeyondViewport: true,
        clip: {
          x: rect.x,
          y: rect.y,
          width: rect.width,
          height: rect.height,
          scale: 1,
        },
      })
      const { data } = await Promise.race([
        capture,
        new Promise((_, reject) => {
          timer = setTimeout(() => reject(Error('Timed out taking full-page screenshot')), 5000)
        }),
      ])
      png = Buffer.from(data, 'base64')
    } finally {
      clearInterval(frame)
      clearTimeout(timer)
      if (owned && !wc.isDestroyed() && driver.isAttached()) driver.detach()
    }
  }
  guard()
  if (png.length < 24 || png.readUInt32BE(0) !== 0x89504e47) throw Error('No PNG returned')
  await fs.writeFile(file, png, { flag: 'wx', mode: 0o600 })
  return value(file)
}
async function dispatch(ctx) {
  const { tabs, id, query: q, valid, compile, call } = ctx
  if (q.verb === 'browser_wait') return waitFor(ctx)
  const tab = tabs.get(id)
  if (!valid() || !tab) throw Error('No such live browser tab')
  const wc = tab.view.webContents
  const action = q.verb.slice(8)
  if (action === 'dialog') return value(JSON.stringify(tab.dialogs.control(q.action)))
  if (action === 'download')
    return value(JSON.stringify(await tab.downloads.control(q.action, valid)))
  if (action === 'file_chooser') {
    if (!tab.files)
      throw Error('File chooser automation is unavailable while DevTools owns this tab')
    return value(JSON.stringify(await tab.files.control(q.action)))
  }
  if (action === 'title') return value(wc.getTitle())
  if (action === 'url') return value(wc.getURL() || 'about:blank')
  if (tab.dialogs?.current) throw new DialogPending()
  if (action === 'eval' || action === 'eval_async') return evaluate(tab, q, valid)
  if (['navigate', 'back', 'forward', 'reload'].includes(action)) {
    const history = wc.navigationHistory
    const moved =
      action === 'back' ? history.canGoBack() : action === 'forward' ? history.canGoForward() : null
    const loading = call(tab.parent, { id, action, url: q.url })
    if (loading) loading.catch(() => {})
    // Like the GTK app, history moves report whether there was an entry.
    return moved === null ? 'browser_ok' : bool(moved)
  }
  // A read-only capture can overlap native input. Restore the original
  // throttling only after both have released their use of the compositor.
  let awake = false
  function hold() {
    if (!tab.holds) {
      tab.restoreThrottle = wc.getBackgroundThrottling()
      if (tab.restoreThrottle) wc.setBackgroundThrottling(false)
    }
    tab.holds = (tab.holds || 0) + 1
    awake = true
  }
  try {
    const generation = tab.generation
    function guard() {
      if (!valid() || wc.isDestroyed() || tabs.get(id) !== tab || generation !== tab.generation)
        throw Error('Browser target changed')
    }
    if (action === 'screenshot') {
      if (capturing) throw Error('Another screenshot is in progress')
      hold()
      capturing = true
      try {
        return await screenshot(ctx, tab, guard)
      } finally {
        capturing = false
      }
    }
    if (action === 'form') return await form({ ...ctx, generation }, tab, guard)
    if (action === 'load') return await navigate(ctx, tab)
    const snapshot = action === 'snapshot' || action === 'inspect'
    const ref = q.target ?? q.query?.target ?? q.query?.within ?? q.within ?? q.options?.within
    const selector = ref != null ? tab.refs?.get(takeRef(ref)) : undefined
    if (ref != null && !selector) throw Error('Stale element ref. Take a fresh snapshot')
    if (q.options?.within) q.options.within = takeRef(ref)
    if (q.options?.dense) q.options.serial = ++serial
    const plan = await compile(selector)
    if (plan.error) throw Error(plan.error.message)
    guard()
    const visible = () => ctx.active && tab.view.getVisible() && !tab.covered
    if (plan.finish && !visible()) throw Error('Show the browser tab before native input')
    if (plan.finish) hold()
    let result
    try {
      result = await run(wc, plan.code)
    } catch (e) {
      // Editing may synchronously show a dialog from an input/change listener.
      if (
        e instanceof DialogPending &&
        ['fill', 'select', 'check', 'uncheck', 'focus', 'blur'].includes(action)
      )
        return 'browser_ok'
      throw e
    }
    if (snapshot) {
      guard()
      const doc = JSON.parse(result)
      doc.page.surface_id = id
      tab.refs = new Map(Object.entries(doc.refs).map(([token, item]) => [token, item.selector]))
      return value(JSON.stringify(doc))
    }
    if (['text', 'attr', 'value', 'count', 'read', 'scroll_pages', 'media'].includes(action))
      return value(result)
    checked(result)
    if (action.startsWith('is_')) return bool(result === 'true')
    if (plan.finish) {
      let sent = false
      function guardInput() {
        guard()
        if (!visible()) throw Error('Browser tab is no longer visible')
      }
      try {
        guardInput()
        if (action === 'type') await whileReady(wc, () => wc.insertText(q.text))
        else if (action === 'press') await keypress(wc, plan)
        else {
          const verb =
            action === 'pointer'
              ? 'browser_' + (q.action === 'dblclick' ? 'dbl_click' : q.action)
              : q.verb
          const deadline = performance.now() + 2000
          while (!tryPointer(wc, tab, verb, result)) {
            if (performance.now() >= deadline) throw Error('Browser viewport did not stabilize')
            checked(await run(wc, plan.cancel))
            guardInput()
            result = checked(await run(wc, plan.code))
            guardInput()
          }
        }
        sent = true
        checked(await run(wc, plan.finish))
      } catch (e) {
        // The input was delivered. Page JavaScript cannot finish while its
        // dialog is up, so report the interruption and never replay input.
        if (e instanceof DialogPending && (sent || action === 'type')) return 'browser_ok'
        // A child can close itself synchronously in its click handler, before
        // Chromium can acknowledge the input. Never retry on the opener.
        if (sent && tab.popup && !wc.isDestroyed() && /frame was disposed/i.test(e.message)) {
          await require('node:events')
            .once(wc, 'destroyed', { signal: AbortSignal.timeout(120) })
            .catch(() => {})
        }
        if (sent && tab.popupClosed) return 'browser_ok'
        if (!wc.isDestroyed() && tab.generation === generation)
          await run(wc, plan.cancel || plan.finish).catch(() => {})
        throw e
      }
    }
    return 'browser_ok'
  } finally {
    if (awake && --tab.holds === 0 && tab.restoreThrottle && !wc.isDestroyed())
      wc.setBackgroundThrottling(true)
  }
}
// The CLI escape hatch runs in the page's own world, as GTK's evaluate_js
// does, and returns the value converted with String().
async function evaluate(tab, q, valid) {
  const wc = tab.view.webContents
  const async = q.verb === 'browser_eval_async'
  const code = async ? q.body : q.source
  if (typeof code !== 'string') throw Error('Expected a script')
  const limit = async ? q.timeout_ms : 30000
  if (!Number.isSafeInteger(limit) || limit < 1 || limit > 300000)
    throw Error('Invalid script timeout')
  const generation = tab.generation
  const expression = async ? '(async()=>{' + code + '\n})()' : code
  const timeout = new AbortController()
  const signal = AbortSignal.any([tab.control.changed.signal, timeout.signal])
  const driver = wc.debugger
  // The protocol converts in the page, so functions and nodes need no clone.
  const run = driver.isAttached()
    ? async () => {
        const { result, exceptionDetails } = await driver.sendCommand('Runtime.evaluate', {
          expression,
          awaitPromise: async,
          userGesture: true,
        })
        if (exceptionDetails)
          throw Error(exceptionDetails.exception?.description || exceptionDetails.text)
        if (result.objectId) {
          signal.throwIfAborted()
          const text = await driver.sendCommand('Runtime.callFunctionOn', {
            objectId: result.objectId,
            functionDeclaration: 'function(){return String(this)}',
            returnByValue: true,
          })
          return text.result.value
        }
        if (result.type === 'undefined') return 'undefined'
        if (result.type === 'bigint') return result.unserializableValue.slice(0, -1)
        if (result.unserializableValue === '-0') return '0'
        return result.unserializableValue ?? result.value
      }
    : () => wc.executeJavaScript(expression)
  const timer = setTimeout(
    () => timeout.abort(Error('async script timed out; its page effects may still complete')),
    limit,
  )
  const result = await whileReady(wc, run, signal).finally(() => clearTimeout(timer))
  if (!valid() || wc.isDestroyed() || generation !== tab.generation)
    throw Error('Browser target changed')
  return value(String(result))
}
function diagnose(tab, active) {
  const visible = tab.view.getVisible() && !tab.covered
  const pending = !!tab.dialogs?.current
  const interactive = require('./browser-import.cjs').available()
  let reason = null, next_action = null
  if (tab.view.webContents.isCrashed?.()) {
    reason = 'page_crashed'
    next_action = 'Reload the tab before continuing'
  } else if (pending) {
    reason = 'dialog_pending'
    next_action = 'Inspect and answer the pending browser dialog'
  } else if (!active || !visible) {
    reason = active ? 'tab_not_visible' : 'inactive_tab'
    next_action = 'Show the target workspace and browser tab before native input'
  }
  const input = {
    supported: true,
    environment_ready: !reason,
    requires_visible_active_tab: true,
    reason,
    next_action,
  }
  const c = tab.control
  return {
    engine: 'chromium',
    backend: 'electron',
    surface_id: c.surface,
    active,
    visible,
    navigation_enabled: !pending,
    pending_dialog: pending,
    native_input_supported: true,
    native_input: {
      ...input,
      commands: ['press', 'click', 'dblclick', 'hover', 'pointer', 'drag'],
    },
    native_text: { ...input, requires_focused_editable_element: true },
    document_capture_supported: true,
    document_capture: {
      supported: true,
      max_bitmap_bytes: 64 * 1024 * 1024,
      may_omit_accelerated_layers: true,
    },
    cookie_import: {
      supported: false,
      interactive_supported: interactive,
      next_action: interactive
        ? 'Use the Import cookies for this site button beside the address field and approve the selected profile'
        : 'Install flowmux-desktop-cookies beside the desktop host',
    },
    cross_origin_frames: false,
    control: c.status(),
    observation: {
      document_generation: tab.generation,
      event_sequence: c.sequence,
      events: c.events,
    },
  }
}

async function prepareOutcome(tab, receipt) {
  if (
    !Number.isSafeInteger(receipt.timeout_ms) ||
    receipt.timeout_ms < 1 ||
    receipt.timeout_ms > 60000
  )
    throw Error('Invalid outcome timeout')
  const condition = receipt.condition
  if (Object.hasOwn(condition ?? {}, 'Js'))
    throw Error('Unsupported receipt condition. Use wait --js for scripts.')
  if (condition == null || downloadId(condition) != null) return
  const popup = popupCondition(condition, tab.control.sequence)
  if (popup) {
    popup.after_sequence = tab.control.sequence
    return
  }
  // Validate before dispatch. A change expectation needs its original value
  // here, before the page can react synchronously to an action.
  const script = probe(tab, condition)
  const pair = condition.Element?.expect || condition
  if (['ValueChanged', 'TextChanged'].some((k) => pair[k] && pair[k].before == null)) {
    const result = await run(tab.view.webContents, script)
    if (typeof result?.baseline !== 'string') throw Error('Change baseline unavailable')
    Object.values(pair)[0].before = result.baseline
  }
}
function card(action, status, result) {
  const titles = {
    control_changed: ['Control changed', 'No further input will be sent by this action.'],
    outcome_confirmed: [
      'Result confirmed',
      'The requested page condition was observed. Server persistence is not independently verified.',
    ],
    outcome_unknown: [
      'Result unconfirmed',
      'Input may have completed. Inspect the page before retrying.',
    ],
    input_delivered: ['Input delivered', 'No business outcome was verified.'],
    dialog_pending: ['Waiting for dialog', 'Inspect the page dialog or take control.'],
    popup_created: ['Popup created', 'A new browser tab opened in this pane.'],
    download_started: ['Download started', 'Waiting for the file to finish.'],
    action_returned: ['Action returned', 'No business outcome was verified.'],
  }
  let [title, detail] = titles[status]
  if (action === 'form' && result && status === 'input_delivered') {
    const { fields } = JSON.parse(result)
    title = 'Form checked'
    detail =
      fields.filter((f) => f.status === 'verified').length +
      '/' +
      fields.length +
      ' fields verified. No submit command was sent.'
  }
  return { key: 'action:' + randomUUID(), title: action + ': ' + title, detail }
}

async function remote(ctx) {
  const { tabs, id, query: q, task, receipt } = ctx
  // The host publishes the new layout before the renderer mounts its WebContentsView.
  if (
    !tabs.has(id) &&
    q.verb === 'browser_wait' &&
    !task &&
    !receipt &&
    Number.isSafeInteger(q.timeout_ms) &&
    q.timeout_ms > 0
  ) {
    const deadline = performance.now() + Math.min(q.timeout_ms, 120000)
    while (ctx.valid()) {
      const remaining = Math.floor(deadline - performance.now())
      if (remaining <= 0) return bool(false)
      if (tabs.has(id)) {
        ctx = { ...ctx, query: { ...q, timeout_ms: remaining } }
        break
      }
      await delay(Math.min(20, remaining))
    }
  }
  const tab = tabs.get(id)
  if (!tab || !ctx.valid()) throw Error('No such live browser tab')
  const c = tab.control,
    action = q.verb.slice(8)
  const json = (data) => value(JSON.stringify(data))
  if (action === 'control') return json(c.control(task, q.action))
  if (action === 'task') return json(c.update(task, q.details))
  if (action === 'diagnose') return json(diagnose(tab, ctx.active))
  if (
    tab.view.webContents.isCrashed?.() &&
    !['load', 'navigate', 'back', 'forward', 'reload', 'download', 'dialog', 'file_chooser', 'url'].includes(action)
  )
    throw Error('The page crashed. Reload the tab before continuing.')
  const snapshot = ['snapshot', 'inspect'].includes(action)
  const readOnly =
    (action === 'wait' && !Object.hasOwn(q.condition ?? {}, 'Js')) ||
    [
      'title',
      'url',
      'read',
      'count',
      'text',
      'attr',
      'value',
      'is_visible',
      'is_enabled',
      'is_checked',
      'screenshot',
    ].includes(action) ||
    (action === 'dialog' && q.action?.op === 'status') ||
    (action === 'download' && q.action?.op === 'list') ||
    (action === 'file_chooser' && q.action?.op === 'status') ||
    (action === 'media' && q.action?.op === 'status')
  const revision = c.revision,
    owner = c.id
  const valid = () => ctx.valid() && tabs.get(id) === tab && c.revision === revision
  // A popup activates a sibling. Only observation after delivery can follow
  // that switch. Never allow another input to run against an inactive opener.
  const observed = () => {
    if (tab.popupClosed) return false
    const popup = c.events.find((e) => e.sequence > sequence && e.kind === 'popup')
    return ctx.valid(popup?.identifier) && tabs.get(id) === tab && c.revision === revision
  }
  const native = ['type', 'press', 'click', 'dbl_click', 'hover', 'pointer', 'drag'].includes(
    action,
  )
  const release = readOnly ? null : c.admit(task, native)
  const before = tab.generation,
    sequence = c.sequence,
    start = performance.now()
  let result,
    error = null,
    outcome_error = null,
    outcome_met = null
  try {
    if (receipt) {
      await prepareOutcome(tab, receipt)
      if (!valid() || before !== tab.generation)
        throw Error('Browser target changed before dispatch')
    }
    try {
      result = await dispatch({
        ...ctx,
        valid: action === 'wait' && q.condition?.PopupReady ? observed : valid,
      })
    } catch (e) {
      error = e.message
      if (!receipt) {
        if (owner && owner === c.id && !readOnly && !snapshot)
          c.result(card(action, 'outcome_unknown'))
        throw e
      }
    }
    if (receipt?.condition && !error && !tab.dialogs?.current && !tab.popupClosed) {
      // Keep this tab busy, but let other tabs receive input during the outcome wait.
      if (native) c.releaseInput()
      try {
        const waited = await waitFor({
          ...ctx,
          valid: observed,
          query: { ...receipt, poll_ms: 50 },
        })
        outcome_met = waited.browser_bool_result.value
      } catch (e) {
        outcome_error = e.message
      }
    }
  } finally {
    release?.()
  }
  const events = c.events.filter((e) => e.sequence > sequence)
  const status = tab.dialogs?.current
    ? 'dialog_pending'
    : !observed()
      ? 'control_changed'
      : error || outcome_error || outcome_met === false
        ? 'outcome_unknown'
        : outcome_met
          ? 'outcome_confirmed'
          : events.some((e) => e.kind === 'download')
            ? 'download_started'
            : events.some((e) => e.kind === 'popup')
              ? 'popup_created'
              : readOnly
                ? 'action_returned'
                : 'input_delivered'
  const original = result?.browser_result?.value ?? result?.browser_bool_result?.value ?? null
  if (owner && owner === c.id) {
    if (receipt || (!readOnly && !snapshot)) {
      const item = card(action, status, original)
      const popup = events.find(e => e.kind === 'popup')
      if (popup) item.related = popup.identifier
      c.result(item)
    }
    if (action === 'screenshot' && !error)
      c.result({ key: 'capture:' + q.path, title: 'Screenshot saved', detail: q.path })
  }
  if (!receipt) return result
  return json({
    action_id: randomUUID(),
    surface_id: id,
    status,
    document_before: before,
    document_after: tab.generation,
    events,
    events_truncated: c.sequence - sequence > 64,
    elapsed_ms: Math.round(performance.now() - start),
    outcome_met,
    value: original,
    error,
    outcome_error,
    side_effects_possible: !readOnly,
    automatic_retry: false,
    control: c.summary(),
  })
}
module.exports = { remote }
