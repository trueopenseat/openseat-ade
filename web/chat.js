// The conversation with an agent that has no terminal.

import { $, button, hold, make, on, send } from '/page.js'
import '/marked.js'

const talk = $('talk')
let session = null
let state = null // what the program said last about the work, and when
let entries = new Map() // number → { data, node }

// Text of the agent. Nothing in it may become more than text with a form.

const { marked } = globalThis
const escape = text => text.replace(/[&<>"']/g, c => `&#${c.charCodeAt(0)};`)
const markdown = new marked.Marked({
  renderer: {
    html: ({ text }) => escape(text),
    image: ({ raw }) => escape(raw),
    checkbox: ({ checked }) => checked ? '☑ ' : '☐ ',
  },
})
const tags = new Set(('a,blockquote,br,code,del,em,h1,h2,h3,h4,h5,h6,hr,li,ol,p,pre,strong,' +
  'table,tbody,td,th,thead,tr,ul').split(','))

function webAddress(text) {
  try {
    const url = new URL(text)
    return /^https?:$/.test(url.protocol) && url.href
  } catch { return false }
}

/** Markdown as nodes. The renderer above lets no foreign tag through; this
 *  looks again at what came out, before it stands in the page. */
function formatted(text) {
  const inert = make('template')
  try {
    inert.innerHTML = markdown.parse(text)
  } catch {
    // Nested too deeply for the renderer.
    return make('div', { className: 'user', textContent: text })
  }
  for (const node of inert.content.querySelectorAll('*')) {
    if (!tags.has(node.localName)) {
      node.replaceWith(node.textContent)
      continue
    }
    const href = node.localName === 'a' && webAddress(node.getAttribute('href'))
    const from = node.localName === 'ol' && node.getAttribute('start')
    for (const name of node.getAttributeNames()) node.removeAttribute(name)
    if (from) node.setAttribute('start', from)
    if (node.localName !== 'a') continue
    if (href) Object.assign(node, { href, title: href, target: '_blank', rel: 'noopener noreferrer' })
    else node.replaceWith(...node.childNodes)
  }
  for (const table of inert.content.querySelectorAll('table')) {
    const around = make('div', { className: 'wide' })
    table.replaceWith(around)
    around.append(table)
  }
  return inert.content
}

/** Makes letters visible that cannot be seen or that change the direction. */
const visible = text => text.replace(/[\p{C}\p{Z}\p{Default_Ignorable_Code_Point}\u2800]/gu, c =>
  ' \n\t'.includes(c) ? c : `⟨U+${c.codePointAt(0).toString(16).toUpperCase().padStart(4, '0')}⟩`)

const exactly = text => make('pre', { textContent: visible(text) })
const label = text => make('small', { textContent: visible(text) })

// What the agent does

const states = {
  pending: 'waits', in_progress: 'works', completed: 'done', failed: 'failed', stopped: 'stopped',
}
const wishes = {
  read: 'to read', edit: 'to change a file', delete: 'to delete', move: 'to move a file', search: 'to search',
  execute: 'to run a command', fetch: 'to fetch something', switch_mode: 'to change how it works',
}

/** Only the lines that differ, with a few around them. It says what it leaves out. */
function difference({ path, old, new: now }) {
  const a = old == null ? [] : old.split('\n')
  const b = now.split('\n')
  let start = 0
  while (start < a.length && start < b.length && a[start] === b[start]) start++
  let same = 0
  while (same < a.length - start && same < b.length - start && a.at(-1 - same) === b.at(-1 - same)) same++
  const part = (lines, sign, className) => lines.length
    ? [make('span', { className, textContent: visible(lines.map(l => `${sign} ${l}`).join('\n')) }), '\n'] : []
  const rest = count => count > 0 ? [`… ${count} lines that stay\n`] : []
  const before = Math.max(0, start - 3)
  const end = b.length - same
  return [label(old == null ? `New file ${path}` : path), make('pre', {},
    ...rest(before), ...part(b.slice(before, start), ' ', ''),
    ...part(a.slice(start, a.length - same), '-', 'gone'), ...part(b.slice(start, end), '+', 'new'),
    ...part(b.slice(end, end + 3), ' ', ''), ...rest(b.length - end - 3))]
}

/** Everything that is known about it, whole and as it is. */
function details({ input, places, content }) {
  const words = value => typeof value === 'string' ? value : JSON.stringify(value, null, 2)
  const inputs = input && typeof input === 'object' ? Object.entries(input) : input == null ? [] : [['input', input]]
  return [
    ...inputs.flatMap(([name, value]) => [label(name), exactly(words(value))]),
    ...places.length ? [label('Files'), exactly(places.join('\n'))] : [],
    ...content.flatMap(piece => 'new' in piece ? difference(piece) : [exactly(piece.text)]),
  ]
}

/** A line that opens. What is inside is made only then. */
function folded(className, title, inside, before) {
  const box = make('div')
  const node = make('details', { className }, make('summary', {}, ...title), box)
  const fill = () => { if (node.open) box.replaceChildren(...inside()) }
  node.open = !!before?.open
  fill()
  node.ontoggle = fill
  return node
}

// Each kind of entry makes its node anew; `before` is the one it had.
const draw = {
  user: ({ text }) => make('div', { className: 'user', textContent: text }),
  text: ({ text }) => make('div', { className: 'text' }, formatted(text)),
  note: ({ text }) => make('p', { className: 'note', textContent: text }),
  thought: ({ text }, before) => folded('thought', ['Thoughts'], () => [make('div', { className: 'user', textContent: text })], before),
  plan: ({ steps }) => make('ul', { className: 'plan' }, ...steps.map(step => make('li', {
    textContent: `${{ completed: '✓', in_progress: '▸' }[step.state] ?? '○'} ${step.text}`,
  }))),
  tool: (tool, before) => folded(`tool ${tool.state}`,
    [make('span', { textContent: visible(tool.title || tool.does) }), make('small', { textContent: states[tool.state] ?? tool.state })],
    () => details(tool), before),
  question({ n, tool, options, open, answer }, before) {
    if (!open) {
      const said = answer == null ? 'Not answered' : `You answered “${visible(answer)}”`
      return folded('question', [`${said}: `, make('span', { textContent: visible(tool.title || tool.does) })],
        () => details(tool), before)
    }
    const known = details(tool)
    if (!known.length) known.push(make('p', { textContent: 'The agent does not say what exactly it wants to do.' }))
    const buttons = options.map(option => button(visible(option.name), () => {
      atEnd = true
      // The next question can move to this place.
      hold(...talk.querySelectorAll('.options button'))
      send({ t: 'chat', do: 'answer', question: n, option: option.id })
    }))
    hold(...buttons)
    const box = make('div', { className: 'question open' },
      make('b', { textContent: `The agent asks${wishes[tool.does] ? ` ${wishes[tool.does]}` : ''}` }),
      ...known,
      ...tool.title ? [label('The agent calls it'), make('q', { textContent: visible(tool.title) })] : [],
      make('div', { className: 'options' }, ...buttons))
    box.dataset.n = n
    box.setAttribute('role', 'group')
    box.setAttribute('aria-label', 'Question of the agent')
    return box
  },
}

/** Draws an entry. If that fails, the others and the state still arrive. */
function drawn(data, before) {
  try {
    return draw[data.kind](data, before)
  } catch (e) {
    reportError(e)
    return make('p', { className: 'note', textContent: 'This part cannot be shown.' })
  }
}

/** The first question that waits for the person. */
const waiting = () => [...entries.values()].find(({ data }) => data.kind === 'question' && data.open)?.node

// The end stays in sight, unless the person has gone up. Of a question that
// does not fit, the start comes first.

let atEnd = true
const follow = () => {
  if (!atEnd) return
  const question = waiting()
  if (question?.offsetHeight > talk.clientHeight) question.scrollIntoView()
  else talk.scrollTop = talk.scrollHeight
}
talk.onscroll = () => { atEnd = talk.scrollHeight - talk.scrollTop - talk.clientHeight < 40 }
new ResizeObserver(follow).observe(talk)

const dropped = make('p', { className: 'note', textContent: 'Earlier messages are not shown.' })
const goOn = button('Continue the last conversation', () => send({ t: 'start', resume: true }))

on('chat', (head, body) => {
  if (head.anew) {
    entries = new Map()
    talk.replaceChildren()
    atEnd = true
  }
  for (const [n, { node }] of entries) {
    if (n >= head.first) break
    node.remove()
    entries.delete(n)
  }
  for (const news of JSON.parse(new TextDecoder().decode(body))) {
    const old = entries.get(news.n)
    const data = 'more' in news ? { ...old.data, text: old.data.text + news.more } : news
    const node = drawn(data, old?.node)
    if (old) old.node.replaceWith(node)
    else talk.append(node)
    entries.set(data.n, { data, node })
  }
  if (!head.dropped) dropped.remove()
  else if (talk.firstChild !== dropped) talk.prepend(dropped)
  if (head.last) talk.append(goOn)
  else goOn.remove()
  state = { stage: head.stage, since: performance.now() - head.seconds * 1000 }
  bar()
  follow()
})

// Without a connection nothing can be said, so nothing is taken from the field.
on('closed', () => {
  state = null
  bar()
})

// The line below: what goes on, and how to stop it

const doing = make('span')
const endIt = button('End the agent', () => send({ t: 'stop' }))
const show = button('Show the question', () => waiting()?.scrollIntoView())
$('working').append(doing, show, endIt)
$('halt').onclick = () => send({ t: 'chat', do: 'stop' })

function bar() {
  const chat = !!session?.chat
  const stage = chat && session.state === 'running' && state?.stage
  const word = { starting: 'Starting', working: 'Working', stopping: 'Stopping' }[stage]
  const waits = stage === 'working' && !!waiting()
  const seconds = Math.floor((performance.now() - state?.since) / 1000)
  $('working').hidden = !word
  doing.textContent = waits ? 'The agent waits for your answer' : word ? `${word}, ${seconds} s` : ''
  show.hidden = $('waits').hidden = !waits
  endIt.hidden = !(seconds >= 10 && ['starting', 'stopping'].includes(stage))
  const works = stage === 'working' || stage === 'stopping'
  $('halt').hidden = !works
  $('halt').disabled = stage === 'stopping'
  $('send').hidden = works
  if (chat) $('send').disabled = stage !== 'ready'
}
setInterval(() => { if (!$('working').hidden) bar() }, 1000)

/** Puts the conversation in place of the terminal, or takes it away. */
export function showChat(s) {
  session = s
  talk.hidden = !s.chat
  $('terminal').hidden = s.chat
  $('chat').classList.toggle('talks', s.chat)
  bar()
}

/** True if the agent takes the message now. */
export function sayInChat(text) {
  if (session.state !== 'running' || state?.stage !== 'ready') return false
  send({ t: 'message', text, paste: false })
  // Until the program says so itself.
  state = { stage: 'working', since: performance.now() }
  atEnd = true
  bar()
  return true
}
