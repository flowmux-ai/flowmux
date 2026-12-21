// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useState, useRef } from 'react'

export function Verify({ id, sessionId, turn, index, toast }) {
  const dialog = useRef()
  const [open, show] = useState(false)
  React.useLayoutEffect(() => { if (open) dialog.current.showModal() }, [open])
  const [busy, setBusy] = useState(false)
  const [result, setResult] = useState(turn.verifications?.at(-1))
  const [text, change] = useState(result?.diff ? '' : result?.command || '')
  async function run(images) {
    setBusy(true)
    try {
      const value = await window.flowmux.service({ op: 'checkTurn', id, sessionId,
        index, prompt: turn.body, images, command: text })
      if (value) {
        turn.verifications = [value]
        setResult(value)
      }
    } catch (e) { toast(e.message) }
    finally { setBusy(false) }
  }
  return <>
    <button className="verify-turn" onClick={() => show(true)}>
      {busy ? 'Checking…' : result ? 'Verify again' : 'Verify'}
    </button>
    {open && <dialog onClose={() => show(false)} ref={dialog} className="agent-detail">
      <h3>Verify this response</h3>
      <p>Commands, output and image differences may be saved in this chat.</p>
      <label>Local command
        <input className="grow" value={text} disabled={busy} onChange={e => change(e.target.value)} />
      </label>
      <div className="row">
        {busy ? <button onClick={() => window.flowmux.service({ op: 'stopCheck', id })}>Stop check</button>
          : <>
            <button disabled={!text.trim()} onClick={() => run(false)}>Run check</button>
            <button onClick={() => run(true)}>Compare PNGs</button>
          </>}
        <button onClick={() => dialog.current.close()}>Close</button>
      </div>
      {result && <>
        <strong>{result.stopped ? 'Stopped' : result.exit_code === 0 ? 'Passed' : 'Failed'} · {result.elapsed_ms} ms</strong>
        <p>{result.saved === false ? 'Only available in this tab.' : 'Saved in this chat.'}</p>
        <pre>{result.output}</pre>
        {result.diff && <details><summary>View diff</summary>
          <img style={{ maxWidth: '100%' }} src={result.diff} alt="Changed pixels" /></details>}
      </>}
    </dialog>}
  </>
}
