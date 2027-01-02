// What all scripts of the page build on: the connection and its messages,
// tabs, commands, and the questions to the person.

/** Puts text into the clipboard, and tells whether that went well. */
export async function copy(text) {
  // Without https, as in a local network, a browser has only the old way.
  if (navigator.clipboard) return navigator.clipboard.writeText(text).then(() => true, () => false)
  const before = document.activeElement
  const field = make('textarea', { value: text, className: 'spoken', readOnly: true })
  document.body.append(field)
  field.focus({ preventScroll: true })
  field.select()
  const went = document.execCommand('copy')
  field.remove()
  before?.focus({ preventScroll: true })
  return went
}

export const $ = id => document.getElementById(id)
export const make = (tag, props = {}, ...children) => {
  const node = Object.assign(document.createElement(tag), props)
  node.append(...children)
  return node
}
export const button = (label, action) => make('button', { type: 'button', textContent: label, onclick: action })
/** Keeps buttons still for a moment, when others stood there before. The second
 *  half of a double click must not answer what nobody has read. */
export function hold(...buttons) {
  for (const b of buttons) {
    b.disabled = true
    clearTimeout(b.held)
    b.held = setTimeout(() => { b.disabled = false }, 500)
  }
}
export const narrow = matchMedia('(max-width: 760px)')

const key = location.hash.slice(1)
const main = $('main')

// Messages

let socket = null
let waitToConnect = 250

export const send = message => {
  if (socket?.readyState === WebSocket.OPEN) socket.send(JSON.stringify(message))
}

const listeners = new Map()

/** Calls `run(head, body)` for each message of this type. Several may listen. */
export function on(t, run) {
  listeners.set(t, [...listeners.get(t) ?? [], run])
}

function hear(head, body) {
  const runs = (listeners.get(head.t) ?? []).map(async run => run(head, body))
  // An error stops only the one that has it.
  for (const run of runs) run.catch(e => reportError(e))
  // The program waits before it sends more.
  if (head.hand) Promise.allSettled(runs).then(() => send({ t: 'got', hand: head.hand }))
}

const connection = (text, state) => {
  $('connection').textContent = text
  $('connection').className = state
}

function stop() {
  const old = socket
  socket = null
  old?.close()
  connection('Not connected', 'bad')
}

export function connect() {
  const mine = socket = new WebSocket(`${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/ws`)
  mine.binaryType = 'arraybuffer'
  mine.onopen = () => {
    mine.send(JSON.stringify({ t: 'key', key }))
    screenChanged()
    hear({ t: 'open' })
  }
  mine.onmessage = e => {
    if (socket !== mine) return
    waitToConnect = 250
    connection('Connected', 'good')
    const data = new Uint8Array(e.data)
    const end = data.indexOf(10)
    hear(JSON.parse(new TextDecoder().decode(data.subarray(0, end))), data.slice(end + 1))
  }
  mine.onclose = () => {
    if (socket !== mine) return
    connection('No connection. Trying again…', 'bad')
    hear({ t: 'closed' })
    setTimeout(() => { if (socket === mine) connect() }, waitToConnect)
    waitToConnect = Math.min(waitToConnect * 2, 5000)
  }
}
addEventListener('hashchange', () => location.reload())

on('taken', () => {
  stop()
  cover('Open in another tab', 'This session is shown there now.',
    button('Use it here', () => { cover(''); connect() }))
})
on('refused', () => {
  stop()
  cover('This address does not fit', 'Open the address that openseat-ade printed when it was started last.')
})

/** Asks for something before all else. Without a title it goes away. */
export function cover(title, text, ...buttons) {
  $('cover').hidden = !title
  if (!title) return
  $('card').replaceChildren(make('h2', { textContent: title }), make('p', { textContent: text }), ...buttons)
  // The first is harmless, and Enter takes it.
  hold(...buttons.slice(1))
  buttons[0]?.focus()
}

// Questions of the program: what the agent wants and may only do after a yes

let asked = []
let answered = [] // one can be on its way again while the person answers it

function ask() {
  const text = asked[0]?.text ?? ''
  if (text && text !== $('wish').textContent) hold($('allow'), $('deny'))
  $('question').hidden = !text
  $('wish').textContent = text
}
const answer = allow => () => {
  const { what } = asked.shift()
  answered.push(what)
  send({ t: 'answer', what, allow })
  ask()
}
$('allow').onclick = answer(true)
$('deny').onclick = answer(false)
on('session', () => {
  asked = []
  answered = []
  ask()
})
on('ask', ({ what, text }) => {
  // Nobody can allow what is not said.
  if (text && !answered.includes(what) && !asked.some(a => a.what === what)) asked.push({ what, text })
  ask()
})

// Tabs, on a narrow screen

export const current = () => main.dataset.tab

export function tab(name) {
  main.dataset.tab = name
  for (const b of $('tabs').children) b.setAttribute('aria-current', b.dataset.tab === name)
  if (name === 'panel') $('mark').hidden = true
  screenChanged()
}
for (const b of $('tabs').children) b.onclick = () => tab(b.dataset.tab)

const typing = new Map()

/** Adds a tab and returns its button. The row of keys types into what
 *  `terminal()` gives while the tab is open; if that is nothing, to the agent. */
export function addTab(name, title, { terminal } = {}) {
  const b = button(title, () => tab(name))
  b.dataset.tab = name
  $('tabs').append(b)
  typing.set(name, terminal)
  return b
}
export const typingInto = () => typing.get(current())?.()

// Commands for the finder

const lists = []

/** `list()` gives `[name, run]` for what can be done now, or false. It is
 *  asked each time. */
export const commands = list => { lists.push(list) }
export const allCommands = () => lists.flatMap(list => list()).filter(Boolean)

// Sizes

export function screenChanged() {
  send({
    t: 'screen',
    width: innerWidth,
    height: innerHeight,
    touch: matchMedia('(pointer: coarse)').matches,
    panel_width: $('view').clientWidth,
    panel_height: $('view').clientHeight,
    visible: !narrow.matches || current() === 'panel',
  })
}

let settle = 0
new ResizeObserver(() => {
  clearTimeout(settle)
  settle = setTimeout(screenChanged, 60)
}).observe($('view'))

/** A bar that is moved with the pointer, or with the keys `by`. `place(event)`
 *  and `now()` give a percentage; `variable` in the style takes it. */
export function movable(bar, { variable, least, most, place, now, by }) {
  const set = percent => {
    document.documentElement.style.setProperty(variable, Math.min(most, Math.max(least, percent)) + '%')
  }
  let moving = false
  const move = yes => () => main.classList.toggle('dragging', moving = yes)
  bar.onpointerdown = e => {
    bar.setPointerCapture(e.pointerId)
    move(true)()
  }
  bar.onpointermove = e => { if (moving) set(place(e)) }
  bar.onpointerup = bar.onpointercancel = move(false)
  bar.onkeydown = e => { if (by[e.key]) set(now() + by[e.key]) }
}
movable($('divider'), {
  variable: '--split', least: 20, most: 75,
  place: e => e.clientX / innerWidth * 100,
  now: () => $('chat').clientWidth / innerWidth * 100,
  by: { ArrowLeft: -2, ArrowRight: 2 },
})
