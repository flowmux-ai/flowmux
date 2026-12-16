// SPDX-License-Identifier: GPL-3.0-or-later
// Import into a new profile without opening a shell or touching the running desktop.
const path = require('node:path')
const { migrate } = require('./import-gtk.cjs')

function question(file, target, report) {
  return {
    type: 'question',
    buttons: ['Cancel', 'Create profile'],
    cancelId: 0,
    defaultId: 0,
    message: 'Import this offline GTK snapshot into a new Flowmux profile?',
    detail: [
      path.resolve(file),
      'Destination: ' + target,
      'Workspaces: ' + report.workspaces + ' · Sessions: ' + report.sessions,
      'Images: ' + report.images + ' · Recovered documents: ' + report.recoveries,
      'Only import trusted snapshots. Running processes, active approvals and browser logins will not transfer.',
      ...report.warnings,
    ].join('\n'),
  }
}

function run(args, dialog) {
  const [action, file, destination, agents] = args
  if (action === '--export-gtk') {
    if (args.length !== 3 || !file || !destination)
      throw Error('Expected OFFLINE_DESKTOP_PROFILE NEW_DIRECTORY')
    console.log(
      JSON.stringify(
        require('./export-gtk.cjs').exportGtk(path.resolve(file), path.resolve(destination)),
      ),
    )
    return 0
  }
  if (![3, 4].includes(args.length) || !file || !destination)
    throw Error('Expected STATE_JSON NEW_PROFILE [AGENT_SESSIONS_DIR]')
  const target = path.resolve(destination)
  const check = action === '--check-gtk-import'
  const confirm = (report) => dialog.showMessageBoxSync(question(file, target, report)) === 1
  const report = migrate(path.resolve(file), target, agents && path.resolve(agents), check, confirm)
  if (!report) return 2
  console.log(JSON.stringify(report))
  if (!check)
    dialog.showMessageBoxSync({
      type: 'info',
      message: 'Created a separate Flowmux profile',
      detail:
        'To open it, set FLOWMUX_DESKTOP_PROFILE to ' +
        target +
        ' before launching Flowmux. Leave it unset to return to the default profile.',
    })
  return 0
}
// Keep WAL replay, attachment copies and layout validation off the UI thread.
async function pickProfile(app, dialog, parent, create) {
  const fs = require('node:fs')
  const root = path.join(app.getPath('userData'), 'gtk-profiles')
  let target
  if (create) {
    const picked = await dialog.showOpenDialog(parent, {
      title: 'Choose state.json from a trusted offline GTK backup',
      properties: ['openFile'],
      filters: [{ name: 'GTK workspace', extensions: ['json'] }],
    })
    if (picked.canceled) return
    const file = picked.filePaths[0]
    const folder = path.join(path.dirname(file), 'agent-sessions')
    const agents = fs.lstatSync(folder, { throwIfNoEntry: false })?.isDirectory()
      ? folder
      : undefined
    fs.mkdirSync(root, { recursive: true, mode: 0o700 })
    const staging = fs.mkdtempSync(path.join(root, '.flowmux-import-'))
    const ready = path.join(staging, 'profile')
    target = path.join(root, 'GTK-' + new Date().toISOString().replaceAll(':', '-'))
    try {
      const report = await new Promise((resolve, reject) => {
        const { Worker } = require('node:worker_threads')
        const worker = new Worker(require.resolve('./import-gtk.cjs'), {
          workerData: { file, ready, agents },
        })
        let result
        worker.once('message', (value) => (result = value))
        worker.once('error', reject)
        worker.once('exit', (code) =>
          code || !result ? reject(Error('GTK import interrupted')) : resolve(result),
        )
      })
      if (parent.isDestroyed()) return
      if (!agents)
        report.warnings.push(
          'No agent-sessions folder beside state.json. Terminal agent IDs will be skipped.',
        )
      const choice = await dialog.showMessageBox(parent, question(file, target, report))
      if (choice.response !== 1) return
      if (fs.lstatSync(target, { throwIfNoEntry: false })) throw Error('Profile already exists')
      fs.renameSync(ready, target)
    } finally {
      fs.rmSync(staging, { recursive: true, force: true })
    }
  } else {
    if (!fs.existsSync(root)) throw Error('Import a GTK snapshot first.')
    const picked = await dialog.showOpenDialog(parent, {
      title: 'Choose an imported GTK profile',
      defaultPath: root,
      properties: ['openDirectory'],
    })
    if (picked.canceled) return
    target = picked.filePaths[0]
    if (
      path.dirname(target) !== root ||
      !path.basename(target).startsWith('GTK-') ||
      !fs.lstatSync(target).isDirectory() ||
      !fs.lstatSync(path.join(target, 'layout.json'), { throwIfNoEntry: false })?.isFile()
    )
      throw Error('Choose a GTK profile created here by Flowmux.')
  }
  const choice = await dialog.showMessageBox(parent, {
    type: 'question',
    message: create
      ? 'Profile created. Open it in a separate window?'
      : 'Open this profile in a separate window?',
    detail:
      target +
      '\nOpening starts local shells. Close any GTK sessions that use the same conversations first. Your current profile stays open.',
    buttons: [create ? 'Later' : 'Cancel', 'Open profile'],
    defaultId: 0,
    cancelId: 0,
  })
  if (choice.response === 1) return target
}
module.exports = { run, pickProfile }
