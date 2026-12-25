// SPDX-License-Identifier: GPL-3.0-or-later
const { randomUUID } = require('node:crypto')

// A paused page cannot finish an isolated-world script. Unblock the caller
// without injecting more script or holding browser control until the user acts.
const owners = new WeakMap()
class DialogPending extends Error {
  constructor() {
    super('Inspect and answer the pending browser dialog')
  }
}
async function whileReady(wc, work, signal) {
  const owner = owners.get(wc)
  if (!owner && !signal) return work()
  if (owner?.current) throw new DialogPending()
  signal?.throwIfAborted()
  let interrupt
  const paused = new Promise((_, reject) => {
    interrupt = () => reject(signal?.reason ?? new DialogPending())
  })
  owner?.waiters.add(interrupt)
  signal?.addEventListener('abort', interrupt)
  try {
    return await Promise.race([work(), paused])
  } finally {
    owner?.waiters.delete(interrupt)
    signal?.removeEventListener('abort', interrupt)
  }
}

// Address a newly committed document from the top-level preload. Do not
// enable Node or install a preload inside third-party subframes.
function framePath(root, frame) {
  if (!frame || root.origin === 'null') return
  const path = []
  while (frame !== root) {
    if (frame.isDestroyed() || frame.origin !== root.origin) return
    const parent = frame.parent
    if (!parent || parent.isDestroyed()) return
    const index = parent.frames.indexOf(frame)
    if (index < 0) return
    path.push(index)
    frame = parent
  }
  if (path.length) return path.reverse()
}

class PageDialogs {
  current = null
  waiters = new Set()
  constructor(wc, update) {
    owners.set(wc, this)
    this.update = update
    wc.ipc.on('browser:dialog', (event, kind, message, initial) => {
      if (
        this.closed ||
        !event.senderFrame ||
        event.senderFrame !== wc.mainFrame ||
        this.current ||
        !['alert', 'confirm', 'prompt'].includes(kind) ||
        typeof message !== 'string' ||
        typeof initial !== 'string' ||
        message.length > 65536 ||
        initial.length > 65536
      ) {
        event.returnValue = null
        return
      }
      let host
      try {
        host = new URL(event.senderFrame.origin).hostname
      } catch {}
      this.current = {
        id: randomUUID(),
        kind,
        message,
        default_text: kind === 'prompt' ? initial : null,
      }
      this.reply = (value) => {
        event.returnValue = value
      }
      update({ ...this.current, heading: host ? host + ' says' : 'This page says' })
      for (const interrupt of this.waiters) interrupt()
    })
    wc.on('did-start-navigation', (_event, _url, sameDocument, main) => {
      // A SPA route may replace the visible action without loading a new
      // document. Never carry its unanswered permission into the next route.
      if (main && (!sameDocument || this.current?.permission)) this.cancel()
    })
    wc.on('render-process-gone', () => this.cancel())
    wc.once('destroyed', () => this.close())
  }
  close() {
    this.closed = true
    this.cancel()
  }
  cancel() {
    if (this.current) this.respond(null)
  }
  respond(text) {
    const reply = this.reply
    this.current = this.reply = null
    try {
      this.update(null)
    } finally {
      reply(text)
    }
  }
  // A site permission waits for the user, as GTK asks. Each request is answered once.
  // With `credentials`, the user signs in instead and grant receives what they typed.
  ask(heading, message, grant, credentials = false) {
    if (this.closed || this.current) return grant(false)
    this.current = {
      id: randomUUID(),
      kind: 'confirm',
      message,
      default_text: null,
      permission: true,
      ...(credentials && { credentials }),
    }
    this.reply = (value) => grant(credentials ? value : value !== null)
    this.update({ ...this.current, heading })
    for (const interrupt of this.waiters) interrupt()
  }
  control(action, user = false) {
    const dialog = this.current
    if (action?.op === 'status') return { dialog }
    if (!['accept', 'dismiss'].includes(action?.op)) throw Error('Unknown dialog operation')
    if (!dialog || action.id !== dialog.id) throw Error('page dialog not found or its ID is stale')
    if (dialog.permission && action.op === 'accept' && !user)
      throw Error('Answer site permission requests in the app')
    if (
      action.text != null &&
      (action.op !== 'accept' || dialog.kind !== 'prompt' || typeof action.text !== 'string')
    )
      throw Error('text is only valid for a page prompt')
    if (action.text?.length > 65536) throw Error('Prompt text is too long')
    if (dialog.credentials && action.op === 'accept') {
      const { username, password } = action
      if (![username, password].every((x) => typeof x === 'string' && x.length <= 4096))
        throw Error('Enter a user name and password')
      this.respond({ username, password })
      return { dialog: null }
    }
    this.respond(
      action.op === 'accept' || dialog.kind === 'alert'
        ? (action.text ?? dialog.default_text ?? '')
        : null,
    )
    return { dialog: null }
  }
}
module.exports = { PageDialogs, DialogPending, whileReady, framePath }
