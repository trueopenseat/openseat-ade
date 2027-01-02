// A terminal that shows a program on the other side.

import { send } from '/page.js'

/** `name` is null for the agent. */
export function makeTerminal(box, name) {
  // The terminal's own way opens an empty tab and sends it on afterwards, and
  // some browsers leave it empty. A link can say another address than it opens,
  // so the pointer shows the true one. Only http and https get here.
  const linkHandler = {
    activate: (_, to) => window.open(to, '_blank', 'noopener,noreferrer'),
    hover: (_, to) => { t.element.title = to },
    leave: () => t.element.removeAttribute('title'),
  }
  const t = new Terminal({ fontSize: 13, scrollback: 10000, theme: { background: '#14181f' }, linkHandler })
  const term = name ? { term: name } : {}
  t.open(box)
  t.quiet = 0 // while old output is written, the terminal must not answer it
  t.type = d => send({ t: 'input', ...term, d })
  t.onData(d => { if (!t.quiet) t.type(d) })
  t.onBinary(d => { if (!t.quiet) t.type(d) })
  t.onResize(() => t.tellSize())
  t.fit = () => {
    const row = box.querySelector('.xterm-screen')
    if (!row || !t.cols || !box.clientWidth) return
    const cell = { width: row.offsetWidth / t.cols, height: row.offsetHeight / t.rows }
    if (!cell.width || !cell.height) return
    const cols = Math.max(20, Math.floor((box.clientWidth - 24) / cell.width))
    const rows = Math.max(2, Math.floor((box.clientHeight - 8) / cell.height))
    if (cols !== t.cols || rows !== t.rows) t.resize(cols, rows)
  }
  t.tellSize = () => send({ t: 'resize', ...term, rows: t.rows, cols: t.cols })
  t.take = (body, past) => {
    if (!past) return t.write(body)
    t.reset()
    t.quiet++
    t.write(body, () => t.quiet--)
  }
  new ResizeObserver(() => t.fit()).observe(box)
  return t
}
