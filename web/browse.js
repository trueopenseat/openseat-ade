// The browser that the person and the agent share: pictures of its page in the
// panel, and what the person clicks and types there.

import { $, button, commands, make, narrow, on, send, tab } from '/page.js'
import { addView } from '/panel.js'

const say = (what, more) => send({ t: 'browse', do: what, ...more })

const address = make('input', { id: 'address', type: 'text', autocomplete: 'off', spellcheck: false })
address.setAttribute('aria-label', 'Address')
address.inputMode = 'url'
const bar = make('form', { id: 'browse-bar' }, button('Back', () => say('back')), address,
  button('Close', () => say('close')))

const web = make('canvas', { id: 'web', tabIndex: 0, width: 0, height: 0 })
web.setAttribute('role', 'application')
web.setAttribute('aria-label', 'Page in the browser')

const question = make('form', { id: 'web-question', hidden: true })
question.setAttribute('role', 'alert')
const notice = make('small', { id: 'web-notice', hidden: true })
notice.setAttribute('role', 'status')
/** Says something until the person goes on. */
const note = (text = '') => {
  notice.textContent = text
  notice.hidden = !text
}
const room = make('div', { id: 'web-room' }, web, notice)
const list = make('div', { id: 'web-list', hidden: true })

// On a phone nothing else brings up the keyboard.
const text = make('input', { id: 'web-text', type: 'text', placeholder: 'Type into the page', autocomplete: 'off' })
text.setAttribute('aria-label', 'Type into the page')
const enter = make('button', { textContent: 'Enter' })
const erase = button('⌫', () => press('Backspace', 8))
erase.setAttribute('aria-label', 'Delete a letter')
const typing = make('form', { id: 'web-typing' }, text, erase, enter)

addView('browse', 'Browser', make('div', { id: 'browse' }, bar, question, room, list, typing,
  make('small', { id: 'web-hint', textContent: 'The agent can read what you type here.' })))

const again = button('Browser', () => say('show'))
again.id = 'browser'
again.hidden = true
$('past').before(again)

// What the program tells

let open = false
let onTop = false
let asked = '' // what is asked now, so that a half-written answer stays
let listed = 'null' // the same for the list
const drawAgain = () => { again.hidden = !open || onTop }

on('top', head => {
  onTop = head.view === 'browse'
  drawAgain()
})
on('browse', head => {
  open = head.open
  drawAgain()
  if (document.activeElement !== address) address.value = head.url === 'about:blank' ? '' : head.url ?? ''

  ask(head)

  // A page can lie about its field, and then ask here for a password or a file.
  const known = head.list?.choices || Object.hasOwn(fields, head.list?.type)
  const opened = known ? head.list : null
  const now = JSON.stringify(opened)
  if (now === listed) return
  listed = now
  list.hidden = !opened
  if (!opened) return list.replaceChildren()
  const cancel = button('Cancel', () => say('choose', { at: null }))
  if (!opened.choices) list.replaceChildren(fieldFor(opened, cancel))
  else list.replaceChildren(...opened.choices.map((name, at) => {
    const b = button(name || '–', () => say('choose', { at }))
    b.disabled = opened.off[at]
    b.setAttribute('aria-current', at === opened.at)
    return b
  }), cancel)
  ;(list.querySelector('[aria-current=true], input') ?? cancel).focus()
})

const fields = { date: 'Date', time: 'Time', month: 'Month', week: 'Week', 'datetime-local': 'Date and time', color: 'Color' }

/** A field like the one in the page, with the chooser of the person's browser. */
function fieldFor({ type, value, min, max, step }, cancel) {
  const field = make('input', { type, min, max, step, value })
  const form = make('form', {}, make('label', {}, fields[type], field), make('button', { textContent: 'Set' }), cancel)
  form.onsubmit = e => { e.preventDefault(); say('choose', { text: field.value }) }
  return form
}

