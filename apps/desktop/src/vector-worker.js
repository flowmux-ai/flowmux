// SPDX-License-Identifier: GPL-3.0-or-later
import ThorVG from '@thorvg/webcanvas'

let bounds, resize
self.onmessage = ({ data }) => {
  if (data.target) load(data).catch((error) => self.postMessage(error.message))
  else {
    bounds = data
    resize?.(bounds)
  }
}

async function load({ target, data }) {
  const TVG = await ThorVG.init({
    renderer: 'sw',
    locateFile: () => new URL('thorvg.wasm', self.location).href,
  })
  // ThorVG uses the first loaded font as fallback. Canvas registers a Latin-only default.
  const font = await fetch('NanumGothic.ttf')
  TVG.Font.load('NanumGothic', new Uint8Array(await font.arrayBuffer()))
  const canvas = new TVG.Canvas(target, { width: 1, height: 1, enableDevicePixelRatio: false })
  const bytes = Uint8Array.fromBase64(data.slice(data.indexOf(',') + 1))
  const animation = data.startsWith('data:application/json') ? new TVG.Animation().load(bytes) : null
  const picture = animation ? animation.picture : new TVG.Picture().load(bytes, { type: 'svg' })
  const { width, height } = picture.size()
  if (width <= 0 || height <= 0 || !Number.isFinite(width + height)) throw Error('Invalid image size')
  canvas.add(picture)
  const draw = () => canvas.update().render()
  resize = ({ width: w, height: h }) => {
    // Bound the software buffer even on high-DPI displays.
    const scale = Math.min(w / width, h / height, 4096 / Math.max(width, height))
    const x = Math.max(1, Math.round(width * scale))
    const y = Math.max(1, Math.round(height * scale))
    canvas.resize(x, y)
    picture.size(x, y)
    draw()
    if (animation?.info().totalFrames > 1) animation.play(draw)
  }
  if (bounds) resize(bounds)
}
