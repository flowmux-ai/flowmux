// SPDX-License-Identifier: GPL-3.0-or-later
const esbuild = require('esbuild')
esbuild.buildSync({
  entryPoints: ['src/index.jsx'],
  bundle: true,
  minify: true,
  legalComments: 'linked',
  define: { 'process.env.NODE_ENV': '"production"' },
  outfile: 'dist/desktop.js',
})
