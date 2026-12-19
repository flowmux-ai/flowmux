// SPDX-License-Identifier: GPL-3.0-or-later
// Loaded only in isolated node:test workers that inject fake agent processes.
// An installed .cmd shim would change argv before the fake spawn sees it.
if (process.platform === 'win32')
  process.env.PATH = require('node:path').join(process.env.SystemRoot, 'System32')
