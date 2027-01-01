'use strict'
// Runs in the locked frame. Draws items and tells what is visible and selected.

const box = document.getElementById('item')
let current = null
let files = new Map() // what goes along with the current item, by name
let round = 0
let problems = []
let inner = null // what the page of an HTML item says about itself

const make = (name, props = {}, ...children) => {
  const node = Object.assign(document.createElement(name), props)
  node.append(...children)
  return node
}
const utf8 = bytes => new TextDecoder().decode(bytes)

let pdf = null
// Found now, before an item can have a part with such a name.
const pdfParts = new Map(['pdf', 'pdf-worker'].map(id => [id, document.getElementById(id)]))
const loadPdf = () => pdf ??= (async () => {
  const load = id => {
    const url = URL.createObjectURL(new Blob([pdfParts.get(id).textContent], { type: 'text/javascript' }))
    return import(url).finally(() => URL.revokeObjectURL(url))
  }
  globalThis.pdfjsWorker = await load('pdf-worker')
  return load('pdf')
})()

const dark = matchMedia('(prefers-color-scheme: dark)')
const prepare = () => mermaid.initialize({ startOnLoad: false, securityLevel: 'strict', theme: dark.matches ? 'dark' : 'default' })
prepare()
dark.onchange = prepare // for the next diagram
let diagrams = 0

/** HTML as nodes, without all that can run a script. A script would run in this
 *  frame, stay for the items after it, and could speak for the person. */
function harmless(html) {
  const inert = make('template', { innerHTML: html })
  for (const node of inert.content.querySelectorAll('*')) {
    if (/^(script|iframe|frame|object|embed|base|link|meta|set|animate.*)$/i.test(node.localName)) {
      node.remove()
      continue
    }
    for (const attribute of [...node.attributes]) {
      // The browser, too, overlooks such letters in an address.
      const value = attribute.value.replace(/[\0-\x20]/g, '')
      // A name can hide a function of the document.
      if (/^(on.*|name)$/i.test(attribute.name) || /^javascript:/i.test(value)) node.removeAttributeNode(attribute)
    }
  }
  return inert.content
}

