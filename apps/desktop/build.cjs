// SPDX-License-Identifier: GPL-3.0-or-later
const esbuild = require('esbuild')
// Share the action IDs, labels and platform accelerators with the GTK build.
const bindings = require('node:fs').readFileSync(
  '../../crates/flowmux-config/src/keybindings.rs',
  'utf8',
)
const actions = Array.from(bindings.matchAll(/^\s*(\w+) = "([^"]+)", "([^"]+)";/gm))
const tables = bindings
  .split('const DEFAULTS:')
  .slice(1)
  .map((block) =>
    Object.fromEntries(
      Array.from(block.split('];')[0].matchAll(/ActionId::(\w+), &\["([^"]+)"\]/g), (m) => [
        m[1],
        m[2],
      ]),
    ),
  )
const shortcuts = actions.map(([, name, id, label]) => [id, label, ...tables.map((t) => t[name])])
if (tables.length !== 2 || !shortcuts.length || shortcuts.some((s) => s.some((v) => !v)))
  throw Error('Check the native keybinding tables')
esbuild.buildSync({
  entryPoints: ['src/index.jsx'],
  bundle: true,
  loader: { '.woff2': 'file', '.svg': 'dataurl' },
  assetNames: 'fonts/[name]-[hash]',
  minify: true,
  legalComments: 'linked',
  define: { FLOWMUX_SHORTCUTS: JSON.stringify(shortcuts), 'process.env.NODE_ENV': '"production"' },
  outfile: 'dist/desktop.js',
})
esbuild.buildSync({
  entryPoints: ['src/markdown.js'],
  bundle: true,
  minify: true,
  legalComments: 'linked',
  outfile: 'dist/markdown-view.js',
})
const { copyFileSync, cpSync } = require('node:fs')
// Keep the existing Monaco and Markdown bundle off the startup path.
cpSync('../../editor/flowmux-editor-web/dist', 'dist/editor', { recursive: true })
for (const family of ['inter', 'jetbrains-mono', 'noto-sans-kr']) {
  copyFileSync(
    'node_modules/@fontsource-variable/' + family + '/LICENSE',
    'dist/fonts/' + family + '-LICENSE.txt',
  )
}
