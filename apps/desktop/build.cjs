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
  entryPoints: [require.resolve('image-size')],
  platform: 'node', bundle: true, outfile: 'dist/image-size.cjs',
})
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
// Keep xterm 6 patches local to the bundle. Check the exact upstream
// declarations and rendering paths before accepting an addon upgrade.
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
          // Floor device pixels in the DOM renderer too. A terminal can move
          // from it to WebGL in use, and its text must not shift.
          const advance = 'this.dimensions.device.char.width=this._charSizeService.width*e'
          for (const text of [marker, advance])
            if (source.split(text).length !== 2)
              throw Error('Review xterm cell metrics before updating')
          // CircularList wraps at _maxLength. An empty tab need not reserve up to a million slots.
          const initial = 'this._array=new Array(this._maxLength)'
          const resize = 'let i=new Array(e);for(let r=0;r<Math.min(e,this.length);r++)'
          for (const text of [initial, resize])
            if (source.split(text).length !== 2)
              throw Error('Review xterm scrollback allocation before updating')
          return {
            contents: source
              .replace(initial, 'this._array=[]')
              .replace(resize, resize.replace('new Array(e)', 'new Array(Math.min(e,this.length))'))
              .replace(
                marker,
                'this._validateAndSet(window.flowmux?.platform==="linux"?Math.round(e.width):e.width,e.fontBoundingBoxAscent',
              )
              .replace(
                advance,
                'this.dimensions.device.char.width=Math.floor(this._charSizeService.width*e)',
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
          // xterm already compares each cell with its cached model. Reuse that
          // result when a TUI keeps moving the cursor over identical output.
          const update =
            'this._glyphRenderer.value.beginFrame()?(this._clearModel(!0),this._updateModel(0,this._terminal.rows-1)):this._updateModel(t,n)'
          const paint =
            'this._rectangleRenderer.value.renderBackgrounds(),this._glyphRenderer.value.render(this._model),' +
            '(!this._cursorBlinkStateManager.value||this._cursorBlinkStateManager.value.isCursorVisible)&&this._rectangleRenderer.value.renderCursor()'
          const frame = update + ',' + paint
          const begin = 'this._model.cursor=void 0;let se=!1;'
          const end = 'se&&this._rectangleRenderer.value.updateBackgrounds(this._model),this._rectangleRenderer.value.updateCursor(this._model)'
          const reset = '_clearModel(t){this._model.clear()'
          // Changing the backing size erases the canvas. Paint before Chromium
          // composites this frame, including fractional display scale changes.
          const resize = 'this._clearModel(!1)'
          const pixels = 'this._canvas.width=t,this._canvas.height=n,this._requestRedrawViewport()'
          const repaint = '!this._coreService.decPrivateModes.synchronizedOutput&&this.renderRows(0,this._terminal.rows-1)'
          const init = '_initializeWebGLState(){'
          for (const marker of [frame, begin, end, reset, resize, pixels, init]) {
            if (patched.split(marker).length !== 2) throw Error('Review xterm WebGL frame invalidation')
          }
          // xterm rasterizes its atlas at the terminal's device pixel size. Use the
          // native level directly instead of rebuilding a pyramid for each new glyph.
          const mipmap = 't.generateMipmap(t.TEXTURE_2D)'
          if (patched.split(mipmap).length !== 2) throw Error('Review xterm atlas filtering')
          // A 256px page quarters the upload for a newly seen glyph at
          // typical terminal sizes. Keep the larger page for zoom and HiDPI.
          const atlasSize = 'this._textureSize=512'
          if (patched.split(atlasSize).length !== 2) throw Error('Review xterm atlas dimensions')
          // xterm keeps every glyph in every color it has drawn. An agent that
          // animates truecolor text grows the atlas to several 256 MiB pages.
          // Start again between frames, and allow more when one screen needs it.
          const atlas = 'beginFrame(){return this._requestClearModel}'
          const atlasInit = 'this._requestClearModel=!1'
          const atlasChanged = 'this._requestClearModel=!0'
          const atlasFrame = 'beginFrame(){return this._atlas?this._atlas.beginFrame():!0}'
          const atlasSet = 'setAtlas(t){'
          for (const marker of [atlas, atlasInit, atlasFrame, atlasSet]) {
            if (patched.split(marker).length !== 2) throw Error('Review xterm atlas growth')
          }
          if (patched.split(atlasChanged).length !== 3) throw Error('Review xterm atlas growth')
          // RectangleRenderer reserves enough capacity for a busy screen. Upload
          // only the active eight-float rectangles. The first background quad
          // covers the entire viewport and can use the GPU's native clear.
          const rect = '_renderVertices(t){let n=this._gl;'
          const sendRects =
            'n.bufferData(n.ARRAY_BUFFER,t.attributes,n.DYNAMIC_DRAW),' +
            'n.drawElementsInstanced(this._gl.TRIANGLE_STRIP,4,n.UNSIGNED_BYTE,0,t.count)'
          for (const marker of [rect, sendRects]) {
            if (patched.split(marker).length !== 2) throw Error('Review xterm rectangle layout')
          }
          const renderer = patched
            .replace(rect, rect + `
              const a=t.attributes
              let first=0
              if(t===this._vertices && t.count && a[0]===0 && a[1]===0 &&
                  a[2]===1 && a[3]===1 && a[7]===1) {
                n.clearColor(a[4],a[5],a[6],1)
                n.clear(n.COLOR_BUFFER_BIT)
                first=1
              }
              if (t.count<=first) return
            `)
            .replace(sendRects, sendRects.replace('t.attributes', 'a.subarray(first*8,t.count*8)')
              .replace('t.count)', 't.count-first)'))
            .replace(atlasSize, 'this._textureSize=this._config.deviceCellHeight<=28&&this._config.deviceCellWidth<=16?256:512')
            .replace(atlasInit, 'this._changes=0,this._limit=2**23,this._cleared=-1/0')
            .replaceAll(atlasChanged, 'this._changes++')
            .replace(atlas, `beginFrame(){
              if(this._pages.reduce((n,p)=>n+p.canvas.width*p.canvas.height,0)>this._limit){
                const now=performance.now()
                this._limit=now-this._cleared<5000?Math.min(this._limit*2,2**25):2**23
                this._cleared=now
                for(const p of this._pages.splice(0)){
                  this._onRemoveTextureAtlasCanvas.fire(p.canvas)
                  p.canvas.width=p.canvas.height=0
                }
                this._activePages.length=0
                this._overflowSizePage=void 0
                this._cacheMap.clear()
                this._cacheMapCombined.clear()
                this._createNewPage()
                this._changes++
              }
              return this._changes
            }`)
            // Each terminal that shares the atlas refreshes once after a change
            // and frees the textures of pages that are gone.
            .replace(atlasFrame, `beginFrame(){
              if(!this._atlas)return!0
              const changes=this._atlas.beginFrame()
              if(changes===this._changes)return!1
              this._changes=changes
              const gl=this._gl
              this._atlasTextures.forEach((t,i)=>{
                if(i>=this._atlas.pages.length&&t.version!==-1){
                  gl.activeTexture(gl.TEXTURE0+i)
                  gl.bindTexture(gl.TEXTURE_2D,t.texture)
                  gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,1,1,0,gl.RGBA,gl.UNSIGNED_BYTE,null)
                }
                t.version=-1
              })
              return!0
            }`)
            .replace(atlasSet, atlasSet + 'this._changes=void 0;')
            .replace(mipmap, 't.texParameteri(t.TEXTURE_2D,t.TEXTURE_MIN_FILTER,t.LINEAR)')
            .replace(init, init + 'this._frameReady=false;')
            .replace(resize, resize + ',' + repaint)
            .replace(pixels, pixels + ',this._frameReady=false,' + repaint)
            .replace(reset, '_clearModel(t){this._frameReady=false;this._model.clear()')
            .replace(begin, 'const before=this._model.cursor;' + begin)
            .replace(end, end + `;
              const after = this._model.cursor
              const ready = this._frameReady
              this._frameReady = true
              return !ready || se || (before !== after && (
                !before || !after || before.x !== after.x || before.y !== after.y ||
                before.width !== after.width || before.style !== after.style ||
                before.cursorWidth !== after.cursorWidth || before.dpr !== after.dpr))
            `)
            .replace(frame, '(' + update + ') && (' + paint + ')')
          return { contents: renderer + '\nexport function setBlinkInterval(ms) { Ut = ms }\n' }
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
  entryPoints: ['src/vector-worker.js'],
  bundle: true,
  minify: true,
  format: 'esm',
  legalComments: 'linked',
  outfile: 'dist/vector-worker.js',
})
fs.copyFileSync('node_modules/@thorvg/webcanvas/dist/thorvg.wasm', 'dist/thorvg.wasm')
const nanum = 'node_modules/@expo-google-fonts/nanum-gothic/'
fs.copyFileSync(nanum + '400Regular/NanumGothic_400Regular.ttf', 'dist/NanumGothic.ttf')
fs.copyFileSync(nanum + 'LICENSE_FONT', 'dist/NanumGothic-LICENSE.txt')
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
copyFileSync('../../resources/icons/flowmux-256.png', 'dist/flowmux.png')
if (process.platform === 'win32') {
  // ICO supports PNG frames. Preserve the original artwork at each size
  // so Windows can select the right frame at different desktop scales.
  const sizes = [16, 24, 32, 48, 64, 96, 128, 256]
  const header = Buffer.alloc(6 + sizes.length * 16)
  header.writeUInt16LE(1, 2)
  header.writeUInt16LE(sizes.length, 4)
  let offset = header.length
  const frames = sizes.map((size, index) => {
    const frame = fs.readFileSync('../../resources/icons/flowmux-' + size + '.png')
    const entry = 6 + 16 * index
    header[entry] = header[entry + 1] = size === 256 ? 0 : size
    header.writeUInt16LE(1, entry + 4)
    header.writeUInt16LE(32, entry + 6)
    header.writeUInt32LE(frame.length, entry + 8)
    header.writeUInt32LE(offset, entry + 12)
    offset += frame.length
    return frame
  })
  fs.writeFileSync('dist/flowmux.ico', Buffer.concat([header, ...frames]))
}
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
