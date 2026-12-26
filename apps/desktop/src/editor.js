// SPDX-License-Identifier: GPL-3.0-or-later
import '../../../editor/flowmux-editor-web/src/main.ts'
import { installTooltips } from './tooltip'

document.getElementById('search-dialog-close').title = 'Close search (Esc)'
installTooltips(document, '#search-dialog button[title]')
