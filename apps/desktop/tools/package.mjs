// SPDX-License-Identifier: GPL-3.0-or-later
// Native candidate. Distribution identities are opt-in and verified after packaging.
import { packager } from '@electron/packager'
import { FetchDownloader } from '@electron/get'
import retryDownload from './build-download.cjs'
import { execFileSync, spawnSync } from 'node:child_process'
import {
  copyFileSync,
  cpSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { createPublicKey } from 'node:crypto'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'

const require = createRequire(import.meta.url)
const info = require('../package.json')
const win = process.platform === 'win32'
const mac = process.platform === 'darwin'
// The public half of the release signing key. A source install uses it to
// update itself from the signed release. Rotate it with FLOWMUX_UPDATE_PUBLIC_KEY.
const releaseKey = `-----BEGIN PUBLIC KEY-----
MCowBQYDK2VwAyEARJB+2dfO2SU3ALBAwkd5YWSt/K4KIm9rOF7El/HDFsY=
-----END PUBLIC KEY-----
`
const identity = mac && process.env.FLOWMUX_MAC_SIGN_IDENTITY
const thumbprint = win && process.env.FLOWMUX_WINDOWS_SIGN_THUMBPRINT
if (identity && !identity.startsWith('Developer ID Application: '))
  throw Error('Use the full Developer ID Application identity')
if (thumbprint && !/^[0-9a-f]{40}$/i.test(thumbprint))
  throw Error('Invalid Windows certificate thumbprint')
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
  const sourceRoot = process.env.FLOWMUX_SOURCE_INSTALL === '1' && !win && !identity ? root : undefined
  let updateKey
  const pem =
    process.env.UPDATE_PUBLIC_KEY ||
    (process.env.FLOWMUX_UPDATE_PUBLIC_KEY
      ? readFileSync(process.env.FLOWMUX_UPDATE_PUBLIC_KEY, 'utf8')
      : sourceRoot && releaseKey)
  if (pem) {
    if (!pem.trimStart().startsWith('-----BEGIN PUBLIC KEY-----'))
      throw Error('Expected a public update key')
    const key = createPublicKey(pem)
    if (key.asymmetricKeyType !== 'ed25519') throw Error('Expected an Ed25519 update key')
    updateKey = key.export({ format: 'pem', type: 'spki' })
  }
  writeFileSync(
    join(dir, 'package.json'),
    JSON.stringify({ name, productName: 'Flowmux', version, main, license, updateKey, sourceRoot }),
  )
  const tracked = execFileSync('git', ['ls-files', '-z', '--', '*.cjs', '*.html'], {
    encoding: 'utf8',
  })
  for (const file of tracked.split('\0'))
    if (file && !file.includes('/') && !file.startsWith('build')) copy(file, file)
  for (const file of [
    'tools/import-gtk.cjs',
    'tools/export-gtk.cjs',
    'tools/import-assets.cjs',
    'tools/desktop-import.cjs',
  ])
    copy(file, file)
  if (mac) copy(join(root, 'scripts/update-macos-dmg.sh'), 'update-macos-dmg.sh')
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
    // The WebCanvas tarball omits the licenses for the JS bindings and WASM engine.
    if (path === 'node_modules/@thorvg/webcanvas') {
      copy('licenses/ThorVG.txt', 'licenses/@thorvg/webcanvas/LICENSE')
      continue
    }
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
  if (!win) {
    copy(join(release, 'flowmux-daemon'), 'bin/cli/flowmux-daemon')
    copy(join(release, 'flowmuxctl'), 'bin/cli/flowmux-md-viewer')
  }
  if (win) {
    // Recheck the build's staged binaries instead of downloading NuGet into the empty package.
    mkdirSync(join(dir, 'bin', 'conpty'))
    for (const name of await require('./build-conpty.cjs')()) {
      const file = join('bin', 'conpty', name)
      copyFileSync(file, join(dir, file))
    }
  }

  let icon = win ? resolve('dist/flowmux.ico') : undefined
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
  const options = {
    dir,
    out,
    icon,
    name: 'Flowmux',
    appBundleId: 'com.flowmux.App',
    // Open Markdown files, as GTK's flowmux-md-viewer did.
    extendInfo: {
      CFBundleIconFile: 'Flowmux.icns',
      // Shown when macOS asks whether a terminal or agent may read these folders.
      ...Object.fromEntries(['Documents', 'Desktop', 'Downloads'].map((name) => [
        'NS' + name + 'FolderUsageDescription',
        'Flowmux needs access to ' + name + ' so terminal panes and file tools can use workspace files.',
      ])),
      CFBundleDocumentTypes: [
        {
          CFBundleTypeName: 'Markdown document',
          CFBundleTypeRole: 'Viewer',
          LSHandlerRank: 'Alternate',
          LSItemContentTypes: ['net.daringfireball.markdown'],
          CFBundleTypeExtensions: ['md', 'markdown', 'mdown'],
        },
      ],
    },
    // The old DMG updater requires a real lowercase flowmux CLI, including
    // on case-sensitive APFS. Use a distinct CFBundleExecutable on macOS.
    executableName: mac ? 'FlowmuxDesktop' : win ? 'Flowmux' : 'flowmux-desktop',
    electronVersion: info.devDependencies.electron,
    download: {
      // The pinned npm package includes the hashes, even when GitHub is offline.
      checksums: require('electron/checksums.json'),
      downloader: {
        download(url, file, options) {
          return retryDownload('Electron from ' + new URL(url).hostname,
            () => new FetchDownloader().download(url, file, options))
        },
      },
    },
    ...(win && { win32metadata: { CompanyName: 'The Flowmux Authors' } }),
    ...(identity && { osxSign: { identity, type: 'distribution' } }),
    ...(thumbprint && {
      windowsSign: {
        automaticallySelectCertificate: false,
        signWithParams: ['/sha1', thumbprint],
      },
    }),
    // Host, CLI and editor workers must be real files, also on Windows.
    asar: false,
    prune: false,
    overwrite: false,
  }
  const [folder] = win
    ? await require('./package-windows.cjs')(packager, options, temp)
    : await packager(options)
  if (!folder) throw Error('Use a new target directory for each candidate')
  if (mac) {
    const bundle = join(folder, 'Flowmux.app')
    const contents = join(bundle, 'Contents')
    const bundledIcon = join(contents, 'Resources', 'Flowmux.icns')
    if (!readFileSync(bundledIcon).equals(readFileSync(icon))) throw Error('Incorrect macOS app icon')
    if (!identity) execFileSync('codesign', ['--force', '--deep', '--sign', '-', bundle])
    execFileSync('codesign', ['--verify', '--deep', '--strict', bundle])
    if (identity) {
      const result = spawnSync('codesign', ['-dv', '--verbose=4', bundle], { encoding: 'utf8' })
      if (result.status || !result.stderr.split('\n').includes('Authority=' + identity))
        throw Error('Unexpected macOS signing identity')
    }
  }
  if (thumbprint) {
    for (const binary of [
      'Flowmux.exe',
      'resources/app/bin/flowmux-desktop-host.exe',
      'resources/app/bin/flowmux-desktop-cookies.exe',
      'resources/app/bin/cli/flowmux.exe',
      'resources/app/bin/cli/flowmuxctl.exe',
    ]) {
      execFileSync(
        'powershell.exe',
        [
          '-NoProfile',
          '-NonInteractive',
          '-Command',
          "$ErrorActionPreference='Stop'; $sig=Get-AuthenticodeSignature -LiteralPath $env:FLOWMUX_VERIFY_FILE; if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Thumbprint -ne $env:FLOWMUX_WINDOWS_SIGN_THUMBPRINT) { exit 1 }",
        ],
        { env: { ...process.env, FLOWMUX_VERIFY_FILE: join(folder, binary) } },
      )
    }
  }
  console.log('Desktop candidate', folder)
} finally {
  try {
    rmSync(temp, { recursive: true, force: true, maxRetries: win ? 6 : 0, retryDelay: 200 })
  } catch (error) {
    // A locked scratch file must not hide the packaging result.
    if (!win || !['EPERM', 'EACCES', 'EBUSY', 'ENOTEMPTY'].includes(error.code)) throw error
    console.warn(`Could not remove temporary build folder "${temp}" (${error.code}).`)
  }
}
