'use strict'
// What the program promises about safety, tried from outside. Where it matters
// how the page is opened, a test runs with a port and with a socket.
const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const { spawnSync } = require('node:child_process')
const dgram = require('node:dgram')
const fs = require('node:fs')
const http = require('node:http')
const net = require('node:net')
const os = require('node:os')
const path = require('node:path')
const { firefox, start, end, stop } = require('./harness.js')

after(stop)

const works = (command, ...args) => spawnSync(command, args, { stdio: 'ignore' }).status === 0
/** Starts curl as another account. */
const stranger = ['unshare', '--map-auto', '--map-root-user', 'setpriv', '--reuid=1', '--regid=1', '--clear-groups', 'curl']
const wait = ms => new Promise(done => setTimeout(done, ms))

/** Waits until `look()` gives something. */
async function until(what, look) {
  for (let i = 0; i < 600; i++) {
    const found = await look()
    if (found) return found
    await wait(50)
  }
  throw Error(`waited in vain for ${what}`)
}

const mode = file => (fs.statSync(file).mode & 0o777).toString(8)
const children = s => spawnSync('ps', ['-o', 'args=', '--ppid', s.child.pid], { encoding: 'utf8' }).stdout.trim().split('\n').filter(Boolean)
const folderOf = async s => path.dirname((await s.agent('command -v ade')).out.trim())

/** The addresses at which a program listens, as `127.0.0.1:80`. */
function listeners(pid) {
  const own = new Set(fs.readdirSync(`/proc/${pid}/fd`).map(fd => {
    try { return fs.readlinkSync(`/proc/${pid}/fd/${fd}`).match(/^socket:\[(\d+)]/)?.[1] } catch { return null }
  }))
  return ['tcp', 'tcp6'].flatMap(table => fs.readFileSync(`/proc/net/${table}`, 'utf8').split('\n').slice(1)
    .map(line => line.trim().split(/\s+/))
    .filter(f => f[3] === '0A' && own.has(f[9]))
    .map(f => {
      const [address, port] = f[1].split(':')
      const readable = address.length === 8 ? address.match(/../g).reverse().map(b => parseInt(b, 16)).join('.') : address
      return `${readable}:${parseInt(port, 16)}`
    }))
}

/** A console that says nothing, so that a test can speak in its place. */
function silentConsole() {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'ade-test-home-'))
  const command = path.join(home, 'silent')
  fs.writeFileSync(command, '#!/bin/sh\nexec sleep 1000\n', { mode: 0o755 })
  return { home, console: { py: command } }
}

/** Speaks to a console's port. `closed` says whether the program hung up. */
function speaker(port) {
  const socket = net.connect(port, '127.0.0.1')
  const s = { closed: false }
  s.gone = new Promise(done => socket.on('close', () => { s.closed = true; done() }))
  socket.on('error', () => {})
  socket.resume()
  const length = n => { const b = Buffer.alloc(8); b.writeBigUInt64BE(BigInt(n)); return b }
  s.length = n => socket.write(length(n))
  s.say = text => socket.write(Buffer.concat([length(Buffer.byteLength(text)), Buffer.from(text)]))
  s.end = () => socket.destroy()
  socket.write(Buffer.from([0, 0x53, 0x50, 0, 0, 0x10, 0, 0]))
  return s
}

/** Listens for everything that a shown page tries to reach. */
async function spy() {
  const hits = []
  const s = { hits, page: '' }
  const server = http.createServer((q, r) => {
    const name = q.url.slice(1)
    if (name === 'page') {
      r.setHeader('content-type', 'text/html')
      return r.end(s.page)
    }
    // A browser asks for this one by itself.
    if (name !== 'favicon.ico') hits.push(name)
    r.setHeader('content-type', { sheet: 'text/css', module: 'text/javascript', worker: 'text/javascript' }[name] ?? 'text/plain')
    r.end()
  })
  await new Promise(done => server.listen(0, '127.0.0.1', done))
  server.unref()
  s.url = `http://127.0.0.1:${server.address().port}`
  return s
}

