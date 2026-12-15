// SPDX-License-Identifier: GPL-3.0-or-later
// Import into a new profile without opening a shell or touching the running desktop.
const path = require('node:path')
const { migrate } = require('./import-gtk.cjs')

function run(args, dialog) {
  const [action, file, destination, agents] = args
  if (![3, 4].includes(args.length) || !file || !destination)
    throw Error('Expected STATE_JSON NEW_PROFILE [AGENT_SESSIONS_DIR]')
  const target = path.resolve(destination)
  const check = action === '--check-gtk-import'
  const confirm = (report) =>
    dialog.showMessageBoxSync({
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
    }) === 1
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
module.exports = { run }
