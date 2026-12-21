// SPDX-License-Identifier: GPL-3.0-or-later
const { setTimeout: delay } = require('node:timers/promises')
const transient = new Set([
  'ECONNRESET', 'ETIMEDOUT', 'EAI_AGAIN', 'TimeoutError', 'UND_ERR_SOCKET',
  'UND_ERR_CONNECT_TIMEOUT', 'UND_ERR_HEADERS_TIMEOUT', 'UND_ERR_BODY_TIMEOUT',
])

// Retry the transfer, including body reads, before checksum verification or extraction.
module.exports = async function download(label, transfer) {
  for (let attempt = 1; ; attempt++) {
    try {
      return await transfer()
    } catch (error) {
      const status = error.response?.status
      const code = error.name === 'TimeoutError' ? error.name : error.cause?.code || error.code || error.name
      const retry = status ? [408, 429, 500, 502, 503, 504].includes(status) : transient.has(code)
      const message = label + ' download failed (' + (status ? 'HTTP ' + status : code) + ')'
      if (!retry || attempt === 3) throw Error(message, { cause: error })
      console.warn(message + '. Retrying (' + (attempt + 1) + '/3)...')
      await delay(attempt * 1000)
    }
  }
}
