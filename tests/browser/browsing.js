'use strict'
// What the tests of the browser share: pages of our own, and sessions that show them.
const assert = require('node:assert/strict')
const fs = require('node:fs')
const http = require('node:http')
const path = require('node:path')
const { chromium } = require('playwright')
const { end, start, stop } = require('./harness.js')

const own = process.env.BROWSER ?? chromium.executablePath()
const config = `[browser]\ncommand = ["${own}"]\n`

const site = {}
/** Serves the pages. `also(q, r)` may answer instead. */
async function serve(pages, also = () => false) {
  const server = http.createServer((q, r) => {
    if (also(q, r)) return
    const { pathname } = new URL(q.url, 'http://x')
    r.writeHead(pages[pathname] ? 200 : 404, { 'content-type': 'text/html' }).end(pages[pathname])
  })
  await new Promise(done => server.listen(0, '127.0.0.1', done))
  site.url = `127.0.0.1:${server.address().port}`
  site.close = async () => {
    await stop()
    server.close()
    server.closeAllConnections()
  }
}

/** Waits until `what()` gives something. */
async function until(what, name, time = 20000) {
  for (const end = Date.now() + time; Date.now() < end;) {
    const found = await what()
    if (found) return found
    await new Promise(done => setTimeout(done, 50))
  }
  throw Error(`it did not happen: ${name}`)
}

/** The processes of the browser of this session, by its folder. */
const folderOf = async s => path.dirname((await s.agent('command -v ade')).out.trim())
function processes(folder) {
  const all = fs.readdirSync('/proc').filter(p => /^\d+$/.test(p))
  return all.filter(p => {
    try {
      return fs.readFileSync(`/proc/${p}/cmdline`, 'utf8').includes(`${folder}/browser-`) &&
        !/\) [ZX] /.test(fs.readFileSync(`/proc/${p}/stat`, 'utf8'))
    } catch { return false }
  })
}

const allow = s => s.page.locator('#allow').click()

/** A session whose commands may take longer than the harness waits for the terminal. */
async function session(options) {
  const s = await start({ config, ...options })
  await s.sees('>')
  let runs = 0
  s.agent = async command => {
    const file = path.join(s.home, `run${++runs}`)
    // The page looks for the first letters in the terminal, so no two are alike.
    await s.say(`!: ${runs}; (${command}) > ${file} 2>&1; echo $? > ${file}.tmp; mv ${file}.tmp ${file}.code`)
    await until(() => fs.existsSync(`${file}.code`), command, 50000)
    return { out: fs.readFileSync(file, 'utf8'), code: +fs.readFileSync(`${file}.code`, 'utf8') }
  }
  return s
}

/** A session whose browser shows a page. */
async function browsing(page, options) {
  const s = await session(options)
  const opened = s.agent(`ade browse ${site.url}${page}`)
  await allow(s)
  s.first = await opened
  assert.equal(s.first.code, 0, s.first.out)
  return s
}

/** The page of the browser as the picture shows it. */
const picture = s => s.page.evaluate(() => {
  const web = document.getElementById('web')
  return web.width && [...web.getContext('2d').getImageData(web.width / 2, web.height / 2, 1, 1).data].join()
})
const drawn = s => until(() => picture(s), 'a picture')

/** The person clicks at a place of the picture. */
const at = async (s, x, y) => {
  const box = await s.page.locator('#web').boundingBox()
  return [box.x + x, box.y + y]
}

/** Repeats a command until the agent may use the browser again. */
async function agent(s, command) {
  let answer
  await until(async () => {
    answer = await s.agent(command)
    return !answer.out.includes('the user is using the browser')
  }, 'the agent may go on')
  return answer
}

/** Makes tests, each with a session that it gives back. That one is ended,
 *  because a browser is large. ONLY=words picks those whose name has them. */
const cases = t => (name, run, timeout = 120000) => name.includes(process.env.ONLY ?? '') && t.test(name, { timeout }, async () => {
  const s = await run()
  await s.context.close()
  await end(s)
})

module.exports = { agent, allow, at, browsing, cases, config, drawn, folderOf, picture, processes, serve, session, site, until }
