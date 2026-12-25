// SPDX-License-Identifier: GPL-3.0-or-later
// Chat mode with ACP agents, through the isolated ACP fixture.
const assert = require('node:assert/strict')
module.exports = async ({ js, wait, click, count, capture, connection }) => {
  const button = async (text) => {
    const q = `[...document.querySelectorAll('button')].find(b=>b.innerText.trim()===${JSON.stringify(text)}&&!b.disabled)`
    await wait(q + '!=null')
    await js(q + '.click()')
  }
  const compose = (text) =>
    js(`{
      const field=document.querySelector('.compose textarea')
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(field,${JSON.stringify(text)})
      field.dispatchEvent(new Event('input',{bubbles:true}))
    }`)
  for (const [provider, label] of [
    ['gemini', 'Gemini'],
    ['agy', 'Antigravity'],
    ['opencode', 'OpenCode'],
  ]) {
    if (process.env.FLOWMUX_TEST_ORCHESTRATOR && provider !== 'agy') continue
    const before = await js("document.querySelectorAll('.tab').length")
    await click('Add chat')
    await wait("!!document.querySelector('dialog select#provider')")
    assert.ok(
      await js(
        `!![...document.querySelectorAll('select#provider option')].find(o=>o.value===${JSON.stringify(provider)})`,
      ),
    )
    await js(
      `{const s=document.querySelector('select#provider');s.value=${JSON.stringify(provider)};s.dispatchEvent(new Event('change',{bubbles:true}))}`,
    )
    // Start Chat waits for the working directory check, as in GTK.
    await wait("document.querySelector('dialog button.ok')?.disabled===false")
    // Antigravity reports its models in session/new; Full Access is its own flag (acp.rs).
    if (provider === 'agy') {
      const labels = (select) =>
        js(`Array.from(document.querySelectorAll('dialog ${select} option'), o=>o.textContent)`)
      if (process.env.FLOWMUX_TEST_ORCHESTRATOR) {
        assert.equal(
          await js("document.querySelector('#chat-model').value"),
          'gemini-pro-orchestrator-neon',
        )
        await count('#chat-effort', 0)
        const value = (id) => js("document.querySelector('#chat-" + id + "').value")
        const choose = async (id, option) => {
          await js(`{const s=document.querySelector('#chat-${id}');s.value=${JSON.stringify(option)};
            s.dispatchEvent(new Event('change',{bubbles:true}))}`)
          assert.equal(await value(id), option)
        }
        assert.equal(await value('planner-effort'), 'Gemini 4 Neon (Low)')
        assert.equal(await value('executor-effort'), 'Gemini 4 Hydrogen (Low)')
        await choose('planner', 'gemini-pro-orchestrator')
        await choose('planner-effort', 'Gemini 4 Carbon (Low)')
        await choose('executor', 'gemini-4-neon')
        await choose('executor-effort', 'Gemini 4 Neon (High)')
        assert.equal(await value('planner-effort'), 'Gemini 4 Carbon (Low)')
      } else assert.deepEqual(await labels('#chat-model'), ['M1', 'M2'])
      assert.deepEqual(await labels('#chat-access'), ['Default', 'Full Access'])
    }
    await button('Start Chat')
    await wait("document.querySelectorAll('.tab').length===" + (before + 1))
    await wait("!!document.querySelector('.compose textarea')")
    await click('Chat settings')
    await count('dialog.menu', 1)
    assert.ok(
      !(await js(
        "Array.from(document.querySelectorAll('dialog.menu [role=menuitem]'), el=>el.textContent.trim()).includes('Plan')",
      )),
    )
    await js(
      "document.querySelector('dialog.menu').dispatchEvent(new Event('cancel',{cancelable:true}))",
    )
    await count('dialog.menu', 0)
    await compose('oversized permission')
    await button('Send')
    await count('.chat-approval', 1)
    await wait("document.querySelector('.chat-approval')?.innerText.includes('a.txt')")
    await wait("document.querySelector('.chat-approval')?.innerText.includes('(truncated)')")
    if (provider === 'gemini') await capture('acp-approval')
    await button('Allow once')
    await wait("document.querySelector('.transcript')?.innerText.includes('Allowed')")
    await compose('hi')
    await button('Send')
    await wait("document.querySelector('.transcript')?.innerText.includes('Hello ACP')")
    assert.match(
      await js("document.querySelector('.transcript').innerText"),
      new RegExp(label + '|Hello'),
    )
    if (provider === 'agy' && process.env.FLOWMUX_TEST_ORCHESTRATOR) {
      await click('Agent sessions')
      await click('Antigravity sessions')
      await count('[data-session-id="acp.session:1"]', 1)
      await js(`document.querySelector('[data-session-id="acp.session:1"]').click()`)
      await wait("document.querySelector('.session-preview')?.innerText.includes('Hello ACP')")
      await click('Close Agent sessions')
      console.log('Saved Antigravity chat found through its own filter')
    }
    if (provider === 'agy' && !process.env.FLOWMUX_TEST_ORCHESTRATOR) {
      const access = async (label) => {
        await click('Chat settings')
        await button(label)
      }
      await access('Full Access')
      await compose('permission')
      await button('Send')
      await button('Allow for this chat')
      await count('.chat-approval', 1)
      await compose('queued with full access')
      await button('Send')
      await count('.queued', 1)
      await access('Default')
      await button('Allow once')
      await count('.chat-spinner', 0)
      assert.equal(await js("document.querySelectorAll('.queued').length"), 1)
      await wait(
        "document.querySelector('.conversation [role=alert]')?.innerText.includes('needs full access')",
      )
      await wait(`document.querySelector('.conversation [role=alert]').getBoundingClientRect().bottom <=
        document.querySelector('.chat-queue').getBoundingClientRect().top`)
      await click('Send now')
      await wait("document.querySelector('dialog h2')?.textContent==='Allow full access?'")
      await button('Cancel')
      await count('.queued', 1)
      await click('Send now')
      await button('Allow once')
      await count('.queued', 0)
      await count('.chat-spinner', 0)
      await wait("document.querySelector('.chat-settings').innerText.includes('Default')")
    }
    if (provider === 'gemini') {
      await capture('acp-chat')
      await compose('revised plan')
      await button('Send')
      await wait("document.querySelector('.transcript')?.innerText.includes('Plan updated')")
      await js(
        "[...document.querySelectorAll('.chat-work summary')].find(s=>s.innerText==='Plan').click()",
      )
      await wait("document.querySelector('.transcript')?.innerText.includes('✓ Read files')")
      assert.ok(
        !(await js("document.querySelector('.transcript').innerText.includes('· Read files')")),
      )
      console.log('Updated ACP plan replaced the first snapshot')
      await compose('image results')
      await button('Send')
      await count('.chat-media img', 2)
      await wait("[...document.querySelectorAll('.chat-media img')].every(img => img.naturalWidth && img.offsetHeight)")
      assert.deepEqual(await js(`[...document.querySelectorAll('.chat-message.reply .chat-md')].slice(-4)
        .map(node => node.querySelector('img')?.alt || node.innerText.trim())`),
        ['Before image', 'Image', 'After image', 'Screenshot'])
      await capture('acp-tool-images')
    }
  }
  if (process.env.FLOWMUX_TEST_ORCHESTRATOR)
    return console.log(
      'Antigravity restored both roles and sent independent model and effort settings',
    )
  console.log('Gemini, Antigravity and OpenCode chats answered, asked permission and continued')
  const windows = process.platform === 'win32'
  const cli =
    process.env.FLOWMUX_TEST_CLI || (windows && require('node:path').resolve('bin/cli/flowmux.exe'))
  if (!cli) return
  // `flowmux chat` drives the visible chat with GTK's replies.
  const env = {
    ...process.env,
    FLOWMUX_SOCKET_PATH: windows
      ? connection.control.replace('pipe\\flowmux-', 'pipe\\flowmux-origin-')
      : require('node:path').join(require('node:path').dirname(connection.control), 'origin'),
  }
  const output = (...args) =>
    require('node:util')
      .promisify(require('node:child_process').execFile)(cli, args, {
        env,
        windowsHide: true,
        timeout: 30000,
        maxBuffer: 8 * 1024 * 1024,
      })
  const run = (...args) => output(...args).then((r) => r.stdout)
  if (windows) {
    delete env.FLOWMUX_CLI_TOKEN
    await assert.rejects(run('chat', 'list'), /Run inside a Flowmux terminal/)
    env.FLOWMUX_CLI_TOKEN = 'wrong'
    await assert.rejects(run('chat', 'list'), /Run inside a Flowmux terminal/)
    env.FLOWMUX_CLI_TOKEN = connection.token
  }
  const chats = JSON.parse(await run('--json', 'chat', 'list'))
  assert.deepEqual(chats.map((c) => c.agent).sort(), ['Antigravity', 'Gemini', 'OpenCode'])
  const pane = chats.find((c) => c.agent === 'OpenCode').pane
  assert.equal((await run('chat', 'send', '--pane', pane, 'from cli')).trim(), 'sent')
  assert.match(
    await run('chat', 'wait', '--timeout', '20', '--pane', pane),
    /> from cli\nHello ACP .*\n\[Completed\]/,
  )
  await wait("document.querySelector('.transcript')?.innerText.includes('from cli')")
  const status = JSON.parse(await run('--json', 'chat', 'status', '--pane', pane))
  assert.deepEqual(JSON.parse(await run('--json', 'chat', 'wait', '--pane', pane)), status)
  assert.equal(status.state, 'ready')
  assert.equal(status.context.window, 1000)
  await assert.rejects(run('chat', 'stop', '--pane', pane), /No turn is running/)
  const surface = status.surface
  const other = require('node:crypto').randomUUID()
  await assert.rejects(
    run('chat', 'status', '--surface', surface, '--pane', other),
    /not in pane/,
  )
  await assert.rejects(run('chat', 'status', '--surface', other), /chat tab not found/)
  const checks = await Promise.all(
    chats.map((c) => run('--json', 'chat', 'status', '--surface', c.surface)),
  )
  assert.deepEqual(checks.map((s) => JSON.parse(s).surface), chats.map((c) => c.surface))
  const expectExit = async (code, state) => {
    await assert.rejects(
      run('--json', 'chat', 'wait', '--pane', pane, '--timeout', '1'),
      (error) => {
        assert.equal(error.code, code)
        const data = JSON.parse(error.stdout)
        assert.equal(data.surface, surface)
        assert.equal(data.state, state)
        return true
      },
    )
  }
  await run('chat', 'send', '--pane', pane, 'permission')
  await count('.chat-approval', 1)
  await expectExit(2, 'waiting_input')
  await button('Allow once')
  await run('chat', 'wait', '--timeout', '10', '--pane', pane)
  await run('chat', 'send', '--pane', pane, 'slow')
  await expectExit(124, 'working')
  await run('chat', 'stop', '--pane', pane)
  await run('chat', 'wait', '--timeout', '10', '--pane', pane)
  console.log('Chat CLI wait 0/2/124, conflicting targets and concurrent reads passed')
  // Stop before any answer arrives. The queued message needs an explicit Send now.
  assert.equal((await run('chat', 'send', '--pane', pane, 'slow')).trim(), 'sent')
  assert.equal((await run('chat', 'send', '--pane', pane, 'after stop')).trim(), 'queued')
  await count('.queued', 1)
  await run('chat', 'stop', '--pane', pane)
  await count('[aria-label="Send now"]', 1)
  const stopped = JSON.parse(await run('--json', 'chat', 'status', '--pane', pane))
  assert.deepEqual(
    [stopped.last_turn.prompt, stopped.last_turn.status, stopped.queued, stopped.queue_paused],
    ['slow', 'Stopped', 1, true],
  )
  assert.deepEqual(
    JSON.parse(await run('--json', 'chat', 'wait', '--timeout', '2', '--pane', pane)),
    stopped,
  )
  // As from the composer, a new message does not wait behind the paused queue.
  assert.equal((await run('chat', 'send', '--pane', pane, 'past the pause')).trim(), 'sent')
  const passed = JSON.parse(await run('--json', 'chat', 'wait', '--timeout', '10', '--pane', pane))
  assert.deepEqual([passed.last_turn.prompt, passed.queued], ['past the pause', 1])
  await click('Send now')
  await count('.queued', 0)
  assert.match(
    await run('chat', 'wait', '--timeout', '20', '--pane', pane),
    /> after stop\nHello ACP .*\n\[Completed\]/,
  )
  // Hold the original image read so Stop lands before the provider sees the turn.
  await require('./chat-image.cjs')(js, wait)
  await compose('cancel before upload')
  const fs = require('node:fs/promises')
  const read = fs.readFile
  const release = Promise.withResolvers()
  const reading = Promise.withResolvers()
  fs.readFile = async (file, ...args) => {
    if (/[0-9a-f]{32}\.png$/.test(file)) {
      reading.resolve()
      await release.promise
    }
    return read(file, ...args)
  }
  try {
    await button('Send')
    await Promise.race([
      reading.promise,
      require('node:timers/promises')
        .setTimeout(5000, null, { ref: false })
        .then(() => assert.fail('Image read did not start')),
    ])
    await run('chat', 'stop', '--pane', pane)
  } finally {
    fs.readFile = read
    release.resolve()
  }
  const cancelled = JSON.parse(
    await run('--json', 'chat', 'wait', '--timeout', '5', '--pane', pane),
  )
  assert.equal(cancelled.last_turn.prompt, 'cancel before upload')
  assert.equal(cancelled.last_turn.status, 'Stopped')
  assert.equal(cancelled.last_turn.answer, '')
  await run('chat', 'send', '--pane', pane, 'next turn')
  assert.match(
    await run('chat', 'wait', '--timeout', '10', '--pane', pane),
    /> next turn\nHello ACP .*\n\[Completed\]/,
  )
  const history = require('node:path').join(
    process.env.FLOWMUX_DESKTOP_PROFILE,
    'chat-history.json',
  )
  assert.doesNotMatch(await read(history, 'utf8'), /cancel before upload/)
  const ledger = require('node:path').join(
    process.env.FLOWMUX_DESKTOP_PROFILE,
    'account-usage.json',
  )
  const usage = async () => JSON.parse(await read(ledger, 'utf8'))['opencode-unknown']
  const beforeSend = await usage()
  // All three independent ACP processes deliberately return the same session ID.
  const stored = JSON.parse(
    await read(
      require('node:path').join(process.env.FLOWMUX_DESKTOP_PROFILE, 'sessions.json'),
      'utf8',
    ),
  )
  const keys = Object.entries(stored).filter(([, s]) => s.sessionId === 'acp-session-1')
  assert.equal(keys.length, 3)
  const savedKey = (provider) => keys.find(([, s]) => s.provider === provider)[0]
  const transcripts = JSON.parse(await read(history, 'utf8'))
  assert.ok(transcripts[savedKey('gemini')].some((m) => m.body === 'revised plan'))
  assert.ok(!transcripts[savedKey('opencode')].some((m) => m.body === 'revised plan'))
  assert.equal(
    stored[savedKey('opencode')].surface,
    chats.find((c) => c.agent === 'OpenCode').surface,
  )
  const gemini = chats.find((c) => c.agent === 'Gemini').surface
  await run('chat', 'send', '--surface', gemini, 'Gemini follow-up')
  const reply = JSON.parse(
    await run('--json', 'chat', 'wait', '--surface', gemini, '--timeout', '10'),
  )
  assert.equal(reply.last_turn.status, 'Completed')
  assert.equal(reply.last_turn.prompt, 'Gemini follow-up')
  await click('Agent sessions')
  for (const [provider, marker, foreign] of [
    ['Gemini', 'Gemini follow-up', 'next turn'],
    ['OpenCode', 'next turn', 'Gemini follow-up'],
  ]) {
    await click(provider + ' sessions')
    await count('[data-session-id="acp-session-1"]', 1)
    await js(`document.querySelector('[data-session-id="acp-session-1"]').click()`)
    await wait(`document.querySelector('.session-preview')?.innerText.includes('${marker}')`)
    assert.ok(
      !(await js(`document.querySelector('.session-preview').innerText.includes('${foreign}')`)),
    )
  }
  await click('Close Agent sessions')
  // Use stdin so the OS argument limit cannot mask Flowmux's 128 KiB boundary.
  const sendText = (text) => {
    const sent = require('node:util').promisify(require('node:child_process').execFile)(
      cli,
      ['chat', 'send', '--pane', pane, '-'],
      { env, windowsHide: true, timeout: 30000 },
    )
    // An oversized stream can outlive the CLI's bounded read.
    sent.child.stdin.on('error', (e) => {
      assert.ok(Buffer.byteLength(text) > 128 * 1024 && ['EPIPE', 'ECONNRESET'].includes(e.code))
    })
    sent.child.stdin.end(text)
    return sent
  }
  const large = '한글' + '\x01'.repeat(128 * 1024 - 6)
  await assert.rejects(sendText(large + 'b'), /128 KiB/)
  assert.equal((await sendText(large)).stdout.trim(), 'sent')
  const delivered = JSON.parse(
    await run('--json', 'chat', 'wait', '--timeout', '10', '--pane', pane),
  )
  assert.equal(delivered.last_turn.status, 'Completed')
  assert.ok(delivered.last_turn.prompt === large, 'The 128 KiB message changed in transit')
  assert.match(delivered.last_turn.answer, /^Hello ACP/)
  const saved = JSON.parse(await read(history, 'utf8'))[savedKey('opencode')]
  assert.ok(saved.at(-2)?.body === large, 'The latest prompt was lost from saved history')
  assert.deepEqual(saved.at(-1).stats.usage, { input_tokens: 111, output_tokens: 22 })
  const totals = await usage()
  assert.equal(totals.input - beforeSend.input, 111)
  assert.equal(totals.output - beforeSend.output, 22)
  const idle = JSON.parse(
    await run('--json', 'chat', 'wait', '--timeout', '18446744073709551615', '--pane', pane),
  )
  assert.equal(idle.state, 'ready')
  await run('chat', 'send', '--pane', pane, 'large reply')
  const latest = JSON.parse(
    await run('--json', 'chat', 'wait', '--timeout', '15', '--pane', pane),
  ).last_turn
  assert.equal(latest?.prompt, 'large reply')
  assert.equal(latest.status, 'Completed')
  assert.equal(latest.answer.length, 2 * 1024 * 1024 + 2)
  await wait("Array.from(document.querySelectorAll('.transcript .question')).at(-1)?.innerText.includes('large reply')")
  const { turns } = JSON.parse(await run('--json', 'chat', 'read', '--pane', pane, '--turns', '1'))
  assert.ok(turns[0].answer === latest.answer && latest.answer.endsWith(' 끝'))
  console.log('The live prompt and 6 MiB Korean reply survived chat wait and read')
  await assert.rejects(sendText('\x01'.repeat(200 * 1024)), /128 KiB/)
  const createChat = async (agent) =>
    JSON.parse(await run('--json', 'chat', 'new', '--pane', pane, '--agent', agent))
  const [first, second, third] = await Promise.all([
    createChat('claude'),
    createChat('codex'),
    createChat('claude'),
  ])
  assert.equal(new Set([first.surface, second.surface, third.surface]).size, 3)
  assert.equal(first.agent, 'Claude')
  assert.equal(second.agent, 'Codex')
  assert.equal(third.agent, 'Claude')
  // An offline chat connects, then takes the message. Two sent at once both run.
  assert.equal(second.state, 'offline')
  const chat = async (...args) => JSON.parse(await run('--json', 'chat', ...args, '--surface', second.surface))
  assert.equal((await run('chat', 'send', '--surface', second.surface, 'Later message')).trim(), 'sent')
  assert.equal((await chat('wait', '--timeout', '10')).last_turn.prompt, 'Later message')
  await run('chat', 'end', '--surface', second.surface)
  await Promise.all(['One: Later message', 'Two: Later message'].map((text) => run('chat', 'send', '--surface', second.surface, text)))
  await chat('wait', '--timeout', '10')
  const { turns: both } = await chat('read', '--turns', '2')
  assert.deepEqual(both.map((turn) => [turn.prompt, turn.status]).sort(), [['One: Later message', 'Completed'], ['Two: Later message', 'Completed']])
  await run('chat', 'end', '--surface', second.surface)
  assert.equal((await chat('status')).state, 'offline')
  await assert.rejects(
    run('chat', 'send', '--surface', first.surface, '/side test'),
    /Send a message in this Claude chat/,
  )
  // Terminal commands on a chat, and the agent list, name the command that reaches it.
  await run('focus-tab', first.surface, '--pane', pane)
  for (const command of [['read-screen', pane], ['send-keys', pane, 'text']])
    await assert.rejects(run(...command), /flowmux chat/)
  const agents = await output('agents')
  assert.match(agents.stdout + agents.stderr, /flowmux chat list/)
  assert.deepEqual(JSON.parse(await run('--json', 'agents')), [])
  // The host explains agents in GTK's shape; chat tabs are not terminal agents.
  assert.deepEqual(JSON.parse(await run('--json', 'agents', '--explain')), [])
  console.log('flowmux chat listed, sent, waited for and read the visible chat')
}