const drawers = {
  async md(into, bytes, part, files) {
    into.append(harmless(marked.parse(utf8(bytes))))
    for (const code of into.querySelectorAll('pre > code')) {
      const kind = { 'language-mermaid': 'mermaid', 'language-diff': 'diff' }[code.className]
      if (!kind) continue
      const place = make('div')
      code.parentNode.replaceWith(place)
      await draw(place, { kind, name: kind }, new TextEncoder().encode(code.textContent), files)
    }
    for (const image of into.querySelectorAll('img')) {
      const src = image.getAttribute('src') ?? ''
      let name = src
      try { name = decodeURI(src) } catch {}
      const file = files.get(name) ?? files.get(src)
      if (file) {
        const place = make('div')
        image.replaceWith(place)
        await draw(place, file.part, file.bytes, files)
      } else if (!src.startsWith('data:')) {
        image.replaceWith(make('p', { className: 'problem', textContent: `Not shown: ${name}` }))
        if (/^\w+:\/\//.test(src)) problems.push(`${name}: nothing is loaded from the network`)
      }
    }
    for (const table of into.querySelectorAll('table')) {
      const around = make('div', { className: 'scroll' })
      table.replaceWith(around)
      around.append(table)
    }
  },
  async mermaid(into, bytes) {
    const id = `diagram${++diagrams}`
    try {
      into.innerHTML = (await mermaid.render(id, utf8(bytes))).svg
    } finally {
      document.getElementById(`d${id}`)?.remove()
    }
  },
  diff(into, bytes) {
    let text = utf8(bytes)
    if (!text.trim()) throw Error('it is empty')
    // Without file names the drawer shows nothing at all.
    if (!/^(\+\+\+ |diff --git )/m.test(text)) {
      const lines = text.replace(/\n$/, '').split('\n').filter(l => !l.startsWith('\\'))
      const body = lines.filter(l => !l.startsWith('@@'))
      const hunk = lines.some(l => l.startsWith('@@ -')) ? '' :
        `@@ -1,${body.filter(l => !l.startsWith('+')).length} +1,${body.filter(l => !l.startsWith('-')).length} @@\n`
      text = `--- a/change\n+++ b/change\n${hunk}${lines.join('\n')}\n`
    }
    into.innerHTML = Diff2Html.html(text, { drawFileList: false, outputFormat: 'line-by-line', colorScheme: 'auto' })
    if (!into.querySelector('.d2h-ins, .d2h-del, .d2h-file-wrapper')) throw Error('no change was found in it')
  },
  async pdf(into, bytes) {
    const lib = await loadPdf()
    const doc = await lib.getDocument({ data: bytes.slice(), isEvalSupported: false }).promise
    if (doc.numPages > 50) problems.push(`the PDF has ${doc.numPages} pages, the first 50 are shown`)
    for (let n = 1; n <= Math.min(50, doc.numPages); n++) {
      const page = await doc.getPage(n)
      const width = (into.clientWidth || 600) * Math.min(2, devicePixelRatio || 1)
      const viewport = page.getViewport({ scale: width / page.getViewport({ scale: 1 }).width })
      const canvas = make('canvas', { width: viewport.width, height: viewport.height })
      into.append(canvas)
      await page.render({ canvas, canvasContext: canvas.getContext('2d'), viewport }).promise
      const text = (await page.getTextContent()).items.map(i => i.str).join(' ')
      canvas.setAttribute('role', 'img')
      canvas.setAttribute('aria-label', `Page ${n}: ${text}`)
    }
  },
  csv(into, bytes) {
    const rows = parseCsv(utf8(bytes))
    const table = make('table')
    for (const [n, row] of rows.slice(0, 1001).entries()) {
      table.append(make('tr', {}, ...row.map(text => make(n ? 'td' : 'th', { textContent: text }))))
    }
    into.append(make('div', { className: 'scroll' }, table))
    if (rows.length > 1001) {
      into.prepend(make('p', { textContent: `The first 1000 of ${rows.length - 1} rows.` }))
    }
  },
  async image(into, bytes, part) {
    const url = URL.createObjectURL(new Blob([bytes], { type: part.mime }))
    const image = make('img', { src: url, alt: part.name })
    into.append(image)
    try {
      await image.decode()
    } catch {
      throw Error('it is not a picture that the browser knows')
    } finally {
      URL.revokeObjectURL(url)
    }
  },
  html(into, bytes) {
    const text = utf8(bytes)
    const frame = make('iframe', { title: 'Page' })
    frame.sandbox = 'allow-scripts'
    // This file stands in a page itself, hence the backslash. After the doctype, so that the page keeps its mode.
    const start = text.match(/^\s*<!doctype[^>]*>/i)?.[0].length ?? 0
    const scripts = inPages.map(run => `<script>(${run})()<\/script>`).join('')
    frame.srcdoc = text.slice(0, start) + scripts + text.slice(start)
    into.append(frame)
    return new Promise(done => {
      setTimeout(done, 5000)
      frame.onload = async () => {
        // Of several pages in a text, only the first is heard.
        while (frame === htmlFrame()) {
          const before = asks
          const n = ++question
          await new Promise(heard => {
            // An older answer can still be on its way, as when the page has loaded again.
            reported = answer => answer === n && heard()
            frame.contentWindow.postMessage({ t: 'report', n }, '*')
          })
          // The report comes after all that the page has asked for, so a missing name is known by now.
          if (asks === before) break
        }
        done()
      }
    })
  },
  text(into, bytes) {
    into.append(make('pre', { textContent: utf8(bytes) }))
  },
}

function parseCsv(text) {
  const rows = [[]]
  const cell = /("(?:[^"]|"")*"|[^,\r\n]*)(,|\r?\n|$)/g
  for (let m; (m = cell.exec(text));) {
    const [, value, end] = m
    rows.at(-1).push(value.startsWith('"') ? value.slice(1, -1).replaceAll('""', '"') : value)
    if (cell.lastIndex >= text.length) {
      if (end === ',') rows.at(-1).push('')
      break
    }
    if (end !== ',') rows.push([])
    if (!m[0]) cell.lastIndex++
  }
  return rows.filter(r => r.length > 1 || r[0])
}

