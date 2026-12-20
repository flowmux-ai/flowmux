// SPDX-License-Identifier: GPL-3.0-or-later
// Run inside the isolated, unpackaged Electron memory benchmark only.
const fs = require('node:fs')
const path = require('node:path')
const { setTimeout: delay } = require('node:timers/promises')

module.exports = async (win, id, state, wait) => {
  const profile = process.env.FLOWMUX_DESKTOP_PROFILE
  const codex = process.env.FLOWMUX_BENCH_CODEX
  const port = Number(process.env.FLOWMUX_BENCH_PORT)
  const dir = path.join(profile, 'task')
  const home = path.join(profile, 'codex')
  const js = (s) => win.webContents.executeJavaScript(s)
  const take = (name) => require('./measure.cjs')(name, 1, 0, state)
  const status = async () => (await fetch('http://127.0.0.1:' + port + '/status')).text()
  if (!win.isVisible() || !Number.isInteger(port) || (await status()) !== 'ready')
    throw Error('Expected a visible benchmark and a fresh local model server')
  fs.mkdirSync(dir)
  fs.mkdirSync(home)
  fs.writeFileSync(path.join(home, 'config.toml'), [
    'model="gpt-5"', // CLI protocol label. The actual model is the local GGUF.
    'model_provider="local_test"',
    'check_for_update_on_startup=false',
    'sandbox_mode="read-only"',
    'approval_policy="never"',
    '[analytics]',
    'enabled=false',
    '[model_providers.local_test]',
    'name="Flowmux test"',
    'base_url="http://127.0.0.1:' + port + '/v1"',
    'wire_api="responses"',
    'requires_openai_auth=false',
    '[projects.' + JSON.stringify(dir) + ']',
    'trust_level="trusted"',
  ].join('\n'))
  const quote = (value) => "'" + value.replaceAll("'", "''") + "'"
  const data = [
    '$env:CODEX_HOME=' + quote(home),
    '$env:HOME=' + quote(dir),
    '$env:USERPROFILE=$env:HOME',
    "$env:NO_PROXY='127.0.0.1,localhost'",
    "$env:HTTPS_PROXY='http://127.0.0.1:1'",
    '$env:HTTP_PROXY=$env:HTTPS_PROXY',
    'Set-Location -LiteralPath $env:HOME',
    '& ' + quote(codex) + " --no-alt-screen 'List tips for growing tomatoes. Do not run tools or commands.'\r",
  ].join('; ')
  await js('window.flowmux.send(' + JSON.stringify({ op: 'input', id, data }) + ')')
  await wait(async () => (await status()) === 'streaming')
  await delay(1500)
  await js('(' + (() => {
    const gl = document.querySelector('.xterm-screen > canvas:not(.xterm-link-layer)').getContext('webgl2')
    const stats = window.drawStats = { draws: 0, instances: 0, uploads: 0, pixels: 0, mipmaps: 0, bytes: 0, clears: 0 }
    const draw = gl.drawElementsInstanced.bind(gl)
    gl.drawElementsInstanced = (...args) => {
      stats.draws++
      stats.instances += args[4]
      return draw(...args)
    }
    const transfer = gl.bufferData.bind(gl)
    gl.bufferData = (...args) => {
      stats.bytes += args[1]?.byteLength || 0
      return transfer(...args)
    }
    const clear = gl.clear.bind(gl)
    gl.clear = (...args) => {
      stats.clears++
      return clear(...args)
    }
    const upload = gl.texImage2D.bind(gl)
    gl.texImage2D = (...args) => {
      stats.uploads++
      const source = args[5]
      stats.pixels += args.length === 6 ? source.width * source.height : args[3] * args[4]
      return upload(...args)
    }
    const mipmap = gl.generateMipmap.bind(gl)
    gl.generateMipmap = (...args) => {
      stats.mipmaps++
      return mipmap(...args)
    }
  }).toString() + ')()')
  const start = Date.now()
  await take('agent')
  const ms = Date.now() - start
  const stats = await js('window.drawStats')
  const { draws } = stats
  console.log('WebGL streaming', JSON.stringify(stats))
  if (!draws || (await status()) !== 'streaming') throw Error('Invalid streaming sample')
  console.log('Codex streaming', { focused: win.isFocused(), ms, draws, perSecond: draws * 1000 / ms })
  await wait(async () => (await status()) === 'done')
  await delay(2500)
  console.log('WebGL through reply', JSON.stringify(await js('window.drawStats')))
  await take('settled')
}
