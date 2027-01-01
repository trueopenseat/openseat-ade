// The agent's side: its terminal or conversation, the message field, its start and end.

import { $, button, commands, cover, narrow, on, send, tab, typingInto } from '/page.js'
import { sayInChat, showChat } from '/chat.js'
import { makeTerminal } from '/terminal.js'

export const terminal = makeTerminal($('terminal'), null)
let session = null
let trying = 0 // the message whose arrival in the terminal is awaited
let full = false // whether the screen was filled when it was sent

const notice = (text, ...buttons) => {
  $('notice').hidden = !text
  $('notice').replaceChildren(text || '', ...buttons)
}

const keys = {
  enter: '\r', esc: '\x1b', tab: '\t', stop: '\x03', up: 'A', down: 'B', right: 'C', left: 'D',
}
for (const button of $('keys').children) {
  button.onclick = () => {
    const d = keys[button.dataset.key]
    const arrow = /^[A-D]$/.test(d)
    const to = typingInto() ?? terminal
    to.type(arrow ? (to.modes.applicationCursorKeysMode ? '\x1bO' : '\x1b[') + d : d)
  }
}

// The typing stays where it is, and the keyboard of a phone open.
$('keys').onmousedown = e => e.preventDefault()

// The message field

const unframed = text => text.replace(/[\s\u2500-\u259f]/g, '')
const bare = text => unframed(text).replace(/[|>❯›]/g, '')
const count = (text, part) => (part ? text.split(part).length - 1 : 0)
const pasted = text => (text.match(/\[Pasted/gi) || []).length
const pause = ms => new Promise(done => setTimeout(done, ms))

/** What stands in the terminal. With `old`, an earlier look, also the rows
 *  that have gone up out of the screen since then. */
function look(old) {
  const buffer = terminal.buffer.active
  const row = (y, end) => buffer.getLine(y)?.translateToString(!end, 0, end) ?? ''
  const cursor = buffer.baseY + buffer.cursorY
  let top = buffer.baseY
  let end = top + terminal.rows
  while (end > top && !row(end - 1).trim()) end--
  // A full screen may not fill a new size yet.
  const height = buffer.type === 'alternate' ? end - top : terminal.rows
  // Only if they are the same as before: an agent that draws everything anew
  // writes old messages there, too. In a terminal that has grown, rows from
  // before the look have come back; they do not count.
  const from = old?.mark?.line ?? -1
  if (from >= 0 && from <= cursor && old.rows.every((text, y) => from + y >= top || text === row(from + y))) top = from
  if (old && top === buffer.baseY) top = Math.max(top, end - old.height)
  const rows = []
  for (let y = top; y < buffer.baseY + terminal.rows; y++) rows.push(row(y))
  const at = Math.max(0, cursor - top)
  const written = buffer.cursorX ? row(cursor, buffer.cursorX) : ''
  return {
    rows,
    height,
    empty: !unframed(written),
    all: bare(rows.join('')),
    near: bare(rows.slice(Math.max(0, at - 8), at + 9).join('')),
    front: unframed(rows.slice(0, at).join('') + written),
  }
}

/** Whether the screen is drawn down to its end. A line of help may be missing. */
const filled = now => now.height > terminal.rows - 4

/** How often `end` stands at the end of `text`, one behind the other. */
function atEnd(text, end) {
  let times = 0
  while (end && text.endsWith(end, text.length - times * end.length)) times++
  return times
}

/** Whether a message has come into the terminal since the look `old`. */
function arrived(text, old) {
  const now = look(old)
  // A full screen that is being drawn anew has its cursor at old messages.
  if (old.full && !filled(now)) return false
  // Surely, if its end, or a sign for pasted text, now stands right before the
  // cursor. A field may show only the last rows of a long message.
  const end = now.front.slice(-99).match(/\[Pasted[^\]]*\]$/i)?.[0] ?? unframed(text).slice(-10)
  // If the field was empty, the same end before it was that of an old message.
  const was = old.empty && !now.empty ? 0 : atEnd(old.front, end)
  if (atEnd(now.front, end) > was) return true
  // Some agents have the cursor elsewhere. Then its beginning has to be there
  // once more than before.
  const probe = bare(text).slice(0, 20)
  return count(now.all, probe) > count(old.all, probe) || pasted(now.all) > pasted(old.all) ||
    count(now.near, probe) > count(old.near, probe)
}

