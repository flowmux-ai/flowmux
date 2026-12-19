// SPDX-License-Identifier: GPL-3.0-or-later
// Chromium may still be authorizing a stream after its menu was closed.
// Wait for that request before issuing another one-use token for the same tab.
const requesting = new Map()
export function showUnderlay(el, run, id) {
  let closed = false,
    failed = false,
    node,
    timer
  const doc = el.ownerDocument
  const place = (element) => {
    node = element
    node.className = 'page-underlay'
    node.setAttribute('aria-hidden', 'true')
    if (!node.parentNode) el.appendChild(node)
  }
  function release() {
    clearTimeout(timer)
    if (!node) return
    node.remove()
    if (node.srcObject) {
      for (const track of node.srcObject.getTracks()) track.stop()
      node.srcObject = null
    } else node.width = node.height = 0
    node = null
  }
  async function still(bytes) {
    if (closed || !bytes?.length) return
    const bitmap = await createImageBitmap(new Blob([bytes], { type: 'image/jpeg' }))
    try {
      if (closed || bitmap.width * bitmap.height > 1510000) return
      const canvas = doc.createElement('canvas')
      canvas.width = bitmap.width
      canvas.height = bitmap.height
      canvas.getContext('2d').drawImage(bitmap, 0, 0)
      place(canvas)
    } finally {
      bitmap.close()
    }
  }
  function fallback() {
    if (closed || failed) return
    failed = true
    release()
    run('coverStill')
      .then(still)
      .catch(() => {})
  }
  async function open(result, retry = true) {
    if (closed || failed || !result) return
    if (!result.source) {
      clearTimeout(timer)
      return still(result)
    }
    // Ignore menus dismissed in the first few frames. The native view
    // is already hidden, so it cannot obscure the menu during this wait.
    await new Promise((resolve) => setTimeout(resolve, 40))
    if (closed || failed) return
    const request = navigator.mediaDevices.getUserMedia({
      audio: false,
      video: {
        mandatory: {
          chromeMediaSource: 'tab',
          chromeMediaSourceId: result.source,
          maxWidth: result.width,
          maxHeight: result.height,
          maxFrameRate: 30,
          // Allow a static tab to refresh even when the first paint was missed.
          minFrameRate: 2,
        },
      },
    })
    requesting.set(id, request)
    let stream
    try {
      stream = await request
    } finally {
      requesting.delete(id)
    }
    if (closed || failed) {
      stream.getTracks().forEach((track) => track.stop())
      return
    }
    const video = doc.createElement('video')
    video.muted = video.playsInline = video.disablePictureInPicture = true
    video.srcObject = stream
    node = video
    stream.getVideoTracks()[0].onended = fallback
    video.style.position = 'absolute'
    video.style.visibility = 'hidden'
    el.appendChild(video)
    if (retry) {
      // Chromium can authorize a stream without delivering its first
      // frame on a fast reopen. Retry once before falling back to JPEG.
      clearTimeout(timer)
      timer = setTimeout(() => {
        if (closed || failed || node !== video) return
        release()
        timer = setTimeout(fallback, 1000)
        run('cover')
          .then((r) => open(r, false))
          .catch(fallback)
      }, 400)
    }
    try {
      await video.play()
    } catch {
      if (node === video) fallback()
      return
    }
    if (closed || failed || node !== video) return
    clearTimeout(timer)
    video.style.visibility = ''
    video.style.position = ''
    place(video)
  }
  async function begin() {
    const previous = requesting.get(id)
    if (previous) {
      await run('cover', { deferStream: true })
      await previous.catch(() => {})
    }
    if (!closed && !failed) await open(await run('cover'))
  }
  timer = setTimeout(fallback, 1200)
  begin().catch(fallback)
  return () => {
    closed = true
    release()
  }
}
