// SPDX-License-Identifier: GPL-3.0-or-later
// Unicode rendering follows GTK chat_pane/transcript/tex.rs.
const SYMBOLS = new Map([
  ['alpha', 'α'], ['beta', 'β'], ['gamma', 'γ'], ['delta', 'δ'], ['epsilon', 'ε'],
  ['varepsilon', 'ε'], ['zeta', 'ζ'], ['eta', 'η'], ['theta', 'θ'], ['iota', 'ι'],
  ['kappa', 'κ'], ['lambda', 'λ'], ['mu', 'μ'], ['nu', 'ν'], ['xi', 'ξ'],
  ['pi', 'π'], ['rho', 'ρ'], ['sigma', 'σ'], ['tau', 'τ'], ['phi', 'φ'],
  ['varphi', 'φ'], ['chi', 'χ'], ['psi', 'ψ'], ['omega', 'ω'], ['Gamma', 'Γ'],
  ['Delta', 'Δ'], ['Theta', 'Θ'], ['Lambda', 'Λ'], ['Xi', 'Ξ'], ['Pi', 'Π'],
  ['Sigma', 'Σ'], ['Phi', 'Φ'], ['Psi', 'Ψ'], ['Omega', 'Ω'], ['times', '×'],
  ['cdot', '·'], ['div', '÷'], ['pm', '±'], ['mp', '∓'], ['le', '≤'],
  ['leq', '≤'], ['ge', '≥'], ['geq', '≥'], ['ne', '≠'], ['neq', '≠'],
  ['approx', '≈'], ['equiv', '≡'], ['sim', '∼'], ['propto', '∝'], ['infty', '∞'],
  ['sum', '∑'], ['prod', '∏'], ['int', '∫'], ['oint', '∮'], ['partial', '∂'],
  ['nabla', '∇'], ['in', '∈'], ['notin', '∉'], ['subset', '⊂'], ['subseteq', '⊆'],
  ['supset', '⊃'], ['cup', '∪'], ['cap', '∩'], ['emptyset', '∅'], ['forall', '∀'],
  ['exists', '∃'], ['neg', '¬'], ['land', '∧'], ['lor', '∨'], ['to', '→'],
  ['rightarrow', '→'], ['leftarrow', '←'], ['Rightarrow', '⇒'], ['Leftarrow', '⇐'], ['leftrightarrow', '↔'],
  ['iff', '⇔'], ['implies', '⇒'], ['mapsto', '↦'], ['ldots', '…'], ['cdots', '⋯'],
  ['dots', '…'], ['circ', '∘'], ['degree', '°'], ['angle', '∠'], ['perp', '⊥'],
  ['parallel', '∥'], ['langle', '⟨'], ['rangle', '⟩'], ['lfloor', '⌊'], ['rfloor', '⌋'],
  ['lceil', '⌈'], ['rceil', '⌉'], ['hbar', 'ℏ'], ['ell', 'ℓ'], ['Re', 'ℜ'],
  ['Im', 'ℑ'],
])
const SUPERSCRIPTS = new Map([
  ['0', '⁰'], ['1', '¹'], ['2', '²'], ['3', '³'], ['4', '⁴'],
  ['5', '⁵'], ['6', '⁶'], ['7', '⁷'], ['8', '⁸'], ['9', '⁹'],
  ['+', '⁺'], ['-', '⁻'], ['=', '⁼'], ['(', '⁽'], [')', '⁾'],
  ['n', 'ⁿ'], ['i', 'ⁱ'], ['T', 'ᵀ'], ['′', '′'],
])
const SUBSCRIPTS = new Map([
  ['0', '₀'], ['1', '₁'], ['2', '₂'], ['3', '₃'], ['4', '₄'],
  ['5', '₅'], ['6', '₆'], ['7', '₇'], ['8', '₈'], ['9', '₉'],
  ['+', '₊'], ['-', '₋'], ['=', '₌'], ['(', '₍'], [')', '₎'],
  ['i', 'ᵢ'], ['j', 'ⱼ'], ['n', 'ₙ'], ['k', 'ₖ'], ['x', 'ₓ'],
])

