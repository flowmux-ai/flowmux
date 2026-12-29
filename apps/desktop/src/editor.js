// SPDX-License-Identifier: GPL-3.0-or-later
import '../../../editor/flowmux-editor-web/src/main.ts'
import { editor } from 'monaco-editor/esm/vs/editor/editor.api.js'
import { installTooltips } from './tooltip'

// The toolbar and Alt+Z share the action that updates both the editor and the diff.
window.flowmuxEditorHost.bindWordWrap = (enabled, changed) => {
  const [main] = editor.getEditors()
  const action = main.getAction('flowmux.toggleWordWrap')
  const option = editor.EditorOption.wordWrap
  if (enabled) action.run()
  main.onDidChangeConfiguration((event) => {
    if (event.hasChanged(option)) changed(main.getOption(option) === 'on')
  })
  return () => {
    const [diff] = editor.getDiffEditors()
    const active = diff?.getModel() ? diff : main
    active.focus()
    action.run()
  }
}

document.getElementById('search-dialog-close').title = 'Close search (Esc)'
installTooltips(document, '#search-dialog button[title]')
