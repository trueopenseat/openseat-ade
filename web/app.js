'use strict'
// The page: the agent's terminal, the message field and the panel.

const $ = id => document.getElementById(id)
const key = location.hash.slice(1)
const narrow = matchMedia('(max-width: 760px)')
const main = $('main')

let socket = null
let waitToConnect = 250
let session = null
let item = null // the message that is shown, kept for a frame that is not ready yet
let frameReady = false
let selection = ''
let quiet = 0 // while old output is written, the terminal must not answer it
let trying = 0 // the message whose arrival in the terminal is awaited

const send = message => {
  if (socket?.readyState === WebSocket.OPEN) socket.send(JSON.stringify(message))
}

// The terminal

const terminal = new Terminal({ fontSize: 13, scrollback: 10000, theme: { background: '#14181f' } })
terminal.open($('terminal'))
terminal.onData(d => { if (!quiet) send({ t: 'input', d }) })
terminal.onBinary(d => { if (!quiet) send({ t: 'input', d }) })

function fit() {
  const box = $('terminal')
  const row = box.querySelector('.xterm-screen')
  if (!row || !terminal.cols || !box.clientWidth) return
  const cell = { width: row.offsetWidth / terminal.cols, height: row.offsetHeight / terminal.rows }
  if (!cell.width || !cell.height) return
  const cols = Math.max(20, Math.floor((box.clientWidth - 24) / cell.width))
  const rows = Math.max(5, Math.floor((box.clientHeight - 8) / cell.height))
  if (cols !== terminal.cols || rows !== terminal.rows) terminal.resize(cols, rows)
}
terminal.onResize(({ rows, cols }) => send({ t: 'resize', rows, cols }))

const keys = {
  enter: '\r', esc: '\x1b', tab: '\t', stop: '\x03', up: 'A', down: 'B', right: 'C', left: 'D',
}
for (const button of $('keys').children) {
  button.onclick = () => {
    const d = keys[button.dataset.key]
    const arrow = /^[A-D]$/.test(d)
    send({ t: 'input', d: arrow ? (terminal.modes.applicationCursorKeysMode ? '\x1bO' : '\x1b[') + d : d })
  }
}

// The message field

/** The letters on the screen, without spaces and frames, and those near the cursor. */
function letters() {
  const buffer = terminal.buffer.active
  const rows = []
  for (let y = 0; y < terminal.rows; y++) {
    rows.push(buffer.getLine(buffer.baseY + y)?.translateToString(true) ?? '')
  }
  const bare = lines => lines.join('').replace(/[\s\u2500-\u259f|>❯›]/g, '')
  return { all: bare(rows), near: bare(rows.slice(Math.max(0, buffer.cursorY - 8), buffer.cursorY + 9)) }
}
const count = (text, part) => (part ? text.split(part).length - 1 : 0)
const pasted = text => (text.match(/\[Pasted/gi) || []).length

const notice = (text, ...buttons) => {
  $('notice').hidden = !text
  $('notice').replaceChildren(text || '', ...buttons)
}
const button = (label, action) => {
  const b = document.createElement('button')
  b.type = 'button'
  b.textContent = label
  b.onclick = action
  return b
}
const pause = ms => new Promise(done => setTimeout(done, ms))

let before = null
function say(text) {
  if (session?.state !== 'running') return false
  notice('')
  before = letters()
  send({ t: 'message', text, paste: terminal.modes.bracketedPasteMode })
  return true
}

/** Sends Enter only when the text really stands in the terminal. Otherwise it
 *  could confirm what the agent has preselected in a question. */
async function confirmTyped(text) {
  const mine = ++trying
  const probe = text.replace(/[\s\u2500-\u259f|>❯›]/g, '').slice(0, 20)
  const old = before ?? { all: '', near: '' }
  for (let i = 0; i < 20; i++) {
    await pause(50)
    if (mine !== trying) return
    const now = letters()
    if (count(now.all, probe) > count(old.all, probe) || pasted(now.all) > pasted(old.all) ||
        (count(now.near, probe) > count(old.near, probe))) {
      await pause(100)
      if (mine === trying) send({ t: 'enter' })
      return
    }
  }
  notice('The agent did not take this. Is it asking something?', button('Send Enter', () => {
    notice('')
    send({ t: 'enter' })
  }))
}

const field = $('text')
const grow = () => {
  field.style.height = 'auto'
  field.style.height = field.scrollHeight + 2 + 'px'
}
field.oninput = grow
field.onkeydown = e => {
  if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && !narrow.matches) {
    e.preventDefault()
    $('say').requestSubmit()
  }
}
$('say').onsubmit = e => {
  e.preventDefault()
  if (field.value.trim() && say(field.value)) {
    field.value = ''
    grow()
  }
}

