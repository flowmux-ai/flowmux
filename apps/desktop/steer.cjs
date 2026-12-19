// SPDX-License-Identifier: GPL-3.0-or-later
// Used both to label queued messages and at the trusted IPC boundary.
// Every 128 KiB CLI message must fit, including an all-ASCII prompt.
const maxPromptLength = 128 * 1024
function compatible(active, message) {
  if (!active || (!message?.prompt?.trim() && !message?.files?.length)) return false
  // An absolute path with a slash after its first component is not a command.
  if (!message.files?.length && /^\/[\p{L}\p{N}_.:-]+(?:\s|$)/u.test(message.prompt)) return false
  return (
    (active.model || '') === (message.model || '') &&
    active.orchestrator?.planner === message.orchestrator?.planner &&
    active.orchestrator?.executor === message.orchestrator?.executor &&
    (active.effort || '') === (message.effort || '') &&
    (active.speed || '') === (message.speed || '') &&
    (active.access || '') === (message.access || '') &&
    !!active.plan === !!message.plan
  )
}
module.exports = { compatible, maxPromptLength }
