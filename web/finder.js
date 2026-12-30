// One box finds commands, and everything that was shown and given.

import { $, allCommands, button, make, on, send, tab } from '/page.js'
import { currentItem, onFrame } from '/panel.js'

let past = []
let withCommands = false
let sure = null // the entry that is deleted when its button is pressed once more
let asked = 0 // when that question came

export function find(commands) {
  withCommands = commands
  sure = null
  $('find').placeholder = commands ? 'Type a command, or the name of something shown' : 'Find by name'
  $('find').value = ''
  listAll()
  send({ t: 'list' })
  if (!$('finder').open) $('finder').showModal()
  $('find').focus()
}
$('past').onclick = () => find(false)
$('commands').onclick = () => find(true)
$('close').onclick = () => $('finder').close()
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
// Only if the person is in the frame. Else a page could take their typing.
onFrame('find', () => { if (document.activeElement === $('frame')) find(true) })

const when = id => {
  const date = new Date(id / 1000)
  return {
    day: date.toLocaleDateString([], { weekday: 'long', day: 'numeric', month: 'long' }),
    time: date.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }),
  }
}

/** The first command is harmless, because Enter takes it. */
export function listAll() {
  const words = $('find').value.toLowerCase().split(/\s+/).filter(Boolean)
  const fits = name => words.every(w => name.toLowerCase().includes(w))
  const nodes = []
  let group = null
  // The list also changes by itself; the person must not lose their place.
  const place = document.activeElement?.dataset.key
  const add = (key, heading, name, note, run, ...more) => {
    if (heading !== group) nodes.push(make('h2', { textContent: group = heading }))
    const open = button('', () => { $('finder').close(); run() })
    open.className = 'name'
    open.dataset.key = key
    open.append(make('span', { textContent: name }), make('small', { textContent: note }))
    const row = make('div', { className: 'entry' }, open, ...more)
    nodes.push(row)
    return row
  }
  if (withCommands) {
    for (const [name, run] of allCommands()) if (fits(name)) add(name, 'Commands', name, '', run)
  }
  for (const e of past) {
    if (!fits(e.title)) continue
    const { day, time } = when(e.id)
    const asks = sure === e.id
    const forget = button(asks ? 'Delete?' : '✕', click => {
      // A double click is one slip of the finger. Not every browser counts the
      // taps of a finger, so the time decides, too. Keys have no detail.
      if (click.detail > 1 || asks && click.detail && click.timeStamp - asked < 500) return
      sure = asks ? null : e.id
      if (!asks) {
        asked = performance.now()
        return listAll()
      }
      send({ t: 'forget', id: e.id })
      $('find').focus()
    })
    forget.className = asks ? 'sure' : ''
    forget.dataset.key = `delete ${e.id}`
    forget.setAttribute('aria-label', `Delete${asks ? '?' : ''} ${e.title}`)
    const row = add(e.id, e.own ? 'This session' : day, e.title, (e.give ? 'File, ' : '') + time, () => {
      send({ t: e.give ? 'get' : 'go', id: e.id })
      if (!e.give) tab('panel')
    }, forget)
    row.classList.toggle('now', e.id === currentItem())
  }
  if (!nodes.length) {
    nodes.push(make('p', { textContent: words.length ? 'No name fits.' : 'What the agent shows and gives is listed here.' }))
  }
  $('list').replaceChildren(...nodes)
  $('list').querySelector('.entry')?.classList.add('first')
  if (place) ([...$('list').querySelectorAll('button')].find(n => n.dataset.key === place) ?? $('find')).focus()
}
$('find').oninput = () => {
  sure = null
  listAll()
}
$('finder').onkeydown = e => {
  const names = [...$('list').querySelectorAll('.name')]
  if (e.key === 'Enter' && e.target === $('find')) {
    e.preventDefault()
    names[0]?.click()
  }
  // A key that is held down says no second time yes.
  if (e.key === 'Enter' && e.repeat) e.preventDefault()
  const by = { ArrowDown: 1, ArrowUp: -1 }[e.key]
  if (!by) return
  e.preventDefault()
  // The first one is marked already, so that down leads to the second.
  const at = e.target === $('find') ? 0 : names.indexOf(e.target.closest('.name'))
  const to = at + by
  ;(to < 1 ? $('find') : names[Math.min(names.length - 1, to)])?.focus()
}

on('history', head => {
  past = head.list
  listAll()
})
for (const t of ['item', 'files']) on(t, () => { if ($('finder').open) send({ t: 'list' }) })
