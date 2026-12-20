// SPDX-License-Identifier: GPL-3.0-or-later
const esbuild = require('esbuild')
const fs = require('node:fs')
// The update check compares releases with this version, so it must follow the workspace.
const workspace = fs.readFileSync('../../Cargo.toml', 'utf8').match(/^version = "([^"]+)"/m)?.[1]
if (workspace !== require('./package.json').version)
  throw Error('Set package.json version to the workspace version ' + workspace)
const agentIcons = {}
const colors = fs
  .readFileSync('../../crates/flowmux-core/src/lib.rs', 'utf8')
  .split('pub const WORKSPACE_PALETTE:')[1]
  .split('];')[0]
  .match(/#[a-f0-9]{6}/g)
for (const agent of ['claude', 'opencode', 'antigravity', 'cline', 'gemini']) {
  const svg = fs.readFileSync('../../resources/icons/agents/' + agent + '.svg')
  agentIcons[agent] = 'data:image/svg+xml;base64,' + svg.toString('base64')
}
// GTK and the shared desktop use the same names, descriptions and argument hints.
const source = fs.readFileSync('../../crates/flowmux-daemon/src/chat_runtime/commands.rs', 'utf8')
const commands = Array.from(
  source.matchAll(
    /Builtin \{\s*name: "([^"]+)",\s*description: "([^"]+)",\s*hint: "([^"]*)",\s*run: Run::(\w+),/g,
  ),
  ([, name, description, hint, run]) => ({ name, description, hint, run }),
)
if (
  commands.length !== source.match(/run: Run::/g)?.length ||
  commands.map((c) => c.run).join() !== 'Compact,Review,Goal'
)
  throw Error('Review Codex command handling in the desktop adapter')
fs.mkdirSync('dist', { recursive: true })
esbuild.buildSync({
  entryPoints: ['office-engine/worker.cjs'],
  bundle: true,
  minify: true,
  loader: { '.wasm': 'binary' },
  outfile: 'dist/office-worker.js',
})
fs.writeFileSync('dist/codex-commands.json', JSON.stringify(commands))
// GTK's welcome tour screenshots.
fs.cpSync('../../resources/welcome', 'dist/welcome', { recursive: true })
const config = '../../crates/flowmux-config/'
const labels = fs.readFileSync(config + 'src/presets.rs', 'utf8')
const { names, parseTheme } = require('./theme-file.cjs')
const themes = {}
for (const [, id, name] of labels.matchAll(
  /id: "([^"]+)",\s*name: "([^"]+)",\s*source: include_str!/g,
)) {
  const source = fs.readFileSync(config + 'themes/' + id + '.theme', 'utf8')
  const { colors } = parseTheme(source)
  if (!colors.background || names.some((k) => !colors[k])) throw Error('Incomplete palette ' + id)
  themes[id] = { name, colors }
}
if (!themes['one-dark']) throw Error('Missing Flowmux themes')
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
const fonts = fs.readFileSync('../../shared/fonts.rs', 'utf8')
const fontList = fonts.match(/const CURATED_DEV_FONTS:[^=]*= &\[([\s\S]*?)\];/)?.[1]
const curated = Array.from((fontList || '').matchAll(/^\s*"([^"]+)",/gm), (m) => m[1])
if (!curated.length) throw Error('Check the native terminal font list')
const { parse } = require('./accelerators.cjs')
for (const [id, , other, apple] of shortcuts)
  if (!parse(other) || !parse(apple)) throw Error('Unsupported default accelerator for ' + id)
