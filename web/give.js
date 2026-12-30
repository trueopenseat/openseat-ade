// The files that the agent gives, below what it shows.

import { $, button, make, on, send } from '/page.js'

const files = make('div', { id: 'files', hidden: true })
$('view').after(files)

on('files', head => {
  files.hidden = !head.files.length
  // The newest first, where it is seen.
  files.replaceChildren(...head.files.reverse().map(({ id, name }) =>
    button(`Download ${name}`, () => send({ t: 'get', id }))))
  files.scrollLeft = 0
})
on('file', (head, body) => {
  const link = make('a', { href: URL.createObjectURL(new Blob([body])), download: head.name })
  link.click()
  setTimeout(() => URL.revokeObjectURL(link.href), 60000)
})