async function draw(into, part, bytes, files) {
  try {
    await drawers[part.kind](into, bytes, part, files)
  } catch (e) {
    const why = String(e?.message ?? e).split('\n').slice(0, 4).join(' ')
    problems.push(`${part.name}: ${why}`)
    into.replaceChildren(make('p', { className: 'problem', textContent: `Could not draw ${part.name}: ${why}` }))
  }
}

/** Runs here and in the pages of HTML items, so it may use nothing from outside. */
function reporter() {
  const words = cell => (cell.getAttribute('aria-label') || cell.textContent).trim().replace(/\s+/g, ' ')
  /** The headings above each cell of a row. A cell can reach over several columns and rows. */
  const headings = row => {
    const table = row.closest('table')
    const heads = [] // for each column
    let taken = [] // for each column, the row where a cell from further up ends
    let part = null
    for (const [y, r] of [...table.rows].entries()) {
      // No cell reaches out of its part of the table.
      if (r.parentNode !== part) taken = []
      part = r.parentNode
      // Without a head, only the first row can be one. A later one may be the title of a group.
      const head = table.tHead ? part === table.tHead : !y && [...r.cells].every(cell => cell.localName === 'th')
      const found = []
      let x = 0
      for (const cell of r.cells) {
        while (taken[x] > y) x++
        const above = new Set()
        for (const end = x + cell.colSpan; x < end; x++) {
          taken[x] = y + (cell.rowSpan || Infinity)
          for (const heading of heads[x] ?? []) above.add(heading)
          if (head && r !== row) (heads[x] ??= []).push(cell)
        }
        found.push([...above].map(words).filter(Boolean).join(', '))
      }
      if (r === row) return found
    }
    return []
  }
  /** In which cells of a row the selection stands: the same number can be there twice. */
  const columns = (chosen, row) => {
    const ranges = Array.from({ length: chosen.rangeCount }, (_, n) => chosen.getRangeAt(n))
    const above = headings(row)
    return [...row.cells].flatMap((cell, n) => {
      const holds = ranges.some(range => {
        const inside = document.createRange()
        inside.selectNodeContents(cell)
        if (range.compareBoundaryPoints(Range.START_TO_START, inside) > 0) inside.setStart(range.startContainer, range.startOffset)
        if (range.compareBoundaryPoints(Range.END_TO_END, inside) < 0) inside.setEnd(range.endContainer, range.endOffset)
        return String(inside).trim()
      })
      const place = `cell ${n + 1} of ${row.cells.length}`
      return holds ? [above[n] ? `${above[n]} (${place})` : place] : []
    }).join(', ')
  }
  const read = () => {
    const seen = []
    const all = []
    const blocks = 'h1,h2,h3,h4,h5,h6,p,li,pre,dt,dd,label,button,figcaption,canvas,text,.nodeLabel,.d2h-file-name'
    const names = `${blocks},tr,td,th`
    // A row is read as one line, unless its cells hold more than text.
    const whole = row => row && !row.querySelector(`${blocks},tr`)
    const line = row => {
      const code = row.querySelector('.d2h-code-line-ctn')
      if (code) {
        // A line of a change: its number, its sign, and the code with its spaces.
        const number = row.cells[0].textContent.trim().split(/\s+/).at(-1)
        return `${number} ${code.previousElementSibling?.textContent.trim() || ' '} ${code.textContent.trimEnd()}`
      }
      const cells = [...row.cells].map(words)
      if (row.querySelector('.d2h-info')) return cells.join(' ').trim()
      return cells.some(Boolean) ? cells.join(' | ') : ''
    }
    const nodes = document.querySelectorAll(names)
    for (const node of nodes) {
      const row = node.matches('tr')
      if (row ? !whole(node) : node.querySelector(names) || whole(node.closest('tr'))) continue
      const text = row ? line(node) : (node.getAttribute('aria-label') || node.textContent).trim().replace(/[ \t]+/g, ' ')
      if (!text) continue
      all.push(text)
      const r = node.getBoundingClientRect()
      if (r.height && r.bottom > 0 && r.top < innerHeight && r.right > 0 && r.left < innerWidth) seen.push(text)
    }
    if (!all.length && document.body) {
      const text = document.body.innerText.trim()
      all.push(text)
      seen.push(text)
    }
    const chosen = getSelection()
    const selection = String(chosen ?? '').trim()
    const from = chosen?.anchorNode
    const near = selection && (from?.nodeType === 1 ? from : from?.parentElement)
    const place = near && (near.closest('tr,.d2h-code-line,li,p,pre,h1,h2,h3') ?? near)
    // Cells may stand side by side without a space in the text.
    const around = place ? (place.matches('tr') ? [...place.cells] : [place]).map(node => node.textContent).join(' ').trim().replace(/\s+/g, ' ') : ''
    const row = near && near.closest('table tr')
    return {
      y: Math.round(scrollY),
      // Between `document.open()` and the first text there is no element at all.
      height: document.documentElement?.scrollHeight ?? 0,
      visible: seen.join('\n').slice(0, 20000),
      all: all.join('\n').slice(0, 2000000),
      selection: selection.slice(0, 20000),
      around: around.slice(0, 5000),
      // The rows of a change are a table too, but have no columns.
      column: row && !row.closest('.d2h-wrapper') ? columns(chosen, row).slice(0, 5000) : '',
    }
  }
  let later = 0
  const changed = () => {
    clearTimeout(later)
    later = setTimeout(() => (globalThis.stateChanged ?? (s => parent.postMessage({ t: 'state', ...s }, '*')))(read()), 120)
  }
  const find = e => {
    if (e.key !== 'F1' && !((e.ctrlKey || e.metaKey) && e.shiftKey && !e.altKey && e.key.toLowerCase() === 'p')) return
    e.preventDefault()
    parent.postMessage({ t: 'find' }, '*')
  }
  const report = e => {
    if (e.source === parent && e.data?.t === 'report') parent.postMessage({ t: 'state', answer: e.data.n, ...read() }, '*')
  }
  const listen = () => {
    addEventListener('scroll', changed, true)
    addEventListener('resize', changed)
    addEventListener('load', changed)
    document.addEventListener('selectionchange', changed)
    addEventListener('keydown', find, true)
    addEventListener('message', report)
  }
  listen()
  // `document.open()` takes all of these away, but not an observer. To add one that is there does nothing.
  new MutationObserver(listen).observe(document, { childList: true })
  return read
}

