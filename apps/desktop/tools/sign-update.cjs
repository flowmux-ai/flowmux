// SPDX-License-Identifier: GPL-3.0-or-later
// Run offline after native code signing. Never bundle the private key.
const crypto = require('node:crypto')
const fs = require('node:fs')
const { payload } = require('../installer.cjs')

async function sign(file, pem) {
  const key = crypto.createPrivateKey(pem)
  if (key.asymmetricKeyType !== 'ed25519') throw Error('Expected an Ed25519 private key')
  const signature = crypto.sign(null, await payload(file), key)
  fs.writeFileSync(file + '.sig', signature, { flag: 'wx' })
}
module.exports = sign
if (require.main === module) {
  const [, , file, key] = process.argv
  if (!file || !key) throw Error('Expected INSTALLER PRIVATE_KEY_PEM')
  sign(file, fs.readFileSync(key)).catch((error) => {
    console.error(error.message)
    process.exitCode = 1
  })
}