function say(text) {
  if (session?.state !== 'running') return false
  if (session.chat) return sayInChat(text)
  full = filled(look())
  notice('') // This can change the size, and the agent draws everything anew.
  send({ t: 'message', text, paste: terminal.modes.bracketedPasteMode })
  return true
}

/** Sends Enter only when the text really stands in the terminal. Otherwise it
 *  could confirm what the agent has preselected in a question. */
async function confirmTyped(text, old) {
  const mine = ++trying
  // Once is not enough: the cursor may only pass by at an old message.
  for (let i = 0, steady = 0; i < 40 || steady; i++) {
    await pause(25)
    if (mine !== trying) return
    steady = arrived(text, old) ? steady + 1 : 0
    if (steady === 5) {
      send({ t: 'enter' })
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

/** Puts text before what stands in the message field, and goes there. */
export function compose(text) {
  field.value = text + field.value
  tab('chat')
  grow()
  field.focus()
}

commands(() => [
  ['Write a message', () => { tab('chat'); field.focus() }],
  !session?.chat && ['Go to the terminal', () => { tab('chat'); terminal.focus() }],
])

/** What can be done with the agent. They come last in the finder. */
export function agentCommands() {
  const running = session?.state === 'running'
  const agent = session?.agent
  return [
    running && session.intro && ['Tell the agent about the panel', () => say('')],
    running && ['Stop the agent', () => send({ t: 'stop' })],
    agent && !running && ['Start the agent again', () => send({ t: 'start' })],
    agent && !running && session.resume && ['Continue the last conversation', () => send({ t: 'start', resume: true })],
    agent && !running && session.agents.length > 1 && ['Another agent', () => showSession({ ...session, agent: null })],
  ]
}

function showSession(s) {
  session = s
  $('folder').textContent = '\u200e' + s.folder
  $('agent').textContent = s.agent ?? ''
  document.title = `${s.folder.split('/').pop() || '/'} – OpenSeat ADE`
  $('send').disabled = s.state !== 'running'
  showChat(s)
  const others = s.agents.filter(a => a !== s.agent)
  const another = others.length ? [button('Another agent', () => showSession({ ...s, agent: null }))] : []
  if (!s.agent) {
    cover('Which agent?', 'It works in this folder. The choice is remembered.',
      ...s.agents.map(agent => button(`Start ${agent}`, () => { cover(''); send({ t: 'start', agent }) })))
    return
  }
  if (s.trust) {
    // No comes first, because Enter takes it.
    cover('Do you trust this folder?', `Files in ${s.folder} can make ${s.agent} run commands without a question. ` +
      'Say yes only if you know where they come from.',
      button('No', () => {
        cover('')
        notice(`${s.agent} was not started.`, button('Start again', () => showSession(s)), ...another)
      }),
      button(`Yes, start ${s.agent}`, () => { cover(''); send({ t: 'start', trust: true }) }))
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
    notice(why, button('Start again', () => send({ t: 'start' })),
      ...(s.resume ? [button('Continue the last conversation', () => send({ t: 'start', resume: true }))] : []),
      ...another)
  }
}

on('session', showSession)
on('output', (head, body) => { if (!head.term) terminal.take(body, head.past) })
// The program says this before it types, so all that is written until now is older.
on('typed', head => terminal.write('', () => {
  const mark = terminal.registerMarker(-terminal.buffer.active.cursorY)
  confirmTyped(head.text, { ...look(), full, mark }).finally(() => mark?.dispose())
}))
on('open', () => {
  terminal.fit()
  terminal.tellSize()
})
on('closed', () => { $('send').disabled = true })