/** Runs in the pages of HTML items. They can load nothing, so they ask for their data here. */
function asker() {
  const waiting = new Map()
  let count = 0
  globalThis.ade = {
    data: name => new Promise((done, fail) => {
      waiting.set(++count, bytes => bytes ? done(bytes) : fail(Error(`${JSON.stringify(String(name))} was not given`)))
      parent.postMessage({ t: 'data', name: String(name), n: count }, '*')
    }),
  }
  // In the same way as the question for a report, so that the page has the data before it reports.
  const answer = e => {
    if (e.source !== parent || e.data?.t !== 'data') return
    waiting.get(e.data.n)?.(e.data.bytes)
    waiting.delete(e.data.n)
  }
  const listen = () => addEventListener('message', answer)
  listen()
  new MutationObserver(listen).observe(document, { childList: true }) // see `reporter`
}

/** Functions that run in the page of an HTML item, before its own scripts. */
const inPages = [asker, reporter]
const read = reporter()
const htmlFrame = () => box.querySelector('iframe')

function tell(own, report = false) {
  if (!current) return
  // For an HTML item, its page knows better.
  const single = current.parts[0].kind === 'html' && inner
  const state = single ? { ...own, ...inner } : { ...own }
  if (!single && inner) {
    state.visible += `\n${inner.visible}`
    state.all += `\n${inner.all}`
    if (!state.selection && inner.selection) Object.assign(state, { selection: inner.selection, around: inner.around, column: inner.column })
  }
  // The whole text can be long; it goes along only when it is asked for.
  if (!report) state.all = ''
  parent.postMessage({ t: 'state', id: current.id, report, problems, ...state }, '*')
}
globalThis.stateChanged = own => tell(own)

