'use strict'
// Starts the program with the stand-in agent and drives the page.
const assert = require('node:assert/strict')
const { execFile, execFileSync, spawn } = require('node:child_process')
const fs = require('node:fs')
const net = require('node:net')
const os = require('node:os')
const path = require('node:path')
const tls = require('node:tls')
const playwright = require('playwright')

const program = process.env.ADE ?? path.join(__dirname, '../../target/debug/openseat-ade')
const agent = path.join(__dirname, 'agent.py')
const field = path.join(__dirname, 'field.py')
const mouse = path.join(__dirname, 'mouse.py')

const config = `
[agent.paste]
command = ["python3", "${agent}", "paste"]
intro = ["--intro", "{intro}"]
resume = ["--resumed"]
[agent.plain]
command = ["python3", "${agent}", "plain"]
[agent.ask]
command = ["python3", "${agent}", "ask"]
intro = ["--intro", "{intro}"]
[agent.full]
command = ["python3", "${field}", "full"]
[agent.bare]
command = ["python3", "${field}", "bare"]
[agent.below]
command = ["python3", "${field}", "below"]
[agent.mouse]
command = ["python3", "${mouse}"]
[agent.stubborn]
command = ["sh", "-c", "trap '' HUP TERM; echo STUBBORN; while :; do sleep 1; done"]
[agent.missing]
command = ["no-such-agent"]
`

// ADE_BROWSER=firefox runs the same tests there.
const kind = process.env.ADE_BROWSER ?? 'chromium'

let browser
const sessions = []

/** Stands where the OpenSeat Studio does: HTTPS before the socket of the program. */
async function front(home, socket) {
  const [key, cert] = ['key.pem', 'cert.pem'].map(f => path.join(home, f))
  execFileSync('openssl', ['req', '-x509', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1',
    '-nodes', '-days', '2', '-subj', '/CN=127.0.0.1', '-keyout', key, '-out', cert], { stdio: 'ignore' })
  const open = new Set()
  const server = tls.createServer({ key: fs.readFileSync(key), cert: fs.readFileSync(cert) }, browser => {
    const program = net.connect(socket)
    open.add(browser)
    browser.on('close', () => { open.delete(browser); program.destroy() })
    program.on('close', () => browser.destroy())
    for (const side of [browser, program]) side.on('error', () => {})
    browser.pipe(program).pipe(browser)
  })
  server.on('tlsClientError', () => {})
  await new Promise(done => server.listen(0, '127.0.0.1', done))
  return {
    url: `https://127.0.0.1:${server.address().port}/`,
    cut: () => open.forEach(c => c.destroy()),
    close: () => { server.close(); open.forEach(c => c.destroy()) },
  }
}

/** `config` is text for the end of the configuration file, `env` goes to the
 *  program. `under` is a command that starts the program and leaves it in its
 *  own place. */
