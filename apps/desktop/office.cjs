// SPDX-License-Identifier: GPL-3.0-or-later
// Use only the current turn's display fields. Tool output, diffs and drafts stay in the tab.
function activity(agent, chat) {
  if (agent.retry) return
  const detail = agent.detail?.trim()
  const approval = agent.status === 'blocked' && chat?.approval
  if (agent.status === 'done' && chat?.status === 'done') {
    const reply = chat.messages.at(-1)
    if (reply?.body && !reply.own) return reply.body.slice(0, 500).trim().toWellFormed()
  }
  if (!approval && (agent.status !== 'working' || chat?.status !== 'working')) return detail
  let step, running, last
  for (let i = chat.messages.length - 1; i >= 0; i--) {
    const message = chat.messages[i]
    for (let j = (message.work?.length || 0) - 1; j >= 0; j--) {
      const row = message.work[j]
      if (row.kind === 'plan') {
        step ||= row.detail?.match(/^→ (.+)/m)?.[1]
      } else if (row.kind !== 'summary' && !row.interrupted) {
        if (row.running) running ||= row
        else last ||= row
      }
    }
    if (message.own && !message.steered) break
  }
  if (approval) {
    const request = approval.questions?.[0]?.title || approval.title || detail
    return [request, step].filter(Boolean).join('\n').slice(0, 500).toWellFormed()
  }
  const title = row => [row.title, row.file].filter(Boolean).join(' · ')
  const reply = chat.messages.at(-1)
  const text = chat.partial || (!reply?.own && reply?.body)
  const update = text && text.slice(-500).trim().split(/\n\s*\n/).at(-1)
  const recent = last && (last.failed ? 'Failed · ' : 'Last · ') + title(last)
  const current = running ? title(running) : chat.activity
  const lines = step ? [step, current || update || recent] : [current, update || (!running && recent)]
  return lines.filter(Boolean).join('\n').slice(0, 500).toWellFormed() || detail
}

function bubbles(candidates, width, height, scale, members = []) {
  const positions = new Map()
  const taken = members.map(m => ({
    left: (m.x - 10) * scale, right: (m.x + 10) * scale,
    top: (m.y - 38) * scale, bottom: m.y * scale + 18,
  }))
  const rank = c => c.focus ? 0 : c.state === 'blocked' ? 1 : c.state === 'working' ? 2 : 3
  const column = members.length > 1 ? width / Math.min(3, members.length) - 8 : width * 0.65
  for (const c of candidates.slice().sort((a, b) => rank(a) - rank(b))) {
    const center = c.x * scale
    const head = (c.y - 38) * scale
    const zoom = c.detail && width >= 320 ? 1 : Math.min(1, Math.max(0.8, scale / 2))
    const preferred = Math.min(c.focus ? 380 : 300, column)
    const w = c.detail ? Math.max(128 * zoom, preferred) : 156 * zoom
    if (width < w + 8) continue
    // Leave room for two lines per speaker before expanding in a crowded office.
    const crowded = height < 75 * candidates.length
    const sizes = !c.detail ? [0] : c.focus ? [8, 4, 2, 1] : crowded ? [2, 1] : [4, 2, 1]
    for (const lines of sizes) {
      const h = (lines ? 34 + lines * 18 : 46) * zoom
      if (height < h + 8) continue
      const above = head - 16 * Math.max(1, scale) - h
      const spots = [
        [center - w / 2, above],
        [center - w / 2, above - h - 4],
        [center - w / 2, above + h + 4],
      ]
      if (lines && (width >= 320 || members.length === 1)) spots.push(
        [center + 10 * scale + 4, head - h / 2],
        [center - 10 * scale - w - 4, head - h / 2],
        [center - w / 2, c.y * scale + 23],
        [center - w / 2, head - h - 5],
        [center - w / 2, 4],
        [center - w / 2, height - h - 4],
      )
      if (lines && members.length > 1) {
        for (let y = 4; y <= height - h - 4; y += h + 5)
          spots.push([4, y], [(width - w) / 2, y], [width - w - 4, y])
      }
      for (const [x, y] of spots) {
        const left = Math.max(4, Math.min(x, width - w - 4))
        const top = Math.max(4, Math.min(y, height - h - 4))
        if (taken.some(b => left < b.right + 4 && left + w + 4 > b.left &&
          top < b.bottom + 4 && top + h + 4 > b.top)) continue
        taken.push({ left, top, right: left + w, bottom: top + h })
        positions.set(c.id, lines
          ? { left, top: top + h, width: w / zoom, '--lines': lines, transform: 'translateY(-100%) scale(' + zoom + ')' }
          : { left, top, transform: 'scale(' + zoom + ')' })
        break
      }
      if (positions.has(c.id)) break
    }
  }
  return positions
}
module.exports = { activity, bubbles }
