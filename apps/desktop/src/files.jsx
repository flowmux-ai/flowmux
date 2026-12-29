// SPDX-License-Identifier: GPL-3.0-or-later
import { composing } from '../accelerators.cjs'
import React, { useEffect, useRef, useState, useSyncExternalStore } from 'react'
import { Icon } from './icons'
const { send } = window.flowmux
export const fileType = 'application/x-flowmux-file'
// macOS uses Command, and reports Control-click as a secondary click.
const command = (e) => window.flowmux.platform === 'darwin' && e.metaKey && !e.ctrlKey
export const fileClipboard = (e) =>
  (e.ctrlKey ? !e.metaKey : command(e) && !e.shiftKey) &&
  !e.altKey &&
  ['c', 'x', 'v'].includes(e.key.toLowerCase())
export const rootPaste = (e) =>
  e.key.toLowerCase() === 'v' && e.target.matches?.('.file-root') && fileClipboard(e)

export async function openLocalFile(path, request, ui, openEditor, fail = ui.toast) {
  try {
    if (await request('fileKind', { path }) !== 'binary') return openEditor()
    ui.confirm('Open binary file externally?',
      path + '\nThe system application may execute this file. Only open trusted files.',
      () => request('openExternally', { path }).catch(e => fail(e.message)), 'Open externally')
  } catch (e) { fail(e.message) }
}

