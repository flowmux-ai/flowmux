// SPDX-License-Identifier: GPL-3.0-or-later
// Import into a new profile without opening a shell or touching the running desktop.
const fs = require('node:fs')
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
      'A private copy of the original layout and scrollback is kept in gtk-backup/state.json. Keep the GTK chat database and attachments separately.',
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
function build(file, ready, agents) {
  return new Promise((resolve, reject) => {
    const { Worker } = require('node:worker_threads')
    const worker = new Worker(require.resolve('./import-gtk.cjs'), {
      workerData: { file, ready, agents },
    })
    let result
    worker.once('message', (value) => {
      result = value
      if (!agents)
        result.warnings.push('No agent-sessions folder found. Terminal agent IDs will be skipped.')
    })
    worker.once('error', reject)
    worker.once('exit', (code) =>
      code || !result ? reject(Error('GTK import interrupted')) : resolve(result),
    )
  })
}
// The GTK app kept state.json, chat history and editor drafts in its state
// folder and agent session IDs in its data folder.
function gtkSources(app) {
  if (process.platform === 'win32') return
  const home = require('node:os').homedir()
  const mac = process.platform === 'darwin'
  const data =
    process.env.XDG_DATA_HOME || (mac ? app.getPath('appData') : path.join(home, '.local', 'share'))
  const state = process.env.XDG_STATE_HOME || (mac ? data : path.join(home, '.local', 'state'))
  return {
    file: path.join(state, 'flowmux', 'state.json'),
    agents: path.join(data, 'flowmux', 'agent-sessions'),
  }
}
// Never join a backup to the user's current terminal session index.
function agentFolder(file, source) {
  const folder =
    file === source?.file ? source.agents : path.join(path.dirname(file), 'agent-sessions')
  return fs.lstatSync(folder, { throwIfNoEntry: false })?.isDirectory() ? folder : undefined
}
// Offer the GTK workspaces once, when a new default profile first starts.
async function firstLaunch(app, dialog) {
  const dir = app.getPath('userData')
  const marker = path.join(dir, 'gtk-import-offered')
  if (fs.existsSync(path.join(dir, 'layout.json')) || fs.existsSync(marker)) return
  const source = gtkSources(app)
  let staging
  const moved = []
  try {
    if (!source || !fs.statSync(source.file, { throwIfNoEntry: false })?.isFile()) return
    fs.writeFileSync(marker, '', { flag: 'wx' })
    const choice = await dialog.showMessageBox({
      type: 'question',
      message: 'Import your workspaces from the Flowmux GTK app?',
      detail: [
        source.file,
        'Quit GTK first. Import copies your settings and workspaces. Not now starts without either.',
        'Keep a backup of the GTK profile. The original state.json is also saved under gtk-backup in this profile.',
        'Live history keeps up to 256 KiB per terminal and 8 MiB overall.',
        'Running processes, active approvals and browser logins will not transfer.',
        'You can import later in Options → General → GTK migration.',
      ].join('\n'),
      buttons: ['Not now', 'Import'],
      cancelId: 0,
      defaultId: 0,
    })
    if (choice.response !== 1) return
    staging = fs.mkdtempSync(path.join(dir, '.flowmux-import-'))
    const ready = path.join(staging, 'profile')
    const report = await build(source.file, ready, agentFolder(source.file, source))
    if (report.warnings.length) {
      const review = await dialog.showMessageBox({
        ...question(source.file, dir, report),
        message: 'Review warnings before importing your GTK workspaces',
        buttons: ['Cancel', 'Import'],
      })
      if (review.response !== 1) return
    }
    // Only the default first-launch import may inherit local preferences.
    // Do not read executable settings from a manually selected snapshot.
    const config = process.env.XDG_CONFIG_HOME || (process.platform === 'darwin'
      ? app.getPath('appData') : path.join(require('node:os').homedir(), '.config'))
    const original = path.join(config, 'flowmux', 'options.json')
    if (!fs.existsSync(path.join(dir, 'options.json')) && fs.existsSync(original)) {
      const { read, save } = require('../profile.cjs')
      const options = read(original)
      delete options.chat_auto_allow
      delete options.desktop_chat_auto_allow_opt_in
      delete options.agy_cli_auto_allow
      save(path.join(ready, 'options.json'), options)
    }
    // Publish the layout last and never pair it with another profile's history.
    const names = fs
      .readdirSync(ready)
      .sort((a, b) => (a === 'layout.json') - (b === 'layout.json'))
    for (const name of names)
      if (fs.lstatSync(path.join(dir, name), { throwIfNoEntry: false }))
        throw Error('This profile already contains ' + name)
    for (const name of names) {
      const target = path.join(dir, name)
      fs.renameSync(path.join(ready, name), target)
      moved.push(target)
    }
    return report
  } catch (error) {
    for (const target of moved) fs.renameSync(target, path.join(staging, path.basename(target)))
    dialog.showErrorBox(
      'GTK import failed',
      error.message + '\nThe GTK files are unchanged. Retry in Options → General → GTK migration.',
    )
  } finally {
    if (staging) fs.rmSync(staging, { recursive: true, force: true })
  }
}
async function pickProfile(app, dialog, parent, create) {
  const root = path.join(app.getPath('userData'), 'gtk-profiles')
  let target
  if (create) {
    const source = gtkSources(app)
    const picked = await dialog.showOpenDialog(parent, {
      title: 'Choose state.json from a trusted offline GTK backup',
      defaultPath: source?.file && fs.existsSync(source.file) ? source.file : undefined,
      properties: ['openFile'],
      filters: [{ name: 'GTK workspace', extensions: ['json'] }],
    })
    if (picked.canceled) return
    const file = picked.filePaths[0]
    const agents = agentFolder(file, source)
    fs.mkdirSync(root, { recursive: true, mode: 0o700 })
    const staging = fs.mkdtempSync(path.join(root, '.flowmux-import-'))
    const ready = path.join(staging, 'profile')
    target = path.join(root, 'GTK-' + new Date().toISOString().replaceAll(':', '-'))
    try {
      const report = await build(file, ready, agents)
      if (parent.isDestroyed()) return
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
module.exports = { run, pickProfile, firstLaunch }
