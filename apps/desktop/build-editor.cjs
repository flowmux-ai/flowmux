// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs')
const path = require('node:path')
const esbuild = require('esbuild')

// Reuse the GTK editor source, workers and Markdown bundle. Only the
// desktop build clips the previous selection to the current viewport.
// In a hidden Chromium frame, a paste replacing N lines with one can
// otherwise paint selection rows outside SelectionsOverlay.prepareRender's
// output array. Do not alter the shared distribution or node_modules.
module.exports = async function buildEditor() {
  const root = path.resolve('../../editor/flowmux-editor-web')
  const version = require('./package.json').devDependencies['monaco-editor']
  if (require(path.join(root, 'package.json')).dependencies['monaco-editor'] !== version)
    throw Error('Keep Monaco versions aligned with flowmux-editor-web')
  let applied = false
  let highlights = false
  // Keep Monaco's dynamic language imports off the first document's load path.
  fs.rmSync('dist/editor/chunks', { recursive: true, force: true })
  await esbuild.build({
    entryPoints: { main: 'src/editor.js' },
    outdir: 'dist/editor',
    splitting: true,
    chunkNames: 'chunks/[name]-[hash]',
    bundle: true,
    format: 'esm',
    platform: 'browser',
    target: ['es2022', 'safari15'],
    minify: true,
    legalComments: 'eof',
    loader: { '.ttf': 'dataurl' },
    alias: { 'monaco-editor': path.resolve('node_modules/monaco-editor') },
    plugins: [
      {
        name: 'desktop-monaco',
        setup(build) {
          // Switching models disposes the 50 ms word-highlighting Delayer.
          // Monaco's own handler ignores cancellations and reports real errors.
          build.onLoad(
            { filter: /[/\\]wordHighlighter[/\\]browser[/\\]wordHighlighter\.js$/ },
            ({ path: file }) => {
              const src = fs.readFileSync(file, 'utf8')
              const call = /this\.runDelayer\.trigger\(\(\) => \{ [^\r\n]+?; \}\);/g
              if (src.match(call)?.length !== 3 || !src.includes('import { onUnexpectedError,'))
                throw Error('Review Monaco word highlighting before updating')
              highlights = true
              return {
                contents: src.replace(call, (line) => line.slice(0, -1) + '.catch(onUnexpectedError);'),
              }
            },
          )
          build.onLoad(
            { filter: /[/\\]viewParts[/\\]selections[/\\]selections\.js$/ },
            ({ path: file }) => {
              const src = fs.readFileSync(file, 'utf8')
              const marker = '_linesVisibleRanges.map(toStyled)'
              if (src.split(marker).length !== 2)
                throw Error('Review Monaco selection layout before updating')
              applied = true
              return {
                contents: src.replace(
                  marker,
                  '_linesVisibleRanges.filter(row => row.lineNumber >= ctx.visibleRange.startLineNumber && row.lineNumber <= ctx.visibleRange.endLineNumber).map(toStyled)',
                ),
              }
            },
          )
        },
      },
    ],
  })
  if (!applied) throw Error('Missing Monaco selection overlay')
  if (!highlights) throw Error('Missing Monaco word highlighter')
}
