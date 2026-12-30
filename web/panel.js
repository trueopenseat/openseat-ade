// The panel: the current item in its locked frame, or the view of a module.

import { $, commands, current, make, narrow, on, send, tab } from '/page.js'
import { compose } from '/agent.js'

let item = null // the message that is shown, kept for a frame that is not ready yet
let frameReady = false
let selection = ''

const views = new Map()
let view = null // covers the item

/** Adds something that can stand in place of the items. The program brings it
 *  on top, with `show_view`. */
export function addView(name, title, node) {
  const box = make('div', { className: 'view', hidden: true, tabIndex: -1 }, node)
  $('view').append(box)
  views.set(name, { title, box })
}

/** The number of the current item. */
export const currentItem = () => item?.head.id

// Messages with the locked frame

const heard = new Map()

/** Calls `run(message)` for messages `t` of the frame. What is shown there can
 *  send anything, so trust none of it. */
export const onFrame = (t, run) => { heard.set(t, run) }
export const toFrame = message => $('frame').contentWindow.postMessage(message, '*')

addEventListener('message', e => {
  if (e.source !== $('frame').contentWindow || typeof e.data !== 'object') return
  heard.get(e.data?.t)?.(e.data)
})

function draw() {
  if (frameReady && item) toFrame({ t: 'item', ...item })
}

/** The row above: for the view on top, or else for the item. */
function bar() {
  for (const v of views.values()) v.box.hidden = v !== view
  $('empty').hidden = !!item
  $('title').textContent = view?.title ?? item?.head.title ?? ''
  // From a view, back leads to the item below it.
  $('back').disabled = !(view ? item : item?.head.back)
  $('forward').disabled = !!view || !item?.head.forward
  $('ask').hidden = !!view || !selection
}
$('back').onclick = () => send({ t: 'go', id: view ? item.head.id : item.head.back })
$('forward').onclick = () => send({ t: 'go', id: item.head.forward })

const mark = () => { if (narrow.matches && current() !== 'panel') $('mark').hidden = false }

onFrame('ready', () => {
  frameReady = true
  draw()
})
onFrame('drawn', m => send({ t: 'drawn', id: m.id, problems: m.problems.map(String) }))
onFrame('state', m => {
  if (m.id !== item?.head.id) return
  selection = String(m.selection).trim()
  bar()
  send({ ...m, t: 'state' })
})

// Only now, because the frame says once that it is ready.
$('frame').src = '/frame'

on('report', () => toFrame({ t: 'report' }))
on('item', (head, body) => {
  const again = item?.head.id === head.id
  item = { head, body }
  selection = ''
  if (!again) mark()
  bar()
  draw()
})
on('near', head => {
  if (item) Object.assign(item.head, { back: head.back, forward: head.forward })
  bar()
})
on('empty', () => {
  item = null
  selection = ''
  bar()
})
on('top', head => {
  const next = views.get(head.view) ?? null
  if (next && next !== view) mark()
  view = next
  bar()
})

$('ask').onmousedown = e => e.preventDefault() // keep the selection
$('ask').onclick = () => compose(`About "${selection.replace(/\s+/g, ' ').slice(0, 1000)}": `)

commands(() => [
  ['Go to the panel', () => {
    tab('panel')
    ;(view?.box ?? $('frame')).focus()
  }],
  !$('ask').hidden && ['Ask about selection', () => $('ask').onclick()],
  !$('back').disabled && ['Back', () => $('back').onclick()],
  !$('forward').disabled && ['Forward', () => $('forward').onclick()],
])