async function start({ under = [], studio, agent = 'paste', width = 1280, height = 800, touch = false, ratio = 1, args, home, console = {}, config: more = '', env = {} } = {}) {
  home ??= fs.mkdtempSync(path.join(os.tmpdir(), 'ade-test-home-'))
  const work = path.join(home, 'work')
  fs.mkdirSync(work, { recursive: true })
  fs.writeFileSync(path.join(home, 'config.toml'), config + more +
    Object.entries(console).map(([name, command]) => `[console.${name}]\ncommand = ${JSON.stringify([command].flat())}\n`).join(''))
  const socket = path.join(home, 'ade.sock')
  const onSocket = studio ? ['--socket', socket] : []
  const [first, ...rest] = [...under, program, ...args ?? [work, '--agent', agent, '--config', path.join(home, 'config.toml'), ...onSocket]]
  const child = spawn(first, rest, {
    env: { ...process.env, HOME: home, XDG_STATE_HOME: '', XDG_CONFIG_HOME: '', ...env },
    stdio: ['ignore', 'pipe', 'pipe'],
  })
  const s = { child, home, work, socket, printed: '' }
  child.stdout.on('data', d => { s.printed += d })
  child.stderr.on('data', d => {
    s.printed += d
    process.stderr.write(d)
  })
  sessions.push(s)
  s.url = await new Promise((done, fail) => {
    child.stdout.on('data', d => done(studio ? '' : String(d).match(/http\S+/)[0]))
    child.on('exit', () => fail(Error('the program ended')))
  })
  if (studio) {
    s.front = await front(home, socket)
    s.url = s.front.url
  }
  browser ??= playwright[kind].launch()
  s.context = await (await browser).newContext({
    viewport: { width, height }, deviceScaleFactor: ratio, hasTouch: touch, acceptDownloads: true, ignoreHTTPSErrors: !!studio,
    // Firefox does not know this one.
    ...kind === 'chromium' && { isMobile: touch },
  })
  s.outside = []
  s.context.on('request', r => { if (!/^(http|ws)s?:\/\/127\.0\.0\.1:|^(blob|data|about):/.test(r.url())) s.outside.push(r.url()) })
  s.open = async () => {
    const page = await s.context.newPage()
    page.on('pageerror', e => s.outside.push(`error in the page: ${e}`))
    await page.goto(s.url)
    return page
  }
  s.page = await s.open()
  s.file = (name, data) => fs.writeFileSync(path.join(work, name), data)
  s.screen = (page = s.page) => page.evaluate(async () => {
    // Not before the page has loaded its scripts itself.
    if (document.readyState !== 'complete') return ''
    const { terminal } = await import('/agent.js')
    const b = terminal.buffer.active
    // Lines that were wrapped belong together.
    let text = ''
    for (let y = 0; y < b.length; y++) {
      const line = b.getLine(y)
      text += (line.isWrapped || !y ? '' : '\n') + line.translateToString(!b.getLine(y + 1)?.isWrapped)
    }
    return text
  }).catch(e => {
    // The page is being loaded anew; the caller looks again.
    if (/context was destroyed/.test(e)) return ''
    throw e
  })
  s.sees = async (what, page = s.page) => {
    for (let i = 0; i < 450; i++) {
      const text = await s.screen(page)
      if (typeof what === 'string' ? text.includes(what) : what.test(text)) return text
      await page.waitForTimeout(100)
    }
    throw Error(`the terminal does not show ${what}:\n${await s.screen(page)}`)
  }
  s.say = async text => {
    await s.page.fill('#text', text)
    if (touch) await s.page.click('#send')
    else await s.page.press('#text', 'Enter')
  }
  let runs = 0
  /** Lets the agent run a command and returns what it printed. */
  s.agent = async command => {
    const mark = `run${++runs}`
    await s.say(`!${command}; echo ${mark}-$?`)
    const text = await s.sees(new RegExp(`^${mark}-\\d+$`, 'm'))
    const at = text.lastIndexOf(`echo ${mark}-$?`)
    const [, out, code] = text.slice(at).match(new RegExp(`\\$\\?\\n([^]*?)${mark}-(\\d+)`))
    return { out, code: +code }
  }
  let command
  /** Runs `ade` as the agent does, but not in its terminal, so that several can run at once. */
  s.ade = async (...args) => {
    command ??= s.agent('command -v ade').then(r => r.out.trim())
    const ade = await command
    return new Promise(done => {
      const child = execFile(ade, args, { cwd: work }, (_, out, error) => done({ out: out + error, code: child.exitCode }))
      child.stdin.end()
    })
  }
  /** Waits for a line of the console. */
  s.shows = async (name, line) => {
    // `waitForFunction` would take the promise of a function for a yes.
    const there = () => s.page.evaluate(async ([name, line]) => {
      if (document.readyState !== 'complete') return false
      const { consoles } = await import('/consoles.js')
      const b = consoles.get(name)?.terminal.buffer.active
      return !!b && [...Array(b.length)].some((_, y) => b.getLine(y).translateToString(true).trimEnd() === line)
    }, [name, line])
    while (!await there()) await s.page.waitForTimeout(50)
  }
  s.item = () => s.page.frameLocator('#frame')
  return s
}

/** Ends one session as Ctrl-C does. */
async function end(s) {
  if (s.child.exitCode !== null || s.child.signalCode) return
  const gone = new Promise(done => s.child.on('exit', done))
  s.child.kill('SIGINT')
  // A console at work asks for a second one.
  const again = setTimeout(() => s.child.kill('SIGINT'), 1000)
  await gone
  clearTimeout(again)
}

async function stop() {
  await (await browser)?.close()
  for (const s of sessions) {
    s.front?.close()
    await end(s)
    fs.rmSync(s.home, { recursive: true, force: true })
  }
  // The page loads nothing from elsewhere and does not fail, whatever was done with it.
  assert.deepEqual(sessions.flatMap(s => s.outside), [])
}

module.exports = { firefox: kind === 'firefox', start, end, stop }