let asked = false
let reported = null // the page of an HTML item has answered
let question = 0 // the number of the last question for a report
let asks = 0

/** Messages `t` from the page of an HTML item, and the window that sent them. It can send anything. */
const fromInside = {
  find() { parent.postMessage({ t: 'find' }, '*') },
  state(s) {
    inner = {
      y: Math.max(0, s.y | 0), height: Math.max(0, s.height | 0),
      // As long as our script makes them. The program hangs up at a very long message.
      visible: String(s.visible).slice(0, 20000), all: String(s.all).slice(0, 2000000),
      selection: String(s.selection).slice(0, 20000), around: String(s.around).slice(0, 5000),
      column: String(s.column ?? '').slice(0, 5000),
    }
    // What it tells by itself can be older than our question.
    reported?.(s.answer)
    tell(read(), asked)
    asked = false
  },
  /** Gives a copy, so that the page can ask again. Only what was given as data, never a path. */
  data({ name, n }, page) {
    asks++
    const file = files.get(name)
    const bytes = file?.part.kind === 'data' ? file.bytes.slice().buffer : null
    const problem = `ade.data: ${JSON.stringify(String(name).slice(0, 200))} was not given`
    if (!bytes && problems.length < 10 && !problems.includes(problem)) problems.push(problem)
    page.postMessage({ t: 'data', n, bytes }, '*', bytes ? [bytes] : [])
  },
}

/** Messages `t` from the page of the ADE. */
const fromPage = {
  report() {
    const frame = htmlFrame()
    if (!frame) return tell(read(), true)
    asked = true
    frame.contentWindow.postMessage({ t: 'report' }, '*')
    // A page may have stopped our script.
    setTimeout(() => { if (asked) { asked = false; tell(read(), true) } }, 800)
  },
  async item(m) {
    const mine = ++round
    current = m.head
    problems = []
    inner = null
    files = new Map()
    reported = null
    let at = 0
    const parts = m.head.parts.map(part => ({ part, bytes: m.body.subarray(at, at += part.len) }))
    for (const p of parts.slice(1)) files.set(p.part.name, p)
    const fresh = make('div')
    box.className = parts[0].part.kind === 'html' ? 'page' : ''
    box.replaceChildren(fresh)
    scrollTo(0, 0)
    const found = problems
    await draw(fresh, parts[0].part, parts[0].bytes, files)
    if (mine !== round) return
    parent.postMessage({ t: 'drawn', id: m.head.id, problems: found }, '*')
    tell(read())
  },
}

addEventListener('message', e => {
  const at = [...box.querySelectorAll('iframe')].findIndex(f => f.contentWindow === e.source)
  // Of several pages in a text, the further ones only hear that they have no data.
  const from = e.source === parent ? fromPage : at === 0 ? fromInside : at > 0 ? { data: fromInside.data } : {}
  const t = e.data?.t
  if (Object.hasOwn(from, t)) from[t](e.data, e.source)
})
// Then the parts of the modules are there, too.
addEventListener('DOMContentLoaded', () => parent.postMessage({ t: 'ready' }, '*'))