/** What the page asks, or that it has crashed. */
function ask({ question: asks, crashed, url, upload }) {
  const now = JSON.stringify([asks, crashed && url, upload])
  if (now === asked) return
  asked = now
  question.hidden = !asks && !crashed && !upload
  question.classList.toggle('stops', !!asks || !!crashed)
  if (crashed) {
    question.onsubmit = e => { e.preventDefault(); say('go', { url }) }
    question.replaceChildren(make('span', { textContent: 'The page has crashed.' }),
      make('button', { textContent: 'Open it again' }))
  } else if (asks) {
    const field = make('input', { type: 'text', value: asks.suggestion ?? '', autocomplete: 'off' })
    field.setAttribute('aria-label', 'Answer')
    question.onsubmit = e => { e.preventDefault(); say('answer', { yes: true, text: field.value }) }
    question.replaceChildren(make('span', { textContent: `The page asks: ${asks.text}` }),
      ...asks.suggestion == null ? [] : [field],
      make('button', { textContent: asks.choice ? 'Yes' : 'OK' }),
      ...asks.choice ? [button('No', () => say('answer', { yes: false }))] : [])
  } else if (upload) {
    const answer = files => say('files', { start: upload.start, number: upload.number, files })
    const chosen = make('input', { type: 'file', multiple: upload.many, hidden: true })
    chosen.onchange = async () => {
      const files = [...chosen.files]
      chosen.value = ''
      if (files.reduce((sum, f) => sum + f.size, 0) > 10e6) return note('A page can get at most 10 MB.')
      note()
      try { answer(await Promise.all(files.map(async f => ({ name: f.name, data: await base64(f) })))) } catch { note('The file could not be read.') }
    }
    question.replaceChildren(make('span', { textContent: upload.many ? 'The page asks for files.' : 'The page asks for a file.' }),
      chosen, button(upload.many ? 'Choose files' : 'Choose a file', () => chosen.click()), button('No', () => answer([])))
  } else question.replaceChildren()
}

const base64 = file => new Promise((done, fail) => {
  const reader = new FileReader()
  // Before the comma stands what kind of file it is.
  reader.onload = () => done(reader.result.slice(reader.result.indexOf(',') + 1))
  reader.onerror = () => fail(reader.error)
  reader.readAsDataURL(file)
})

on('browse-refused', () => note('Only http and https addresses can be opened, such as example.com.'))
on('browse-lost', ({ folder }) => note(folder ? 'The page asks for a whole folder. That does not work here.' : 'The file did not reach the page.'))
on('browse-copied', async ({ text, cut }) => {
  if (text) {
    try { await navigator.clipboard.writeText(text) } catch { return note('Your browser did not let the page copy this.') }
    note('Copied.')
  } else note('Nothing is selected in the page.')
  // Only what is in the clipboard may leave the page.
  if (cut) press('x', 88, '', 2)
})
address.oninput = () => note()

let size = { width: 1, height: 1 } // of the page, in its own pixels
on('browse-picture', async (head, body) => {
  const picture = await createImageBitmap(new Blob([body], { type: 'image/jpeg' }))
  size = head
  web.width = picture.width
  web.height = picture.height
  web.style.width = `${head.width}px`
  web.getContext('2d').drawImage(picture, 0, 0)
  picture.close()
})

// The page is as large as its room. Without room, no pictures come.
function tellRoom() {
  const seen = !document.hidden
  say('size', {
    width: seen ? room.clientWidth : 0,
    height: seen ? room.clientHeight : 0,
    ratio: devicePixelRatio,
  })
}
let settle = 0
new ResizeObserver(() => {
  clearTimeout(settle)
  settle = setTimeout(tellRoom, 60)
}).observe(room)
document.addEventListener('visibilitychange', tellRoom)
on('open', tellRoom)

// What the person does

bar.onsubmit = e => {
  e.preventDefault()
  note()
  say('go', { url: address.value })
  web.focus()
}
typing.onsubmit = e => {
  e.preventDefault()
  if (text.value) say('text', { text: text.value })
  else press('Enter', 13, '\r')
  text.value = ''
  text.oninput()
}
text.oninput = () => { enter.textContent = text.value ? 'Type' : 'Enter' }

function press(key, number, letters = '', modifiers = 0) {
  for (const down of [true, false]) say('key', { down, key, code: key, number, text: letters, modifiers })
}