// The panel

function draw() {
  if (!item) return
  $('empty').hidden = true
  $('title').textContent = item.head.title
  $('back').disabled = !item.head.back
  $('forward').disabled = !item.head.forward
  if (frameReady) $('frame').contentWindow.postMessage({ t: 'item', ...item }, '*')
}
$('back').onclick = () => send({ t: 'go', id: item.head.back })
$('forward').onclick = () => send({ t: 'go', id: item.head.forward })

addEventListener('message', e => {
  if (e.source !== $('frame').contentWindow || typeof e.data !== 'object') return
  const m = e.data
  if (m.t === 'ready') {
    frameReady = true
    draw()
  } else if (m.t === 'find') {
    // Only if the person is in the frame. Else a page could take their typing.
    if (document.activeElement === $('frame')) find(true)
  } else if (m.t === 'drawn') {
    send({ t: 'drawn', id: m.id, problems: m.problems.map(String) })
  } else if (m.t === 'state' && m.id === item?.head.id) {
    selection = String(m.selection).trim()
    $('ask').hidden = !selection
    send({ ...m, t: 'state' })
  }
})
$('ask').onmousedown = e => e.preventDefault() // keep the selection
$('ask').onclick = () => {
  const text = selection.replace(/\s+/g, ' ').slice(0, 1000)
  field.value = `About "${text}": ` + field.value
  tab('chat')
  grow()
  field.focus()
}

// One box finds commands, and everything that was shown and given

let past = []
let withCommands = false

function find(commands) {
  withCommands = commands
  $('find').placeholder = commands ? 'Type a command, or the name of something shown' : 'Find by name'
  $('find').value = ''
  listAll()
  send({ t: 'list' })
  if (!$('finder').open) $('finder').showModal()
  $('find').focus()
}
$('past').onclick = () => find(false)
$('commands').onclick = () => find(true)
$('finder').onclick = e => { if (e.target === $('finder')) $('finder').close() }

const isFinderKey = e => e.key === 'F1' ||
  (e.ctrlKey || e.metaKey) && e.shiftKey && !e.altKey && e.key.toLowerCase() === 'p'
// Before the terminal gets it.
addEventListener('keydown', e => {
  if (!isFinderKey(e)) return
  e.preventDefault()
  e.stopPropagation()
  if ($('cover').hidden) find(true)
}, true)

/** What can be done now. The first one is harmless, because Enter takes it. */
function commands() {
  const running = session?.state === 'running'
  const agent = session?.agent
  return [
    ['Write a message', () => { tab('chat'); field.focus() }],
    ['Go to the terminal', () => { tab('chat'); terminal.focus() }],
    ['Go to the panel', () => { tab('panel'); $('frame').focus() }],
    selection && ['Ask about selection', () => $('ask').onclick()],
    item?.head.back && ['Back', () => $('back').onclick()],
    item?.head.forward && ['Forward', () => $('forward').onclick()],
    ['History', () => find(false)],
    running && session.intro && ['Tell the agent about the panel', () => say('')],
    running && ['Stop the agent', () => send({ t: 'stop' })],
    agent && !running && ['Start the agent again', () => send({ t: 'start' })],
    agent && !running && session.resume && ['Continue the last conversation', () => send({ t: 'start', resume: true })],
    agent && !running && session.agents.length > 1 && ['Another agent', () => showSession({ ...session, agent: null })],
  ].filter(Boolean)
}

const when = id => {
  const date = new Date(id / 1000)
  return {
    day: date.toLocaleDateString([], { weekday: 'long', day: 'numeric', month: 'long' }),
    time: date.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }),
  }
}

