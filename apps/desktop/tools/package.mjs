// SPDX-License-Identifier: GPL-3.0-or-later
// Native, unpacked candidate for install testing. No upload, signing service or GTK installer.
import { packager } from '@electron/packager'
import { execFileSync } from 'node:child_process'
import { cpSync, mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'

const require = createRequire(import.meta.url)
const info = require('../package.json')
const win = process.platform === 'win32'
const mac = process.platform === 'darwin'
const ext = win ? '.exe' : ''
const root = resolve(import.meta.dirname, '../../..')
const target = resolve(process.env.CARGO_TARGET_DIR || join(root, 'target'))
const out = process.env.FLOWMUX_PACKAGE_OUT || join(target, 'desktop', info.version)
const temp = mkdtempSync(join(tmpdir(), 'fm-package-'))
const dir = join(temp, 'app')
const copy = (src, name) =>
  cpSync(src, join(dir, name), { recursive: true, verbatimSymlinks: true })

try {
  process.chdir(resolve(import.meta.dirname, '..'))
  mkdirSync(dir)
  const { name, version, main, license } = info
  writeFileSync(
    join(dir, 'package.json'),
    JSON.stringify({ name, productName: 'Flowmux', version, main, license }),
  )
  const tracked = execFileSync('git', ['ls-files', '-z', '--', '*.cjs', '*.html'], {
    encoding: 'utf8',
  })
  for (const file of tracked.split('\0'))
    if (file && !file.includes('/') && !file.startsWith('build')) copy(file, file)
  for (const file of ['tools/import-gtk.cjs', 'tools/export-gtk.cjs', 'tools/import-assets.cjs', 'tools/desktop-import.cjs'])
    copy(file, file)
  copy('dist', 'dist')
  for (const file of [
    'LICENSE',
    'NOTICE',
    'docs/legal/THIRD_PARTY_LICENSES.md',
    'docs/legal/THIRD_PARTY_NOTICES.md',
  ])
    copy(join(root, file), file)
  for (const [path, pkg] of Object.entries(require('../package-lock.json').packages)) {
    if (!path || pkg.dev) continue
    const file = readdirSync(path).find((name) => /^license\b/i.test(name))
    if (!file) throw Error('Missing license for ' + path)
    copy(join(path, file), join('licenses', path.slice('node_modules/'.length), file))
  }
  const release = join(target, 'release')
  for (const binary of ['flowmux-desktop-host', 'flowmux-desktop-cookies'])
    copy(join(release, binary + ext), join('bin', binary + ext))
  for (const cli of ['flowmux', 'flowmuxctl'])
    copy(
      join(release, win ? 'flowmux-desktop-ctl.exe' : 'flowmuxctl'),
      join('bin', 'cli', cli + ext),
    )
  if (!win) copy(join(release, 'flowmux-daemon'), 'bin/cli/flowmux-daemon')
  if (win) await require('./build-conpty.cjs')(join(dir, 'bin', 'conpty'))

  let icon
  if (mac) {
    const icons = join(temp, 'Flowmux.iconset')
    mkdirSync(icons)
    for (const size of [16, 32, 128, 256, 512])
      for (const scale of [1, 2])
        cpSync(
          join(root, 'resources/icons/flowmux-' + size * scale + '.png'),
          join(icons, 'icon_' + size + 'x' + size + (scale === 2 ? '@2x' : '') + '.png'),
        )
    icon = join(temp, 'Flowmux.icns')
    execFileSync('iconutil', ['-c', 'icns', icons, '-o', icon])
  }
  const [folder] = await packager({
    dir,
    out,
    icon,
    name: 'Flowmux',
    appBundleId: 'org.flowmux.desktop.preview',
    executableName: process.platform === 'linux' ? 'flowmux-desktop' : 'Flowmux',
    electronVersion: info.devDependencies.electron,
    // Host, CLI and editor workers must be real files, also on Windows.
    asar: false,
    prune: false,
    overwrite: false,
  })
  if (!folder) throw Error('Use a new target directory for each candidate')
  if (mac) {
    const bundle = join(folder, 'Flowmux.app')
    execFileSync('codesign', ['--force', '--deep', '--sign', '-', bundle])
    execFileSync('codesign', ['--verify', '--deep', '--strict', bundle])
  }
  console.log('Desktop candidate', folder)
} finally {
  rmSync(temp, { recursive: true, force: true })
}
