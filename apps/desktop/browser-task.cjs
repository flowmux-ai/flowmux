// SPDX-License-Identifier: GPL-3.0-or-later
// Runtime-only ownership per WebContentsView. Task IDs coordinate trusted IPC
// clients. Only the app UI can resume a paused task or clear an ended task.
const { randomUUID } = require('node:crypto')
let nativeOwner = null
const fields = ['name', 'step', 'waiting', 'user_action']
class BrowserTask {
  constructor(surface, notify) {
    this.surface = surface
    this.notify = notify
    this.id = null
    this.state = 'unmanaged'
    this.revision = 0
    this.changed = new AbortController()
    this.busy = false
    this.results = []
    this.events = []
    this.sequence = 0
    this.details = {}
  }
  get ended() {
    return this.state === 'completed' || this.state === 'stopped'
  }
  summary() {
    return {
      authentication: process.platform === 'win32' ? 'desktop_cli_token' : 'same_os_user_ipc',
      task_id_is_secret: false,
      task_id: this.id,
      state: this.state,
      action_in_progress: this.busy,
      revision: this.revision,
      resume_requires_user: true,
      details: Object.fromEntries(fields.map((k) => [k, this.details[k] ?? null])),
    }
  }
  status() {
    return { ...this.summary(), results: this.results.slice(), surface_id: this.surface }
  }
  publish() {
    this.notify(this.id ? this.status() : null)
  }
  invalidate() {
    this.revision++
    this.changed.abort(Error('Browser target changed'))
    this.changed = new AbortController()
  }
  transition(state) {
    this.state = state
    this.invalidate()
    this.publish()
  }
  control(task, action) {
    if (action === 'status') return this.status()
    if (action === 'start') {
      if (task || this.id || this.busy)
        throw Error(
          'This tab already has a task or action in progress, or an existing ID was supplied',
        )
      this.id = randomUUID()
      this.transition('running')
    } else {
      if (!this.id || task !== this.id || this.ended)
        throw Error('An active owning task ID is required')
      if (action === 'finish' && (this.busy || this.state !== 'running'))
        throw Error('Finish requires an idle running task')
      const states = new Map([
        ['finish', 'completed'],
        ['stop', 'stopped'],
        ['handoff', 'user_needed'],
        ['pause', 'paused'],
      ])
      if (!states.has(action)) throw Error('Unknown browser control action')
      this.transition(states.get(action))
    }
    return this.status()
  }
  user(task, revision, action) {
    // Discard clicks from a stale renderer, even if another task has already started.
    if (!this.id || task !== this.id || revision !== this.revision) return
    if (action === 'clear' && this.ended && !this.busy) {
      this.results = []
      this.details = {}
      this.id = null
      this.transition('unmanaged')
    } else if (
      action === 'resume' &&
      ['paused', 'user_needed'].includes(this.state) &&
      !this.busy
    ) {
      this.transition('running')
    } else if ((action === 'pause' || action === 'stop') && !this.ended) {
      this.control(task, action)
    }
  }
  update(task, details) {
    if (!this.id || this.id !== task || this.ended)
      throw Error('An active owning task ID is required')
    const changes = {}
    for (const field of fields) {
      const text = details?.[field]
      if (text == null) continue
      if (typeof text !== 'string' || [...text].length > 500)
        throw Error('Task details must be at most 500 characters per field')
      changes[field] = text
    }
    Object.assign(this.details, changes)
    this.publish()
    return this.status()
  }
  admit(task, native) {
    if (task !== this.id || (this.id && this.state !== 'running'))
      throw Error(
        'Browser control is not held by this task. Check control status and wait for the user.',
      )
    if (this.busy || (native && nativeOwner)) throw Error('Another browser action is in progress')
    this.busy = true
    if (native) nativeOwner = this
    if (this.id) this.publish()
    return () => {
      this.releaseInput()
      this.busy = false
      if (this.id) this.publish()
    }
  }
  releaseInput() {
    if (nativeOwner === this) nativeOwner = null
  }
  record(kind, generation, identifier = null) {
    this.events.push({
      sequence: ++this.sequence,
      kind,
      document_generation: generation,
      identifier,
    })
    if (this.events.length > 64) this.events.shift()
  }
  result(card) {
    if (!this.id) return
    this.results = this.results.filter((r) => r.key !== card.key)
    this.results.push(card)
    if (this.results.length > 20) this.results.shift()
    if (!this.busy) this.publish()
  }
}
module.exports = BrowserTask