// Kept while another tab or folder is shown, as in GTK.
const kept = { clipboard: null, opened: new Map() }
// Every window pastes the latest copy or cut.
const watchers = new Set()
function watchClipboard(changed) {
  watchers.add(changed)
  return () => watchers.delete(changed)
}
function setClipboard(update) {
  kept.clipboard = typeof update === 'function' ? update(kept.clipboard) : update
  for (const changed of watchers) changed()
}
export function Files({ path, ui, request }) {
  const list = useRef(null)
  const running = useRef(null)
  const pendingFocus = useRef(null)
  const [focused, focus] = useState(null)
  const [selection, select] = useState({ paths: new Set(), anchor: null })
  const clipboard = useSyncExternalStore(watchClipboard, () => kept.clipboard)
  const [opened, toggle] = useState(kept.opened.get(path) || new Set())
  useEffect(() => {
    kept.opened.set(path, opened)
  }, [path, opened])
  const [status, setStatus] = useState('')
  const rows = () => [...list.current.querySelectorAll('.file-row')]
  function clearSelection() {
    focus(null)
    select({ paths: new Set(), anchor: null })
  }
  function choose(file, toggle = false, extend = false) {
    focus(file)
    const order = extend ? rows().map((el) => el.title) : null
    select((old) => {
      if (toggle) {
        const paths = new Set(old.paths)
        if (!paths.delete(file)) paths.add(file)
        return { paths, anchor: file }
      }
      if (extend && old.anchor) {
        const a = order.indexOf(old.anchor)
        const b = order.indexOf(file)
        if (a >= 0 && b >= 0)
          return {
            paths: new Set(order.slice(Math.min(a, b), Math.max(a, b) + 1)),
            anchor: old.anchor,
          }
      }
      return { paths: new Set([file]), anchor: file }
    })
  }
  function cancel() {
    if (running.current) request('cancelFiles', { job: running.current }).catch(() => {})
  }
  function cancelAndFocus() {
    cancel()
    const target = list.current.querySelector('.file-row[data-focused]') || list.current
    target.focus({ preventScroll: true })
  }
  useEffect(
    () => () => {
      cancel()
      running.current = null
    },
    [path],
  )
  function targets(file) {
    if (!selection.paths.size) return [file]
    return rows()
      .map((el) => el.title)
      .filter((name) => selection.paths.has(name))
  }
  function remember(file, action) {
    if (running.current) return
    const paths = targets(file)
    if (paths.length) setClipboard({ action, paths: new Set(paths) })
    setStatus('')
  }
  const separator = window.flowmux.platform === 'win32' ? '\\' : '/'
  const below = (child, parent) => child === parent || child.startsWith(parent + separator)
  function covered(file, paths) {
    while (file) {
      if (paths.has(file)) return true
      const index = file.lastIndexOf(separator)
      if (index < 0) return false
      file = file.slice(0, index)
    }
    return false
  }
  function relocate(moves) {
    if (!moves.length) return
    toggle((folders) => {
      const next = new Set()
      for (const folder of folders) {
        const move = moves.find(([from]) => below(folder, from))
        next.add(move ? move[1] + folder.slice(move[0].length) : folder)
      }
      return next
    })
  }
  function rename(old, name) {
    const next = old.slice(0, old.lastIndexOf(separator) + 1) + name
    pendingFocus.current = next
    relocate([[old, next]])
    choose(next)
    setClipboard(
      (c) =>
        c && {
          ...c,
          paths: new Set([...c.paths].map((f) => (below(f, old) ? next + f.slice(old.length) : f))),
        },
    )
    ui.reload()
  }
  function restore() {
    if (!pendingFocus.current || !list.current) return
    const row = rows().find((el) => el.title === pendingFocus.current)
    if (row) {
      pendingFocus.current = null
      row.focus({ preventScroll: true })
    }
  }
  async function run(action, paths, target) {
    if (!list.current || running.current || !paths.length) return
    const job = crypto.randomUUID()
    running.current = job
    const deleting = action === 'trash' || action === 'delete'
    const label = deleting ? (action === 'trash' ? 'Moving to Trash' : 'Deleting') : 'Pasting'
    const progress = (n) => {
      if (running.current === job && Number.isInteger(n))
        setStatus(label + '… ' + n + '/' + paths.length)
    }
    progress(0)
    // The list can drop deleted rows before the operation ends.
    const order = rows()
    const timer = setInterval(
      () =>
        request('fileProgress', { job })
          .then(progress)
          .catch(() => {}),
      100,
    )
    try {
      const result = await request('fileOperation', { job, action, paths, path: target })
      if (running.current !== job) return
      const done = new Set(result.done)
      if (action === 'cut') {
        relocate(result.moved)
        const remaining = paths.filter((file) => !done.has(file))
        // Another window may have copied something else meanwhile.
        setClipboard((old) =>
          old !== clipboard ? old : remaining.length ? { action, paths: new Set(remaining) } : null,
        )
      }
      if (deleting && done.size) {
        const kept = (file) => !covered(file, done)
        toggle((old) => new Set([...old].filter(kept)))
        setClipboard((old) => {
          const paths = [...(old?.paths || [])].filter(kept)
          return paths.length ? { ...old, paths: new Set(paths) } : null
        })
        const usable = (el) => el.isConnected && kept(el.title)
        const index = order.findIndex((el) => done.has(el.title))
        const failed = new Set(paths.filter((file) => !done.has(file)))
        const next =
          order.find((el) => el.isConnected && failed.has(el.title)) ||
          order.slice(index).find(usable) ||
          order.slice(0, index).findLast(usable)
        if (next) {
          choose(next.title)
          if (failed.size) select({ paths: failed, anchor: next.title })
          next.focus()
        } else {
          clearSelection()
        }
      }
      // A folder that could not be deleted may still have lost some of its files.
      if (done.size || deleting) ui.reload()
      setStatus(result.error || (done.size ? '' : 'Nothing to paste'))
    } catch (e) {
      if (running.current === job) setStatus(e.message)
    } finally {
      clearInterval(timer)
      if (running.current === job) running.current = null
    }
  }
  function remove(file, permanent) {
    const selected = targets(file)
    const set = new Set(selected)
    const paths = selected.filter(
      (name) => !covered(name.slice(0, name.lastIndexOf(separator)), set),
    )
    if (!paths.length || running.current) return
    if (!permanent) return run('trash', paths)
    const what =
      paths.length === 1 ? '"' + paths[0].split(separator).at(-1) + '"' : paths.length + ' items'
    ui.confirm(
      'Delete permanently?',
      'Really delete ' + what + ' permanently?',
      () => run('delete', paths),
      'Yes',
    )
  }
  const tree = {
    ...ui,
    focused,
    opened,
    toggle,
    focus,
    selection,
    choose,
    remember,
    restore,
    rename,
    remove,
    busy: !!running.current,
    cut: clipboard?.action === 'cut' ? clipboard.paths : null,
    paste: (target) => clipboard && run(clipboard.action, [...clipboard.paths], target),
  }
  return (
    <>
      {status && (
        <div className="row file-status" role="status">
          <span className="grow">{status}</span>
          {running.current && <button onClick={cancelAndFocus}>Cancel</button>}
        </div>
      )}
      <div
        className="panel-scroll file-root"
        ref={list}
        tabIndex={0}
        role="group"
        aria-label={path}
        onFocus={(e) => {
          if (e.target === e.currentTarget) clearSelection()
        }}
        onKeyDown={(e) => {
          if (composing(e) || !rootPaste(e)) return
          e.preventDefault()
          if (!e.repeat) tree.paste(path)
        }}
      >
        <Directory path={path} ui={tree} request={request} />
      </div>
    </>
  )
}
function Directory({ path, ui, request, depth = 0 }) {
  const { opened, toggle } = ui
  const [limit, show] = useState(500)
  const [files, set] = useState([]),
    [error, fail] = useState('')
  const state = useRef({}).current
  // The tab can change while its folder stays on screen.
  state.request = request
  // Read once at a time, then again if anything changed meanwhile, so a busy
  // folder cannot keep discarding its own listing.
  async function load() {
    if (state.loading) return void (state.again = true)
    state.loading = true
    do {
      state.again = false
      try {
        await state.watching
        const rows = await state.request('files', { path })
        if (!state.alive) return
        fail('')
        set(rows)
      } catch (e) {
        if (!state.alive) return
        fail(e.message)
      }
    } while (state.again)
    state.loading = false
  }
  // Follow the disk while this folder is on screen, as GTK's monitors do.
  useEffect(() => {
    const watch = crypto.randomUUID()
    const changed = (e) => e.detail === watch && load()
    state.alive = true
    state.watching = request('watchFolder', { path, watch }).catch(() => {})
    window.addEventListener('folder-changed', changed)
    return () => {
      state.alive = false
      window.removeEventListener('folder-changed', changed)
      request('unwatchFolder', { watch }).catch(() => {})
    }
  }, [])
  useEffect(() => {
    load()
  }, [ui.revision])
  useEffect(ui.restore, [files])
  function expand(file, open) {
    toggle((old) => {
      const next = new Set(old)
      if (open) next.add(file.path)
      else next.delete(file.path)
      return next
    })
  }
  function activate(file) {
    if (file.link) return request('followLink', { path: file.path })
      .then(target => {
        if (target.folder) return request('reveal', { path: file.path })
        activate(target)
      }).catch(e => fail(e.message))
    if (file.folder) return expand(file, !opened.has(file.path))
    openLocalFile(file.path, request, ui,
      () => send({ op: 'surface', kind: 'editor', pane: ui.p.id, value: file.path }), fail)
  }
  function navigate(event, file) {
    const row = event.currentTarget
    const { key, ctrlKey, shiftKey, metaKey, altKey } = event
    const clipboard = fileClipboard(event)
    if (composing(event) || altKey || (metaKey && !clipboard)) return
    const letter = key.toLowerCase()
    if (ctrlKey && shiftKey && letter === 'k') {
      ui.copied('path', file.path)
    } else if (clipboard) {
      if (letter === 'v') {
        if (!event.repeat) ui.paste(file.path)
      } else ui.remember(file.path, letter === 'c' ? 'copy' : 'cut')
    } else if (ctrlKey) return
    else if (key === 'F2') {
      if (ui.busy) return
      ui.renameFile(file.name, async (name) => {
        if (name === file.name) return
        await request('rename', { path: file.path, name })
        ui.rename(file.path, name)
      })
    } else if (key === 'Delete') {
      if (!event.repeat) ui.remove(file.path, shiftKey)
    } else if (key === 'ArrowLeft' && file.folder && opened.has(file.path)) {
      expand(file, false)
    } else if (key === 'ArrowRight' && file.folder && !opened.has(file.path)) {
      expand(file, true)
    } else if (['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(key)) {
      const rows = [...row.closest('.panel-scroll').querySelectorAll('.file-row')]
      const index = rows.indexOf(row)
      let target
      if (key === 'ArrowLeft')
        target = rows.slice(0, index).findLast((el) => Number(el.dataset.depth) < depth)
      else if (key === 'ArrowRight') {
        if (Number(rows[index + 1]?.dataset.depth) > depth) target = rows[index + 1]
      } else if (key === 'Home') target = rows[0]
      else if (key === 'End') target = rows.at(-1)
      else target = rows[index + (key === 'ArrowUp' ? -1 : 1)]
      if (target) {
        ui.choose(target.title, false, shiftKey && ['ArrowUp', 'ArrowDown'].includes(key))
        target.focus()
      }
    } else if (key === 'Enter') activate(file)
    else return
    event.preventDefault()
  }
  return (
    <>
      {error && <p className="warning">{error}</p>}
      {files.slice(0, limit).map((file) => (
        <React.Fragment key={file.path}>
          <button
            className="file-row"
            data-focused={ui.focused === file.path || undefined}
            aria-pressed={ui.selection.paths.has(file.path)}
            data-cut={ui.cut?.has(file.path) || undefined}
            onFocus={() => ui.focus(file.path)}
            title={file.path}
            data-depth={depth}
            aria-expanded={file.folder ? opened.has(file.path) : undefined}
            style={{ paddingLeft: 8 + depth * 14 }}
            draggable={!file.folder && !file.link}
            onDragStart={(e) => {
              e.dataTransfer.setData(fileType, JSON.stringify({ id: ui.source, path: file.path }))
              e.dataTransfer.effectAllowed = 'move'
            }}
            onContextMenu={(e) => {
              ui.choose(file.path)
              e.currentTarget.focus()
              const run = (op) => request(op, { path: file.path }).catch((e) => fail(e.message))
              ui.menu(e, [
                ['Open', () => activate(file)],
                ['Open Externally', () => run('openExternally')],
                ['Show in folder', () => run('reveal')],
              ])
            }}
            onKeyDown={(e) => navigate(e, file)}
            onClick={(e) => {
              ui.choose(file.path, e.ctrlKey || command(e), e.shiftKey)
              e.currentTarget.focus()
              if (e.detail === 0 && !e.ctrlKey && !command(e) && !e.shiftKey) activate(file)
            }}
            onDoubleClick={(e) => !e.ctrlKey && !command(e) && !e.shiftKey && activate(file)}
          >
            <Icon name="down" />
            <Icon name={file.folder ? 'folder' : 'diff'} />
            <span>{file.name}{file.link && ' ↗'}</span>
          </button>
          {opened.has(file.path) && file.folder && (
            <Directory path={file.path} ui={ui} request={request} depth={depth + 1} />
          )}
        </React.Fragment>
      ))}
      {files.length > limit && <button className="more-files" style={{ paddingLeft: 8 + depth * 14 }}
        onClick={() => show(limit + 500)}>Show {Math.min(500, files.length - limit)} more files</button>}
    </>
  )
}
