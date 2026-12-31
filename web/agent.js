// The agent's side: its terminal or conversation, the message field, its start and end.

import { $, button, commands, cover, narrow, on, send, tab, typingInto } from '/page.js'
import { sayInChat, showChat } from '/chat.js'
import { makeTerminal } from '/terminal.js'

export const terminal = makeTerminal($('terminal'), null)
let session = null
let trying = 0 // the message whose arrival in the terminal is awaited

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
const pause = ms => new Promise(done => setTimeout(done, ms))

let before = null
function say(text) {
  if (session?.state !== 'running') return false
  if (session.chat) return sayInChat(text)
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
on('typed', head => confirmTyped(head.text))
on('open', () => {
  terminal.fit()
  terminal.tellSize()
})
on('closed', () => { $('send').disabled = true })