function formula(text) {
  const chars = Array.from(text)
  let i = 0
  function atom(depth) {
    const c = chars[i++]
    if (!c) return ''
    if (depth >= 32) return c
    const next = () => atom(depth + 1)
    if (c === '{') {
      let group = ''
      while (i < chars.length && chars[i] !== '}') group += next()
      if (chars[i] === '}') i++
      return group
    }
    if (c === '^' || c === '_') {
      const script = Array.from(next())
      const table = c === '^' ? SUPERSCRIPTS : SUBSCRIPTS
      if (script.length && script.every(x => table.has(x))) return script.map(x => table.get(x)).join('')
      return c + (script.length === 1 ? script[0] : '(' + script.join('') + ')')
    }
    if (c !== '\\') return c === '~' || c === '&' ? ' ' : c
    let name = ''
    while (i < chars.length && /[a-z]/i.test(chars[i])) name += chars[i++]
    if (!name) {
      const symbol = chars[i++] || ''
      return /[,;: ]/.test(symbol) ? ' ' : symbol === '!' ? '' : symbol === '\\' ? '; ' : symbol
    }
    const group = x => x.length > 1 ? '(' + x + ')' : x
    if (/^[dt]?frac$/.test(name)) return group(next()) + '/' + group(next())
    if (name === 'sqrt') return '√' + group(next())
    if (/^(text|mathrm|mathbf|mathit|mathsf|mathtt|operatorname|boldsymbol|mbox)$/.test(name)) return next()
    if (/^(left|right|[bB]igg?|displaystyle|limits)$/.test(name)) return ''
    if (/^q?quad$/.test(name)) return ' '
    return SYMBOLS.get(name) || name
  }
  let result = ''
  while (i < chars.length) result += atom(0)
  return result.trim().replace(/\s+/g, ' ')
}

function install(md) {
  md.inline.ruler.before('escape', 'math', (state, silent) => {
    const { src, pos, posMax } = state
    if (src[pos] !== '$') return false
    const display = src[pos + 1] === '$'
    const start = pos + (display ? 2 : 1)
    if (!display && /\s/.test(src[start])) return false
    const end = src.indexOf(display ? '$$' : '$', start)
    if (end <= start || end >= posMax || (!display && (/\s/.test(src[end - 1]) || /\d/.test(src[end + 1])))) return false
    if (!silent) state.push('math', '', 0).content = src.slice(start, end).replace(/^`(.*)`$/, '$1')
    state.pos = end + (display ? 2 : 1)
    return true
  })
  const render = text => '<i class="chat-math">' + md.utils.escapeHtml(formula(text)) + '</i>'
  md.renderer.rules.math = (tokens, i) => render(tokens[i].content)
  const fence = md.renderer.rules.fence
  md.renderer.rules.fence = (tokens, i, ...rest) => /^math$/i.test(tokens[i].info.trim())
    ? '<p>' + render(tokens[i].content) + '</p>' : fence(tokens, i, ...rest)
  md.core.ruler.after('inline', 'tasks', ({ tokens }) => {
    tokens.forEach((token, i) => {
      if (token.type !== 'inline' || tokens[i - 2]?.type !== 'list_item_open') return
      const first = token.children[0]
      if (first?.type !== 'text' || !/^\[[xX ]\]\s/.test(first.content)) return
      token.children.unshift({ type: 'task', checked: first.content[1] !== ' ' })
      first.content = first.content.slice(3)
    })
  })
  md.renderer.rules.task = (tokens, i) => tokens[i].checked
    ? '<span role="img" aria-label="Completed">☑</span>'
    : '<span role="img" aria-label="Incomplete">☐</span>'
}
module.exports = { install, formula }
