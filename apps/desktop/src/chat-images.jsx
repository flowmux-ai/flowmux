// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useEffect, useLayoutEffect, useRef, useState } from 'react'

export function ImageDialog({ src, alt, step, copy, close }) {
  const dialog = useRef()
  const [actual, zoom] = useState(false)
  const [error, fail] = useState('')
  useLayoutEffect(() => dialog.current.showModal(), [])
  return (
    <dialog className="chat-preview" ref={dialog} onClose={close}>
      <div className="row">
        {step && (
          <>
            <button onClick={() => step(-1)}>Previous</button>
            <button onClick={() => step(1)}>Next</button>
          </>
        )}
        <button aria-pressed={actual} onClick={() => zoom(!actual)}>Actual size</button>
        <button onClick={() => copy().catch((e) => fail(e.message))}>Copy image</button>
        <output className="grow">{error}</output>
        <button onClick={() => dialog.current.close()}>Close</button>
      </div>
      <div className={'preview-image' + (actual ? ' actual' : '')}>
        <img src={src} alt={alt} onClick={() => zoom(!actual)} />
      </div>
    </dialog>
  )
}
// `open` lets a sent image be opened at its full size.
export function Thumbnail({ tab, image, open }) {
  const [src, set] = useState(null)
  const [full, show] = useState(null)
  const load = (copy) => window.flowmux.service({ op: 'attachedImage', id: tab, image, copy })
  useEffect(() => {
    let active = true
    window.flowmux
      .service({ op: 'imageThumbnail', id: tab, image })
      .then((url) => {
        if (active) set(url)
      })
      .catch(() => {
        if (active) set('')
      })
    return () => {
      active = false
    }
  }, [tab, image])
  const thumbnail = <img className="chat-thumbnail" width="36" height="36" src={src} alt="Pasted image" />
  if (src && open)
    return (
      <>
        <button className="open-image" title="Open image" onClick={() => load().then(show, () => set(''))}>
          {thumbnail}
        </button>
        {full && (
          <ImageDialog src={full} alt="Pasted image" copy={() => load(true)} close={() => show(null)} />
        )}
      </>
    )
  return src ? (
    thumbnail
  ) : (
    <span
      className="chat-thumbnail"
      title={src === '' ? 'An attached image is unavailable.' : undefined}
    >
      {src === '' ? '?' : ''}
    </span>
  )
}
export function isImage(f) {
  return (
    /^image\/(png|jpeg|gif|webp|bmp)$/i.test(f.type) || /\.(png|jpe?g|gif|webp|bmp)$/i.test(f.name)
  )
}

// Decode one image at a time and retain only a small thumbnail in the view.
// Match chat_pane/pastes.rs: shrink each dimension by 25% until the PNG fits.
export async function encode(file, budget) {
  const large = 'This image is too large to attach.'
  if (file.size > 64 * 1024 * 1024) throw Error(large)
  const bitmap = await createImageBitmap(file).catch(() => {
    throw Error('Only PNG, JPEG, GIF, WebP and BMP images can be attached.')
  })
  let { width: w, height: h } = bitmap
  const canvas = new OffscreenCanvas(1, 1)
  async function png(width, height) {
    canvas.width = width
    canvas.height = height
    const ctx = canvas.getContext('2d', { willReadFrequently: true })
    ctx.imageSmoothingQuality = 'high'
    ctx.drawImage(bitmap, 0, 0, width, height)
    return canvas.convertToBlob({ type: 'image/png' })
  }
  try {
    if (w * h > 64 * 1024 * 1024) throw Error(large)
    for (;;) {
      if (w * h <= 16000000 && Math.max(w, h) <= 32767) {
        const blob = await png(w, h)
        if (blob.size <= budget) {
          const scale = Math.min(1, 72 / Math.max(w, h))
          const preview = await png(
            Math.max(1, Math.round(w * scale)),
            Math.max(1, Math.round(h * scale)),
          )
          return {
            bytes: new Uint8Array(await blob.arrayBuffer()),
            preview: new Uint8Array(await preview.arrayBuffer()),
          }
        }
      }
      if (Math.min(w, h) < 64) throw Error(large)
      w = Math.floor(w * 0.75)
      h = Math.floor(h * 0.75)
    }
  } finally {
    bitmap.close()
    canvas.width = canvas.height = 1
  }
}