const modifiers = e => e.altKey + 2 * e.ctrlKey + 4 * e.metaKey + 8 * e.shiftKey
const place = e => {
  const box = web.getBoundingClientRect()
  return { x: (e.clientX - box.x) / box.width * size.width, y: (e.clientY - box.y) / box.height * size.height }
}
const mouse = (how, e, clicks) => say('mouse', {
  how, ...place(e), clicks, modifiers: modifiers(e), buttons: e.buttons,
  button: ['left', 'middle', 'right'][e.button] ?? 'none',
})

let finger = null // where it touched, and whether it scrolls
let last = { at: 0, clicks: 0 }

/** Two quick clicks at one place are a double one. */
function clicksOf(e) {
  const near = Math.hypot(e.clientX - last.x, e.clientY - last.y) < 5 && e.timeStamp - last.at < 500
  last = { x: e.clientX, y: e.clientY, at: e.timeStamp, clicks: near ? last.clicks % 3 + 1 : 1 }
  return last.clicks
}
web.onpointerdown = e => {
  e.preventDefault()
  note()
  web.focus({ preventScroll: true })
  web.setPointerCapture(e.pointerId)
  if (e.pointerType === 'touch') finger = { x: e.clientX, y: e.clientY, from: place(e), scrolls: false }
  else mouse('Pressed', e, clicksOf(e))
}
web.onpointerup = e => {
  if (e.pointerType !== 'touch') return mouse('Released', e, last.clicks)
  if (finger && !finger.scrolls) {
    mouse('Moved', e, 0)
    const clicks = clicksOf(e)
    mouse('Pressed', e, clicks)
    mouse('Released', e, clicks)
  }
  finger = null
}
web.onpointercancel = () => { finger = null }

let moved = null
web.onpointermove = e => {
  // One for each picture on the screen is enough.
  if (!moved) requestAnimationFrame(() => {
    const e = moved
    moved = null
    if (e.pointerType !== 'touch') return say('mouse', {
      how: 'Moved', ...place(e), clicks: 0, modifiers: modifiers(e), buttons: e.buttons,
      button: e.buttons & 1 ? 'left' : 'none',
    })
    if (!finger) return
    const [dx, dy] = [finger.x - e.clientX, finger.y - e.clientY]
    if (!finger.scrolls && Math.hypot(dx, dy) < 8) return
    Object.assign(finger, { x: e.clientX, y: e.clientY, scrolls: true })
    say('wheel', { ...finger.from, dx, dy })
  })
  moved = e
}
web.addEventListener('wheel', e => {
  e.preventDefault()
  const lines = e.deltaMode ? 30 : 1
  say('wheel', { ...place(e), dx: e.deltaX * lines, dy: e.deltaY * lines })
}, { passive: false })
web.oncontextmenu = e => e.preventDefault()

const key = down => e => {
  // These are for this page: the finder, and what is pasted.
  const own = e.key === 'F1' || (e.ctrlKey || e.metaKey) && (e.key.toLowerCase() === 'v' || e.shiftKey && e.key.toLowerCase() === 'p')
  if (own || e.isComposing) return
  e.preventDefault()
  // AltGr makes letters, and counts as Ctrl and Alt on some systems.
  const letters = e.key.length === 1 && (e.getModifierState('AltGraph') || !e.ctrlKey && !e.metaKey && !e.altKey)
  if (!letters && !e.altKey && !e.shiftKey && /^[cx]$/i.test(e.key)) {
    const cut = e.key.toLowerCase() === 'x'
    if (down && !e.repeat) say('copy', { cut })
    // This key follows when the text is safe.
    if (cut) return
  }
  say('key', {
    down, key: e.key, code: e.code, number: e.keyCode,
    text: letters ? e.key : e.key === 'Enter' ? '\r' : '',
    modifiers: letters ? 8 * e.shiftKey : modifiers(e),
  })
}
web.onkeydown = key(true)
web.onkeyup = key(false)
// Firefox tells the page of it, and not the canvas.
document.addEventListener('paste', e => {
  if (document.activeElement !== web) return
  e.preventDefault()
  const pasted = e.clipboardData.getData('text/plain')
  if (pasted) say('text', { text: pasted })
})

commands(() => open && [
  ['Go to the browser', () => {
    say('show')
    if (narrow.matches) tab('panel')
    web.focus()
  }],
  ['Copy what is selected in the browser', () => say('copy', { cut: false })],
  ['Close the browser', () => say('close')],
])
