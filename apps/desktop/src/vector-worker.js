// SPDX-License-Identifier: GPL-3.0-or-later
import ThorVG from '@thorvg/webcanvas'

let TVG, canvas, ready, bounds, latest, shown
// The target comes once, then sizes and new versions of the source in any order.
self.onmessage = async ({ data }) => {
  try {
    if (data.target) ready = start(data.target)
    else if (data.width) {
      bounds = data
      fit()
    } else {
      latest = data
      await ready
      // A newer version arrived while the renderer was starting.
      if (latest !== data) return
      show(data)
      self.postMessage({ version: data.version })
    }
  } catch (error) {
    self.postMessage({ version: data.version, error: error.message, kept: !!shown })
  }
}

async function start(target) {
  TVG = await ThorVG.init({
    renderer: 'sw',
    locateFile: () => new URL('thorvg.wasm', self.location).href,
  })
  // ThorVG uses the first loaded font as fallback. Canvas registers a Latin-only default.
  const font = await fetch('NanumGothic.ttf')
  TVG.Font.load('NanumGothic', new Uint8Array(await font.arrayBuffer()))
  canvas = new TVG.Canvas(target, { width: 1, height: 1, enableDevicePixelRatio: false })
}

// Load the new picture before removing the old one, so a broken edit changes nothing.
function show({ source, lottie }) {
  if (lottie) JSON.parse(source) // Names the problem. ThorVG only reports a failure.
  const animation = lottie ? new TVG.Animation() : null
  const picture = animation ? animation.picture : new TVG.Picture()
  let size
  try {
    if (animation) animation.load(source)
    else picture.load(source, { type: 'svg' })
    size = picture.size()
    if (size.width <= 0 || size.height <= 0 || !Number.isFinite(size.width + size.height))
      throw Error('Invalid image size')
  } catch (error) {
    // Not on the canvas yet: an animation still owns its picture.
    ;(animation || picture).dispose()
    // ThorVG's own message for a bad SVG describes its parser, not the file.
    throw lottie ? error : Error('This is not a valid SVG')
  }
  if (shown) {
    canvas.remove(shown.picture)
    // Canvas.add took a reference of its own. Without the second dispose each
    // edit leaks the old picture. The animation must release its own first.
    shown.animation?.dispose()
    shown.picture.dispose()
  }
  shown = { animation, picture, ...size }
  canvas.add(picture)
  fit()
}

function fit() {
  if (!shown || !bounds) return
  const { animation, picture, width, height } = shown
  // Bound the software buffer even on high-DPI displays.
  const scale = Math.min(bounds.width / width, bounds.height / height, 4096 / Math.max(width, height))
  const x = Math.max(1, Math.round(width * scale))
  const y = Math.max(1, Math.round(height * scale))
  const draw = () => canvas.update().render()
  canvas.resize(x, y)
  picture.size(x, y)
  draw()
  if (animation?.info().totalFrames > 1) animation.play(draw)
}