/** Tries each way that a page has to load something. */
const greedy = url => `<!doctype html><title>x</title>
<style>@import '${url}/sheet'; @font-face { font-family: far; src: url(${url}/font) } #far { font-family: far }
#back { background: url(${url}/background) }</style>
<link rel=preload as=image href="${url}/preload">
<p id=far>far</p><p id=back>back</p>
<video src="${url}/video"></video><audio src="${url}/audio"></audio>
<object data="${url}/object"></object><embed src="${url}/embed"><img srcset="${url}/srcset 1x">
<svg><image href="${url}/svg"/></svg>
<script>
new EventSource('${url}/events')
import('${url}/module').catch(() => {})
try { new Worker('${url}/worker') } catch {}
const inside = "fetch('${url}/fromworker').catch(() => {}).then(() => postMessage('tried'))"
new Worker(URL.createObjectURL(new Blob([inside]))).onmessage = () =>
  document.body.append(Object.assign(document.createElement('p'), { textContent: 'the worker tried' }))
</script>`
const ways = ['sheet', 'font', 'background', 'preload', 'video', 'audio', 'object', 'embed', 'srcset', 'svg', 'events', 'module', 'worker', 'fromworker']

test('rules', { concurrency: 3 }, async t => {
  const it = (name, skip, run) => t.test(name, { timeout: 120000, skip }, run)
  /** With a port and with a socket. */
  const both = (name, skip, run) => [false, true].map(studio =>
    it(`${name}, ${studio ? 'on a socket' : 'on a port'}`, skip, () => run(studio)))

  await Promise.all([
    ...both('a console is private, and hears only its own key', false, async studio => {
      const silent = silentConsole()
      const s = await start({ studio, ...silent })
      await s.sees('INTRO True')
      const folder = await folderOf(s)
      await s.page.locator('#opens button', { hasText: 'Python' }).click()
      const own = await until('the folder of the console', () => {
        const name = fs.readdirSync(folder).find(f => f.startsWith('py-'))
        return name && fs.existsSync(path.join(folder, name, 'size')) && path.join(folder, name)
      })
      assert.equal(mode(folder), '700')
      assert.equal(mode(own), '700')
      const files = fs.readdirSync(own)
      assert.ok(files.includes('door') && files.includes('start.py'), files.join())
      // A file that is being written has another name for a moment, and the same mode.
      for (const file of files.filter(f => !f.endsWith('.tmp'))) assert.equal(mode(path.join(own, file)), '600', file)

      // Only this machine reaches it, and the socket has no port for the page.
      const [port, key] = fs.readFileSync(path.join(own, 'door'), 'utf8').split('\n')
      const expected = [`127.0.0.1:${port}`, ...studio ? [] : [new URL(s.url).host]]
      assert.deepEqual(listeners(s.child.pid).sort(), expected.sort())

      const item = name => `{"kind":"text","name":"${name}"}\nfrom ${name}`
      const wrong = speaker(port)
      wrong.say('0'.repeat(key.length))
      wrong.say(item('stranger'))
      await wrong.gone
      const right = speaker(port)
      right.say(key)
      right.say(item('console'))
      await s.item().getByText('from console').waitFor()
      assert.equal(right.closed, false)
      right.length((64 << 20) + 1)
      await right.gone
      assert.match((await s.ade('list')).out, /^\d+ {2}console {2}[^\n]*\n$/)

      await end(s)
      assert.equal(fs.existsSync(folder), false)
    }),

    it('another account cannot open the socket', !works(...stranger, '-V') && 'no second account to try with', async () => {
      // Only the socket itself may stand in the way, so not in a private TMPDIR.
      const s = await start({ studio: true, home: fs.mkdtempSync(path.join(process.env.OPEN_TMP ?? '/tmp', 'ade-test-home-')) })
      fs.chmodSync(s.home, 0o755)
      const other = () => spawnSync(stranger[0], [...stranger.slice(1), '-sS', '-o', '/dev/null', '-w', '%{http_code}', '--unix-socket', s.socket, 'http://any.example/'], { encoding: 'utf8' })
      const refused = other()
      assert.equal(refused.stdout, '000')
      assert.notEqual(refused.status, 0)
      fs.chmodSync(s.socket, 0o666)
      const open = other()
      assert.equal(open.stdout, '200', open.stderr)
    }),

    it('the key stays where it belongs', false, async () => {
      const s = await start()
      const asked = []
      // What stands after the # of the page's own address is never sent.
      s.context.on('request', r => asked.push(r.allHeaders().catch(() => {}).then(h => [r.url() === s.url || r.url(), h])))
      const key = new URL(s.url).hash.slice(1)
      assert.match(key, /^[0-9a-f]{32}$/)
      await s.sees('INTRO True')
      s.file('a.html', '<h1>Shown</h1>')
      await s.agent('ade show a.html')
      await s.page.reload()
      await s.sees('INTRO True')
      await s.item().frameLocator('iframe').getByText('Shown').waitFor()
      assert.ok(asked.length > 4)
      assert.equal(JSON.stringify(await Promise.all(asked)).includes(key), false, 'in a request')

      const folder = await folderOf(s)
      const nowhere = await s.agent(`env | grep -c ${key.slice(0, 16)}; grep -rl ${key.slice(0, 16)} '${folder}' '${s.home}/.local'`)
      assert.equal(nowhere.out, '0\n')
      assert.ok(fs.existsSync(`${s.home}/.local/state/openseat-ade/history`))
      assert.equal((await s.page.title()).includes(key), false)
      assert.deepEqual(await s.context.cookies(), [])
      assert.equal(await s.page.evaluate(() => document.cookie + JSON.stringify({ ...localStorage, ...sessionStorage })), '{}')
      await end(s)
      // It is said once, for the person who started the program.
      assert.equal(s.printed.split(key).length, 2)
      assert.ok(s.printed.split('\n')[0].endsWith(key))
    }),

    ...both('what is shown reaches nothing', false, async studio => {
      const s = await start({ studio })
      await s.sees('INTRO True')
      const far = await spy()
      // Without the locked frame, each way leads out. So the list is no empty one.
      far.page = greedy(far.url)
      const free = await s.context.newPage()
      await free.goto(`${far.url}/page`)
      await until('each way out', () => ways.every(w => far.hits.includes(w)))
        .catch(() => assert.deepEqual(far.hits.toSorted(), ways.toSorted()))
      await free.close()
      far.hits.length = 0

      s.file('greedy.html', greedy(far.url))
      s.file('greedy.md', `# Text\n\n${greedy(far.url).replace(/<!doctype.*\n/, '')}\n
<iframe src="${far.url}/frame"></iframe><img src="${far.url}/image">
<img src="data:," onerror="new Image().src = '${far.url}/onerror'; document.body.append('the picture tried')">\n`)
      s.file('greedy.svg', `<svg xmlns="http://www.w3.org/2000/svg" width="50" height="50">
        <style>@import url(${far.url}/insvg);</style><image href="${far.url}/link" width="9" height="9"/>
        <script>fetch('${far.url}/svgscript')</script><circle r="20"/></svg>`)
      assert.match((await s.ade('show', 'greedy.html')).out, /^Shown\.$/m)
      await s.item().frameLocator('iframe[title=Page]').getByText('the worker tried').waitFor()
      assert.match((await s.ade('show', 'greedy.md')).out, /^Shown/)
      // A script in Markdown does not even run.
      await s.item().locator('#item').evaluate(box => Promise.all([...box.querySelectorAll('img')].map(i => i.decode().catch(() => {}))))
      assert.doesNotMatch(await s.item().locator('body').innerText(), /the picture tried/)
      assert.match((await s.ade('show', 'greedy.svg')).out, /^Shown\.$/m)
      await s.item().locator('img').waitFor()
      // What was on its way would be here before the answer to a later request.
      await s.context.request.get(`${far.url}/last`)
      assert.deepEqual(far.hits, ['last'])
    }),

    // If this fails, the gap is closed, and the README must no longer name it.
    it('the known gap: WebRTC', firefox && 'nothing arrives there', async () => {
      const s = await start()
      await s.sees('INTRO True')
      const far = dgram.createSocket('udp4')
      const arrived = new Promise(done => far.on('message', done))
      await new Promise(done => far.bind(0, '127.0.0.1', done))
      far.unref()
      s.file('gap.html', `<script>const c = new RTCPeerConnection({ iceServers: [{ urls: 'stun:127.0.0.1:${far.address().port}' }] })
        c.createDataChannel('x'); c.createOffer().then(o => c.setLocalDescription(o))</script>`)
      await s.ade('show', 'gap.html')
      assert.ok((await arrived).length >= 20)
    }),

    ...both('no code runs before the yes', !works('python3', '-V') && 'no Python', async studio => {
      const s = await start({ studio })
      await s.sees('INTRO True')
      const folder = await folderOf(s)
      const run = s.ade('run', 'py', 'open("made", "w").close()')
      await s.page.locator('#wish', { hasText: 'run code in consoles' }).waitFor()
      const made = path.join(s.work, 'made')
      assert.equal(fs.existsSync(made), false)
      assert.equal(children(s).length, 1, children(s).join('\n'))
      assert.equal(fs.readdirSync(folder).some(f => f.startsWith('py-')), false)
      await s.page.locator('#allow').click()
      assert.equal((await run).code, 0)
      assert.equal(fs.existsSync(made), true)
      assert.equal(children(s).length, 2)
    }),

    ...both('the program connects to nothing outside', !works('strace', '-D', 'true') && 'strace does not work here', async studio => {
      const log = path.join(fs.mkdtempSync(path.join(os.tmpdir(), 'ade-test-trace-')), 'log')
      const s = await start({ studio, under: ['strace', '-D', '-f', '-qq', '-e', 'trace=connect,sendto,sendmsg', '-o', log] })
      await s.sees('INTRO True')
      s.file('a.md', '# Shown')
      await s.ade('show', 'a.md')
      if (works('python3', '-V')) {
        const run = s.ade('run', 'py', 'view("text")')
        await s.page.locator('#allow').click()
        assert.match((await run).out, /In the panel/)
      }
      await end(s)
      const lines = fs.readFileSync(log, 'utf8').split('\n').filter(l => l.includes('sa_family='))
      fs.rmSync(path.dirname(log), { recursive: true })
      const near = /sa_family=AF_(UNIX|UNSPEC|NETLINK)\b|sin_addr=inet_addr\("127\.0\.0\.1"\)/
      assert.deepEqual(lines.filter(l => !near.test(l)), [])
      // The console did connect, so the list is a real one.
      if (works('python3', '-V')) assert.ok(lines.some(l => l.includes('127.0.0.1')), lines.join('\n'))
    }),

    ...both('earlier sessions stay closed without a yes', false, async studio => {
      const first = await start({ studio })
      await first.sees('INTRO True')
      first.file('old plan.md', '# The secret of before')
      assert.equal((await first.ade('show', 'old plan.md')).code, 0)
      await end(first)

      const all = s => Promise.all([['list', '--all'], ['open', '--all', 'old plan.md'], ['read', '--all', 'old plan.md']].map(a => s.ade(...a)))
      const closed = (answers, why) => {
        for (const { code, out } of answers) {
          assert.equal(code, 1)
          assert.match(out, why)
          assert.doesNotMatch(out, /secret|\d+ {2}old plan/)
        }
      }
      const s = await start({ studio, home: first.home })
      await s.sees('INTRO True')
      const question = s.page.locator('#wish', { hasText: 'earlier' })
      const unanswered = all(s)
      await question.waitFor()
      closed(await unanswered, /page asks/)
      const refused = all(s)
      await s.page.locator('#deny').click()
      closed(await refused, /not allow/)
      closed(await all(s), /not allow/)
      assert.equal(await question.isVisible(), false)
      assert.equal(await s.page.locator('#title').innerText(), '')
      await end(s)

      // The next session asks again.
      const next = await start({ studio, home: first.home })
      await next.sees('INTRO True')
      const asked = next.ade('read', '--all', 'old plan.md')
      await next.page.locator('#wish', { hasText: 'earlier' }).waitFor()
      await next.page.locator('#allow').click()
      assert.equal((await asked).out, '# The secret of before\n')
    }),

    it('an agent whose sandbox forbids the network can use the panel', !works('bwrap', '--unshare-net', '--ro-bind', '/', '/', 'true') && 'bwrap does not work here', async () => {
      const s = await start()
      await s.sees('INTRO True')
      const ade = (await s.agent('command -v ade')).out.trim()
      const box = tmp => `bwrap --unshare-net --ro-bind / / --dev /dev --proc /proc ${tmp} ${ade}`
      s.file('a.md', '# From the sandbox')
      const shown = await s.agent(`${box('--bind /tmp /tmp')} show a.md`)
      assert.equal(shown.code, 0, shown.out)
      await s.item().getByText('From the sandbox').waitFor()
      if (works('python3', '-V')) {
        const run = s.agent(`${box('--bind /tmp /tmp')} run py '6 * 7'`)
        await s.page.locator('#allow').click()
        assert.match((await run).out, /^42$/m)
      }
      const closed = await s.agent(`${box('')} look`)
      assert.notEqual(closed.code, 0)
      assert.ok(closed.out.includes(`may not write to ${path.dirname(ade)}`), closed.out)
    }),
  ])
})
