// The consoles, in the lower part of the panel.

import { $, addTab, button, commands, current, make, movable, on, send, tab } from '/page.js'
import { makeTerminal } from '/terminal.js'

const opens = make('span', { id: 'opens' })
$('past').before(opens)
const names = make('span', { id: 'names' })
const mode = make('span', { id: 'mode' })
mode.setAttribute('role', 'status')
const interrupt = make('button', { id: 'interrupt', textContent: 'Interrupt' })
const again = make('button', { id: 'again', textContent: 'Start again', hidden: true })
const hide = make('button', { id: 'hide', textContent: '✕' })
hide.setAttribute('aria-label', 'Hide the console')
const screens = make('div', { id: 'screens' })
const edge = make('div', { id: 'edge', tabIndex: 0, hidden: true })
edge.setAttribute('role', 'separator')
edge.setAttribute('aria-orientation', 'horizontal')
edge.setAttribute('aria-label', 'Height of the console')
const dock = make('div', { id: 'dock', hidden: true },
  make('div', { id: 'bar' }, names, mode, interrupt, again, hide), screens)
$('panel').append(edge, dock)

export const consoles = new Map() // name: { terminal, box, mode }
let languages = [] // that can be opened: { name, title }
let open = null
const titleOf = name => languages.find(c => c.name === name)?.title ?? name

const inTab = addTab('console', 'Console', { terminal: () => consoles.get(open)?.terminal })
inTab.hidden = true

function consoleOf(name) {
  let c = consoles.get(name)
  if (!c) {
    const box = make('div')
    screens.append(box)
    dock.hidden = false // it needs a size
    c = { box, mode: 'starting', terminal: makeTerminal(box, name) }
    consoles.set(name, c)
  }
  return c
}

function showConsole(name) {
  open = name
  dock.hidden = edge.hidden = inTab.hidden = !name
  if (!name && current() === 'console') tab('panel')
  for (const [n, c] of consoles) c.box.className = n === name ? 'open' : ''
  if (name) consoles.get(name).terminal.fit()
  drawBar()
}

function drawBar() {
  const c = consoles.get(open)
  opens.replaceChildren(...languages.filter(s => s.name !== open).map(({ name, title }) =>
    button(title, () => openConsole(name))))
  if (!c) return
  names.replaceChildren(...[...consoles.keys()].map(name => {
    const b = button(titleOf(name), () => showConsole(name))
    b.setAttribute('aria-current', name === open)
    return b
  }))
  const lost = c.lost && c.mode !== 'ended'
  mode.textContent = c.mode + (lost ? ', but nothing more appears in the panel' : '')
  interrupt.hidden = c.mode === 'ended'
  interrupt.disabled = c.mode !== 'busy'
  again.hidden = c.mode !== 'ended'
}

/** The person opens a console. */
function openConsole(name) {
  if (!consoles.has(name)) {
    consoleOf(name)
    send({ t: 'console', name, do: 'start' })
  }
  showConsole(name)
  tab('console')
  consoles.get(name).terminal.focus()
}
hide.onclick = () => showConsole(null)
interrupt.onclick = () => {
  send({ t: 'console', name: open, do: 'interrupt' })
  consoles.get(open).terminal.focus()
}
again.onclick = () => {
  consoles.get(open).terminal.reset()
  send({ t: 'console', name: open, do: 'start' })
}

movable(edge, {
  variable: '--dock', least: 12, most: 85,
  place: e => {
    const box = $('panel').getBoundingClientRect()
    return (box.bottom - e.clientY) / box.height * 100
  },
  now: () => dock.clientHeight / $('panel').clientHeight * 100,
  by: { ArrowUp: 4, ArrowDown: -4 },
})

commands(() => [
  ...languages.map(({ name, title }) => [`Open ${title}`, () => openConsole(name)]),
  open && ['Hide the console', () => showConsole(null)],
  consoles.get(open)?.mode === 'busy' && [`Interrupt ${titleOf(open)}`, () => interrupt.onclick()],
  ...[...consoles].filter(([, c]) => c.mode !== 'ended').map(([name]) =>
    [`End ${titleOf(name)}`, () => send({ t: 'console', name, do: 'end' })]),
])

on('session', head => {
  languages = head.consoles
  drawBar()
})
on('output', (head, body) => { if (head.term) consoleOf(head.term).terminal.take(body, head.past) })
on('console', head => {
  const isNew = !consoles.has(head.name) || !open
  const c = consoleOf(head.name)
  c.mode = head.mode
  c.lost = head.lost
  if (head.mode === 'starting' || !c.told) {
    c.told = true
    if (isNew || head.mode === 'starting') showConsole(head.name)
    c.terminal.fit()
    c.terminal.tellSize()
  }
  drawBar()
})
