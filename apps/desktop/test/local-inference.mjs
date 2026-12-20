// SPDX-License-Identifier: GPL-3.0-or-later
// Run a single deterministic, text-only inference outside the measured process tree.
// Copy this file next to an optional installation of node-llama-cpp. See README.md.
import { getLlama, LlamaChatSession } from 'node-llama-cpp'
import { spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { realpathSync } from 'node:fs'
import http from 'node:http'
import { setTimeout as delay } from 'node:timers/promises'
import { zstdDecompressSync } from 'node:zlib'

const codex = realpathSync(process.argv[2])
const modelPath = realpathSync(process.argv[3])
const llama = await getLlama({ gpu: false, build: 'never' })
const model = await llama.loadModel({ modelPath })
const context = await model.createContext({ contextSize: 2048, threads: 2 })
const prompt = 'List 60 simple tips for growing tomatoes from seed. Give a detailed numbered list with one sentence per tip.'
let status = 'ready'

async function respond(req, res) {
  if (req.url === '/status') return res.end(status)
  if (req.url !== '/v1/responses' || req.method !== 'POST') return res.writeHead(404).end()
  const parts = []
  for await (const chunk of req) parts.push(chunk)
  const raw = Buffer.concat(parts)
  const request = JSON.parse(req.headers['content-encoding'] === 'zstd' ? zstdDecompressSync(raw) : raw)
  // Codex may also request a short title. Never pass client context or tools to the model.
  const title = !request.tools?.length
  if (!title && status !== 'ready') return res.writeHead(409).end()
  if (!title) status = 'streaming'
  const id = title ? 'title' : 'turn'
  const item = { id: 'msg_' + id, type: 'message', role: 'assistant', content: [], status: 'in_progress' }
  res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-cache' })
  const send = (type, fields) => res.write('event: ' + type + '\ndata: ' + JSON.stringify({ type, ...fields }) + '\n\n')
  send('response.created', { response: { id, status: 'in_progress' } })
  send('response.output_item.added', { output_index: 0, item })
  let pending = Promise.resolve()
  let text = ''
  const delta = (part) => {
    text += part
    pending = pending.then(async () => {
      send('response.output_text.delta', { item_id: item.id, output_index: 0, content_index: 0, delta: part })
      await delay(38)
    })
  }
  if (title) delta('Tomato tips')
  else {
    const session = new LlamaChatSession({ contextSequence: context.getSequence() })
    try {
      await session.prompt(prompt, { temperature: 0, maxTokens: 500, onTextChunk: delta })
    } finally {
      session.dispose()
    }
  }
  await pending
  item.content = [{ type: 'output_text', text, annotations: [] }]
  item.status = 'completed'
  send('response.output_item.done', { output_index: 0, item })
  send('response.completed', { response: { id, model: request.model, status: 'completed', output: [item] } })
  res.end()
  if (!title) {
    console.log('Local response SHA-256', createHash('sha256').update(text).digest('hex'))
    status = 'done'
  }
}

const server = http.createServer((req, res) => {
  respond(req, res).catch((error) => {
    console.error(error.message)
    res.destroy()
  })
})
server.listen(0, '127.0.0.1')
await once(server, 'listening')
try {
  const env = { ...process.env, FLOWMUX_BENCH_CODEX: codex, FLOWMUX_BENCH_PORT: String(server.address().port) }
  delete env.OPENAI_API_KEY
  delete env.CODEX_API_KEY
  const child = spawn('pwsh', ['-NoProfile', '-File', 'test/memory.ps1', '-SingleTab', '-Visible'], {
    env, stdio: 'inherit', windowsHide: true,
  })
  const [code] = await once(child, 'exit')
  if (code !== 0 || status !== 'done') throw Error('Codex benchmark incomplete')
} finally {
  server.close()
  server.closeAllConnections()
  await llama.dispose()
}
