// A terminal that shows a program on the other side.

import { copy, make, send } from '/page.js'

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
  copies(t, box)
  scrollsByFinger(t, box)
  return t
}

/** What the person selects is copied. An agent that takes the mouse selects by
 *  itself and hands the text over (OSC 52). */
function copies(t, box) {
  const told = make('span', { className: 'copied', textContent: 'Copied', hidden: true })
  told.setAttribute('role', 'status')
  box.append(told)
  let hide
  const take = async text => {
    if (!text || !await copy(text)) return
    told.hidden = false
    clearTimeout(hide)
    hide = setTimeout(() => { told.hidden = true }, 1200)
  }
  let pressed = false
  box.addEventListener('mousedown', () => { pressed = true }, true)
  // The button can come up outside. The terminal hears it first.
  addEventListener('mouseup', () => {
    if (pressed) setTimeout(() => take(t.getSelection()))
    pressed = false
  })
  t.parser.registerOscHandler(52, data => {
    const text = data.slice(data.indexOf(';') + 1)
    // Only right after the person did something here, so that no output fills
    // the clipboard by itself. What is in it is never told.
    if (t.quiet || !navigator.userActivation?.isActive || text === '?') return true
    try { take(new TextDecoder().decode(Uint8Array.from(atob(text), c => c.charCodeAt(0)))) } catch { /* not base64 */ }
    return true
  })
}

/** The terminal does not scroll by a finger. An agent that has the whole screen
 *  or the mouse scrolls by itself, and hears of it through the wheel. */
function scrollsByFinger(t, box) {
  let last = null // where the finger was at the last row
  box.addEventListener('touchstart', e => { last = e.touches.length === 1 ? e.touches[0].clientY : null }, { passive: true })
  box.addEventListener('touchmove', e => {
    if (last === null) return
    e.preventDefault()
    const { clientX, clientY } = e.touches[0]
    const screen = box.querySelector('.xterm-screen')
    const row = screen.offsetHeight / t.rows
    const own = t.buffer.active.type === 'normal' && t.modes.mouseTrackingMode === 'none'
    for (; Math.abs(clientY - last) >= row; last += Math.sign(clientY - last) * row) {
      const deltaY = Math.sign(last - clientY)
      if (own) t.scrollLines(deltaY)
      else screen.dispatchEvent(new WheelEvent('wheel', {
        deltaY, deltaMode: WheelEvent.DOM_DELTA_LINE, clientX, clientY, bubbles: true, cancelable: true,
      }))
    }
  }, { passive: false })
}