function listAll() {
  const words = $('find').value.toLowerCase().split(/\s+/).filter(Boolean)
  const fits = name => words.every(w => name.toLowerCase().includes(w))
  const make = (kind, text) => Object.assign(document.createElement(kind), { textContent: text })
  const nodes = []
  let group = null
  // The list also changes by itself; the person must not lose their place.
  const place = document.activeElement?.dataset.key
  const add = (key, heading, name, note, run, ...more) => {
    if (heading !== group) nodes.push(make('h2', group = heading))
    const open = button('', () => { $('finder').close(); run() })
    open.className = 'name'
    open.dataset.key = key
    open.append(make('span', name), make('small', note))
    const row = make('div', '')
    row.className = 'entry'
    row.append(open, ...more)
    nodes.push(row)
    return row
  }
  if (withCommands) {
    for (const [name, run] of commands()) if (fits(name)) add(name, 'Commands', name, '', run)
  }
  for (const e of past) {
    if (!fits(e.title)) continue
    const { day, time } = when(e.id)
    const forget = button('✕', () => { send({ t: 'forget', id: e.id }); $('find').focus() })
    forget.setAttribute('aria-label', `Delete ${e.title}`)
    const row = add(e.id, e.own ? 'This session' : day, e.title, (e.give ? 'File, ' : '') + time, () => {
      send({ t: e.give ? 'get' : 'go', id: e.id })
      if (!e.give) tab('panel')
    }, forget)
    row.classList.toggle('now', e.id === item?.head.id)
  }
  if (!nodes.length) nodes.push(make('p', words.length ? 'No name fits.' : 'What the agent shows and gives is listed here.'))
  $('list').replaceChildren(...nodes)
  $('list').querySelector('.entry')?.classList.add('first')
  if (place) ([...$('list').querySelectorAll('.name')].find(n => n.dataset.key === place) ?? $('find')).focus()
}
$('find').oninput = listAll
$('finder').onkeydown = e => {
  const names = [...$('list').querySelectorAll('.name')]
  if (e.key === 'Enter' && e.target === $('find')) {
    e.preventDefault()
    names[0]?.click()
  }
  const by = { ArrowDown: 1, ArrowUp: -1 }[e.key]
  if (!by) return
  e.preventDefault()
  // The first one is marked already, so that down leads to the second.
  const at = e.target === $('find') ? 0 : names.indexOf(e.target.closest('.name'))
  const to = at + by
  ;(to < 1 ? $('find') : names[Math.min(names.length - 1, to)])?.focus()
}

const answer = allow => () => {
  $('question').hidden = true
  send({ t: 'answer', allow })
}
$('allow').onclick = answer(true)
$('deny').onclick = answer(false)

function screenChanged() {
  send({
    t: 'screen',
    width: innerWidth,
    height: innerHeight,
    touch: matchMedia('(pointer: coarse)').matches,
    panel_width: $('view').clientWidth,
    panel_height: $('view').clientHeight,
    visible: !narrow.matches || main.dataset.tab === 'panel',
  })
}

function tab(name) {
  main.dataset.tab = name
  for (const b of $('tabs').children) b.setAttribute('aria-current', b.dataset.tab === name)
  if (name === 'panel') $('mark').hidden = true
  screenChanged()
}
for (const b of $('tabs').children) b.onclick = () => tab(b.dataset.tab)

const split = percent => {
  document.documentElement.style.setProperty('--split', Math.min(75, Math.max(20, percent)) + '%')
}
$('divider').onpointerdown = e => {
  $('divider').setPointerCapture(e.pointerId)
  main.classList.add('dragging')
}
$('divider').onpointermove = e => {
  if (main.classList.contains('dragging')) split(e.clientX / innerWidth * 100)
}
$('divider').onpointerup = $('divider').onpointercancel = () => main.classList.remove('dragging')
$('divider').onkeydown = e => {
  const by = { ArrowLeft: -2, ArrowRight: 2 }[e.key]
  if (by) split($('chat').clientWidth / innerWidth * 100 + by)
}

let settle = 0
new ResizeObserver(() => {
  clearTimeout(settle)
  settle = setTimeout(() => { fit(); screenChanged() }, 60)
}).observe(main)
new ResizeObserver(() => fit()).observe($('terminal'))

// What the program tells

function cover(title, text, ...buttons) {
  $('cover').hidden = !title
  if (!title) return
  const h = document.createElement('h2')
  h.textContent = title
  const p = document.createElement('p')
  p.textContent = text
  $('card').replaceChildren(h, p, ...buttons)
  buttons[0]?.focus()
}

