// SPDX-License-Identifier: GPL-3.0-or-later
const esbuild = require('esbuild')
esbuild.buildSync({
  entryPoints: ['src/index.jsx'],
  bundle: true,
  loader: { '.woff2': 'file', '.svg': 'dataurl' },
  assetNames: 'fonts/[name]-[hash]',
  minify: true,
  legalComments: 'linked',
  define: { 'process.env.NODE_ENV': '"production"' },
  outfile: 'dist/desktop.js',
})
const { copyFileSync } = require('node:fs')
for (const family of ['inter', 'jetbrains-mono', 'noto-sans-kr']) {
  copyFileSync(
    'node_modules/@fontsource-variable/' + family + '/LICENSE',
    'dist/fonts/' + family + '-LICENSE.txt',
  )
}