// xterm 6 exposes cursorBlink but not its half-period. Keep the addon's
// focus, cursor movement and disposal logic, changing only the timer value
// in this bundle. Require explicit review if the pinned addon changes.
const desktop = esbuild.build({
  entryPoints: ['src/index.jsx'],
  plugins: [
    {
      name: 'terminal-cursor-interval',
      setup(build) {
        // VTE fits whole logical pixels. xterm's DOM renderer uses fractional
        // advances while WebGL floors them, changing wrapping when GPU support
        // changes. Round the shared measurement before either renderer fits.
        build.onLoad({ filter: /[/\\]xterm\.mjs$/ }, ({ path }) => {
          const source = fs.readFileSync(path, 'utf8')
          const marker = 'this._validateAndSet(e.width,e.fontBoundingBoxAscent'
          if (source.split(marker).length !== 2)
            throw Error('Review xterm cell metrics before updating')
          return {
            contents: source.replace(
              marker,
              'this._validateAndSet(window.flowmux?.platform==="linux"?Math.round(e.width):e.width,e.fontBoundingBoxAscent',
            ),
          }
        })
        build.onLoad({ filter: /[/\\]addon-webgl\.mjs$/ }, ({ path }) => {
          const source = fs.readFileSync(path, 'utf8')
          const marker =
            'var Ut=600,Ht=class{constructor(e,t){this._renderCallback=e;this._coreBrowserService=t;this.isCursorVisible='
          if (source.split(marker).length !== 2 || source.match(/\bUt\b/g)?.length !== 5)
            throw Error('Review xterm WebGL cursor blink timers before updating')
          // xterm 6 doesn't register this timer owner with the WebGL renderer.
          // A tab switch can dispose the addon before the textarea loses focus.
          const owner = 'this._cursorBlinkStateManager=new be'
          const blink = 'new Ht(()=>{this._requestRedrawCursor()}'
          if (source.split(owner).length !== 2 || source.split(blink).length !== 2)
            throw Error('Review WebGL cursor disposal and redraw before updating xterm')
          const patched = source
            .replace(owner, 'this._cursorBlinkStateManager=this._register(new be)')
            // Only skip timer-driven refreshes. Input and mode changes must
            // still repaint when an application hides or reveals the cursor.
            .replace(blink, `new Ht(()=>{
              const b = this._terminal.buffer.active
              const row = b.baseY + b.cursorY - b.viewportY
              if (!this._coreService.isCursorHidden && row < this._terminal.rows)
                this._onRequestRedraw.fire({start:row,end:row})
            }`)
          return { contents: patched + '\nexport function setBlinkInterval(ms) { Ut = ms }\n' }
        })
      },
    },
  ],
  bundle: true,
  loader: { '.woff2': 'file', '.svg': 'dataurl' },
  assetNames: 'fonts/[name]-[hash]',
  minify: true,
  legalComments: 'linked',
  define: {
    FLOWMUX_THEMES: JSON.stringify(themes),
    FLOWMUX_AGENT_ICONS: JSON.stringify(agentIcons),
    FLOWMUX_PROJECT_COLORS: JSON.stringify(colors),
    FLOWMUX_FONTS: JSON.stringify(curated),
    FLOWMUX_SHORTCUTS: JSON.stringify(shortcuts),
    'process.env.NODE_ENV': '"production"',
  },
  outfile: 'dist/desktop.js',
})
esbuild.buildSync({
  entryPoints: ['src/markdown.js'],
  bundle: true,
  minify: true,
  legalComments: 'linked',
  outfile: 'dist/markdown-view.js',
})
// Keep the read-only Team check in sync with the CLI's hook registrations.
const installer = fs.readFileSync('../../crates/flowmux-cli/src/hook_install.rs', 'utf8')
const events = {}
for (const agent of ['claude', 'codex', 'gemini']) {
  const src = installer.split('const ' + agent.toUpperCase() + '_EVENTS:')[1].split('];')[0]
  const rows = [
    ...src.matchAll(
      /name: "(\w+)",\s*subcommand: "([\w-]+)",(?:\s*\/\/[^\n]*)*\s*matcher: "([^"]*)",\s*timeout: (\d+),/g,
    ),
  ]
  if (!rows.length || rows.length !== src.split('MatcherHook {').length - 1)
    throw Error('Check native hook table for ' + agent)
  events[agent] = rows.map(([, name, action, matcher, timeout]) => ({
    name,
    action,
    matcher,
    timeout: +timeout,
  }))
}
fs.writeFileSync('dist/hook-events.json', JSON.stringify(events))
// Use the native installer's plugin and lifecycle table on Windows too.
const cline = [
  ...installer
    .split('const CLINE_EVENTS:')[1]
    .split('];')[0]
    .matchAll(/name: "(\w+)",\s*subcommand: "([\w-]+)"/g),
].map(([, name, action]) => ({ name, action }))
const openCode = installer
  .split('fn opencode_plugin_source_with_argv(')[1]
  .split('r#"')[1]
  .split('"#,')[0]
  .replaceAll('{{', '{')
  .replaceAll('}}', '}')
const marker = installer.match(/FLOWMUX_OPENCODE_PLUGIN_MARKER: &str = "([^"]+)"/)?.[1]
if (
  !marker ||
  !openCode.includes('{bin_literal}') ||
  !openCode.includes('{trailing_literal}') ||
  cline.length !== 7
)
  throw Error('Review the OpenCode and Cline hook sources')
fs.writeFileSync(
  'dist/provider-hooks.json',
  JSON.stringify({
    cline,
    server: openCode.replace('{marker}', marker).replace('{trailing_literal}', '[]'),
    tui: fs.readFileSync('../../crates/flowmux-cli/src/opencode_session_tui.js', 'utf8'),
  }),
)
const { copyFileSync, cpSync } = require('node:fs')
for (const [name, manifest] of require('./skills.cjs').files) {
  for (const relative of manifest) {
    const file = name + '/' + relative
    fs.mkdirSync(require('node:path').dirname('dist/skills/' + file), { recursive: true })
    copyFileSync('../../.agents/skills/' + file, 'dist/skills/' + file)
  }
}
copyFileSync('../../resources/icons/flowmux.svg', 'dist/flowmux.svg')
copyFileSync('../../shared/browser_feedback_pick.js', 'dist/browser-feedback-pick.js')
// Remove baked rooms left by older incremental builds before packaging.
fs.rmSync('dist/office', { recursive: true, force: true })
// Keep the existing Monaco and Markdown bundle off the startup path.
cpSync('../../editor/flowmux-editor-web/dist', 'dist/editor', { recursive: true })
fs.mkdirSync('dist/fonts', { recursive: true })
for (const family of ['inter', 'jetbrains-mono', 'noto-sans-kr']) {
  copyFileSync(
    'node_modules/@fontsource-variable/' + family + '/LICENSE',
    'dist/fonts/' + family + '-LICENSE.txt',
  )
}
const conpty = process.platform === 'win32' && require('./tools/build-conpty.cjs')()
Promise.all([desktop, require('./build-editor.cjs')(), conpty]).catch((e) => {
  console.error(e)
  process.exitCode = 1
})