function showSession(s) {
  session = s
  $('folder').textContent = '\u200e' + s.folder
  $('agent').textContent = s.agent ?? ''
  document.title = `${s.folder.split('/').pop() || '/'} – OpenSeat ADE`
  $('send').disabled = s.state !== 'running'
  if (!s.agent) {
    cover('Which agent?', 'It works in this folder. The choice is remembered.',
      ...s.agents.map(agent => button(agent, () => { cover(''); send({ t: 'start', agent }) })))
    return
  }
  cover('')
  if (s.state === 'running') {
    if (s.intro) {
      notice('This agent does not know the panel yet. Your first message below tells it.',
        button('Tell the agent about the panel', () => say('')))
    } else notice('')
  } else if (s.state === 'ended' || s.trouble) {
    const why = s.trouble ?? (s.exit === null ? 'The agent was stopped.' : `The agent ended with code ${s.exit}.`)
    const others = s.agents.filter(a => a !== s.agent)
    notice(why, button('Start again', () => send({ t: 'start' })),
      ...(s.resume ? [button('Continue the last conversation', () => send({ t: 'start', resume: true }))] : []),
      ...(others.length ? [button('Another agent', () => showSession({ ...s, agent: null }))] : []))
  }
}

function hear(head, body) {
  switch (head.t) {
    case 'session':
      $('question').hidden = true
      return showSession(head)
    case 'output':
      if (head.past) {
        terminal.reset()
        quiet++
        terminal.write(body, () => quiet--)
      } else terminal.write(body)
      return
    case 'typed': return confirmTyped(head.text)
    case 'item': {
      const again = item?.head.id === head.id
      item = { head, body }
      selection = ''
      $('ask').hidden = true
      if ($('finder').open) send({ t: 'list' })
      if (narrow.matches && main.dataset.tab !== 'panel' && !again) $('mark').hidden = false
      return draw()
    }
    case 'history':
      past = head.list
      return listAll()
    case 'near':
      if (item) Object.assign(item.head, { back: head.back, forward: head.forward })
      $('back').disabled = !head.back
      $('forward').disabled = !head.forward
      return
    case 'empty':
      item = null
      selection = ''
      $('empty').hidden = false
      $('title').textContent = ''
      $('ask').hidden = $('back').disabled = $('forward').disabled = true
      return
    case 'ask':
      $('question').hidden = false
      return
    case 'report': return $('frame').contentWindow.postMessage({ t: 'report' }, '*')
    case 'files':
      $('files').hidden = !head.files.length
      if ($('finder').open) send({ t: 'list' })
      return $('files').replaceChildren(...head.files.map(({ id, name }) =>
        button(`Download ${name}`, () => send({ t: 'get', id }))))
    case 'file': {
      const link = document.createElement('a')
      link.href = URL.createObjectURL(new Blob([body]))
      link.download = head.name
      link.click()
      return setTimeout(() => URL.revokeObjectURL(link.href), 60000)
    }
    case 'taken':
      stop()
      return cover('Open in another tab', 'This session is shown there now.',
        button('Use it here', () => { cover(''); connect() }))
    case 'refused':
      stop()
      return cover('This address does not fit', 'Open the address that openseat-ade printed when it was started last.')
  }
}

function stop() {
  const old = socket
  socket = null
  old?.close()
  $('connection').textContent = 'Not connected'
  $('connection').className = 'bad'
}

function connect() {
  const mine = socket = new WebSocket(`ws://${location.host}/ws`)
  mine.binaryType = 'arraybuffer'
  mine.onopen = () => {
    mine.send(JSON.stringify({ t: 'key', key }))
    screenChanged()
    fit()
    send({ t: 'resize', rows: terminal.rows, cols: terminal.cols })
  }
  mine.onmessage = e => {
    if (socket !== mine) return
    waitToConnect = 250
    $('connection').textContent = 'Connected'
    $('connection').className = ''
    const data = new Uint8Array(e.data)
    const end = data.indexOf(10)
    hear(JSON.parse(new TextDecoder().decode(data.subarray(0, end))), data.slice(end + 1))
  }
  mine.onclose = () => {
    if (socket !== mine) return
    $('connection').textContent = 'No connection. Trying again…'
    $('connection').className = 'bad'
    $('send').disabled = true
    setTimeout(() => { if (socket === mine) connect() }, waitToConnect)
    waitToConnect = Math.min(waitToConnect * 2, 5000)
  }
}

addEventListener('hashchange', () => location.reload())
tab('chat')
fit()
connect()
