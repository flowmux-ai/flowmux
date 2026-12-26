// SPDX-License-Identifier: GPL-3.0-or-later
// Run only after all native signing and stapling. PR checks use a throwaway
// key on the packages their job built and never upload signatures. Keep the
// release key out of build jobs.
const crypto = require('node:crypto')
const fs = require('node:fs')
const path = require('node:path')
const { filename, payload } = require('../installer.cjs')
const sign = require('./sign-update.cjs')
async function run() {
  const test = process.argv[2] === '--check'
  const version = require('../package.json').version
  const pair = test && crypto.generateKeyPairSync('ed25519')
  const privateKey = test ? pair.privateKey.export({format:'pem',type:'pkcs8'}) : process.env.UPDATE_PRIVATE_KEY
  const publicKey = test ? pair.publicKey : crypto.createPublicKey(process.env.UPDATE_PUBLIC_KEY)
  const files = [['darwin','arm64'],['linux','x64'],['linux','arm64'],['win32','x64']]
    .map(([os, arch]) => path.join('dist', filename(version, os, arch)))
    .filter((file) => !test || fs.existsSync(file))
  if (!files.length) throw Error('No update package in dist')
  for (const file of files) {
    const data = await payload(file)
    if (fs.readFileSync(file + '.sha256','utf8').split(/\s/)[0] !== data.toString().split('\n')[1])
      throw Error('Digest mismatch: ' + file)
    await sign(file, privateKey)
    if (!crypto.verify(null, data, publicKey, fs.readFileSync(file + '.sig')))
      throw Error('Signing key does not match the key in the desktop')
    if (test) fs.unlinkSync(file + '.sig')
    console.log('Verified', file)
  }
}
run().catch(error => { console.error(error.message); process.exitCode = 1 })
