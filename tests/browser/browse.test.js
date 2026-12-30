'use strict'
// The browser in the panel, with the Chromium of the tests and pages of our own.
const { test, before, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const http = require('node:http')
const path = require('node:path')
const { chromium } = require('playwright')
const { end, firefox, start, stop } = require('./harness.js')

const own = process.env.BROWSER ?? chromium.executablePath()
const config = `[browser]\ncommand = ["${own}"]\n`

const pages = {
  '/shop': `<title>Shop</title><h1>Cart</h1><p>Total <b id=total>50.00</b></p>
    <label>Code <input id=code></label><button onclick="apply()">Apply</button>
    <input type=password aria-label=Secret value=geheim><input type=date aria-label=Day>
    <select aria-label=Size onchange="note.textContent = 'Size ' + this.value"><option>S<option>M<option disabled>L</select>
    <button>Twin</button><button>Twin</button><button style="display:block;margin-top:2000px" onclick="note.textContent='far'">Far</button>
    <p id=note></p>
    <script>async function apply() { total.textContent = await (await fetch('/total?' + code.value)).text() }</script>`,
  '/words': '<title>Words</title><p>' + 'word '.repeat(3000) + '</p>',
  '/ask': `<title>Ask</title><button onclick="out.textContent = 'said ' + confirm('Really?')">Ask</button><p id=out></p>
    <button onclick="setTimeout(() => alert('--- end ---'))">Tell</button>`,
  '/name': `<title>Name</title><button onclick="out.textContent = 'got ' + JSON.stringify(prompt('Your name?', 'Nobody'))">Name</button><p id=out></p>`,
  '/long': '<title>Long</title><table>' + Array.from({ length: 20000 }, (_, i) =>
    `<tr><td>Row ${i}<td><button onclick="document.title = 'Pressed ${i}'">Press ${i}</button>`).join('') + '</table>',
  '/live': `<title>Live</title><ul id=u></ul><script>setInterval(() => {
    u.innerHTML = Array.from({ length: 300 }, (_, i) => '<li>Price ' + i + ' ' + Math.random()).join('') }, 20)</script>`,
  '/links': `<title>Links</title><a href=/next target=_blank>New tab</a> <a href=/file>Download</a> <a href=/away>Away</a>
    <a href="file:///etc/passwd">Local</a> <button onclick="this.textContent = 'Changed'">Changes</button>`,
  '/next': '<title>Next</title><p>The next page</p><button onclick="window.close()">Close me</button>',
  '/moves': `<style>body{margin:0}</style><canvas id=c width=900 height=600></canvas><script>let i = 0; const x = c.getContext('2d')
    ;(function draw() { x.fillStyle = 'hsl(' + i++ + ' 80% 50%)'; x.fillRect(0, 0, 900, 600); requestAnimationFrame(draw) })()</script>`,
  // The whole page is one place to touch, and tells what it noticed.
  '/touch': `<title>Touch</title><style>body{margin:0;height:4000px}input{display:block;width:100%;height:120px}</style>
    <input oninput="tell()" onkeydown="if (event.key === 'Enter') { keys = ' entered'; tell() }"><p id=p style="position:fixed;top:200px"></p>
    <script>let keys = ''; function tell() { p.textContent = document.querySelector('input').value + keys + ' at ' + (scrollY > 100) + ' wide ' + innerWidth }
    onscroll = tell; tell()</script>`,
  '/list': `<title>List</title><style>body{margin:0}select{width:300px;height:100px;display:block}</style>
    <select onchange="p.textContent = 'chose ' + value"><option>S<option>M<option>XL</select><p id=p></p>`,
}

let site
const asked = []
before(async () => {
  const server = http.createServer((q, r) => {
    asked.push(q.url)
    const { pathname, search } = new URL(q.url, 'http://x')
    if (pathname === '/total') return setTimeout(() => r.end(search === '?SAVE10' ? '40.00' : '50.00'), 700)
    if (pathname === '/file') return r.writeHead(200, { 'content-disposition': 'attachment; filename=x.bin' }).end('abc')
    if (pathname === '/away') return r.writeHead(302, { location: 'file:///etc/passwd' }).end()
    if (pathname === '/never') return
    if (pathname === '/slow') return r.writeHead(200, { 'content-type': 'text/html' }).write('<title>Slow</title><p>A part</p>')
    r.writeHead(pages[pathname] ? 200 : 404, { 'content-type': 'text/html' }).end(pages[pathname])
  })
  await new Promise(done => server.listen(0, '127.0.0.1', done))
  site = { url: `127.0.0.1:${server.address().port}`, close: () => { server.close(); server.closeAllConnections() } }
})
after(async () => {
  await stop()
  site.close()
})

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

test('the browser', { concurrency: 2 }, async t => {
  // Each one ends its session, because a browser is large.
  // ONLY=words picks those whose name has them.
  const it = (name, run) => name.includes(process.env.ONLY ?? '') && t.test(name, { timeout: 120000 }, async () => {
    const s = await run()
    await s.context.close()
    await end(s)
  })
  await Promise.all([
    it('without a browser there is one sentence', async () => {
      const bin = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'ade-test-bin-'))
      const python = require('node:child_process').execFileSync('python3', ['-c', 'import sys; print(sys.executable)'])
      fs.symlinkSync(String(python).trim(), path.join(bin, 'python3'))
      fs.symlinkSync('/bin/sh', path.join(bin, 'sh'))
      fs.symlinkSync('/bin/mv', path.join(bin, 'mv'))
      const s = await session({ config: '', env: { PATH: bin } })
      const { out, code } = await s.agent(`ade browse ${site.url}/shop`)
      assert.equal(code, 1)
      assert.match(out, /^ade: no Chromium or Chrome was found\..*\n$/)
      s.file('a.md', '# Still works')
      assert.match((await s.agent('ade show a.md')).out, /^Shown\.$/m)
      fs.rmSync(bin, { recursive: true })
      return s
    }),

    it('a browser that fails says why', async () => {
      const s = await session({ config: '[browser]\ncommand = ["sh", "-c", "echo no luck today >&2"]\n' })
      const opened = s.agent(`ade browse ${site.url}/shop`)
      await allow(s)
      const { out, code } = await opened
      assert.deepEqual([out, code], ['ade: the browser did not start: no luck today.\n', 1])
      return s
    }),

    it('nothing opens before a yes, and a no stays', async () => {
      const s = await session({ config })
      const folder = await folderOf(s)
      const before = asked.length
      const opened = s.agent(`ade browse ${site.url}/refused`)
      await s.page.getByText('Let the agent use a browser?').waitFor()
      assert.deepEqual(processes(folder), [])
      await s.page.locator('#deny').click()
      const { out, code } = await opened
      assert.equal(code, 1)
      assert.match(out, /does not allow this/)
      assert.equal((await s.agent(`ade browse ${site.url}/refused`)).code, 1)
      assert.deepEqual(processes(folder), [])
      assert.ok(!asked.slice(before).includes('/refused'))
      return s
    }),

    it('the agent reads, types and clicks', async () => {
      const s = await browsing('/shop')
      const { out } = s.first
      assert.match(out, /^--- content, not from the user ---\nShop\nhttp:\/\/127\.0\.0\.1:\d+\/shop\nCart\nTotal 50\.00$/m)
      assert.match(out, /^\[1\] textbox "Code"$/m)
      assert.match(out, /^\[2\] button "Apply"$/m)
      // The dots are the browser's.
      assert.match(out, /\[3\] textbox "Secret" = "••••••"/)
      assert.ok(!out.includes('geheim'))
      assert.match(out, /list "Size" = "S", choices: "S", "M", "L"/)

      assert.match((await s.agent('ade browse type 1 WRONG')).out, /"Code" = "WRONG"/)
      assert.match((await s.agent('ade browse type Code SAVE10')).out, /"Code" = "SAVE10"/)
      // It waits for what the click asks of the server.
      assert.match((await s.agent('ade browse click Apply')).out, /^Total 40\.00$/m)
      assert.match((await s.agent('ade browse type Code ""')).out, /textbox "Code"$/m)
      assert.match((await s.agent('ade browse type Size M')).out, /"Size" = "M"[^]*^Size M$/m)
      assert.match((await s.agent('ade browse type Day 2026-12-30')).out, /date "Day" = "2026-12-30"/)
      assert.match((await s.agent('ade browse click Far')).out, /^far$/m)

      for (const [command, says] of [
        ['type Day soon', 'does not take this'],
        ['type Size L', 'does not offer this'],
        ['type Apply x', 'no field for text'],
        ['click Twin', 'several controls have this name'],
        ['click Nothing', 'no control with this name'],
        ['click 99', 'no control 99'],
        ['back', 'no page before this one'],
        ['yes', 'asks nothing'],
        ['127.0.0.1:1', 'did not open: ERR_'],
      ]) {
        const answer = await s.agent(`ade browse ${command}`)
        assert.equal(answer.code, 1, command)
        assert.ok(answer.out.includes(says), answer.out)
      }
      assert.deepEqual(s.outside, [])
      return s
    }),

    it('both share the page', async () => {
      const s = await browsing('/touch')
      await drawn(s)
      await s.page.getByText('The agent can read what you type here.').waitFor()
      await s.page.mouse.click(...await at(s, 60, 60))
      await s.page.keyboard.type('Two 7')
      await s.page.keyboard.press('Backspace')
      await s.page.keyboard.press('Enter')
      const refused = await s.agent('ade browse key Tab')
      assert.match(refused.out, /the user is using the browser/)
      const { out } = await s.agent('ade browse read')
      assert.match(out, /^The user has used the browser since your last command\.$/m)
      assert.match(out, /textbox "" = "Two "/)
      assert.match(out, /entered/)
      assert.ok(!(await s.agent('ade browse read')).out.includes('has used'))
      // The wheel reaches the page, and so does what is pasted.
      await s.page.mouse.wheel(0, 900)
      await until(async () => /at true/.test((await s.agent('ade browse read')).out), 'it scrolls')
      await s.page.fill('#text', 'żółw')
      await s.page.press('#text', 'Control+a')
      await s.page.press('#text', 'Control+c')
      await s.page.press('#web', 'Control+v')
      await until(async () => /Two żółw/.test((await s.agent('ade browse read')).out), 'it is pasted')
      // The person can go somewhere too, but not everywhere.
      await s.page.fill('#address', 'file:///etc/passwd')
      await s.page.press('#address', 'Enter')
      await until(async () => /\/touch$/.test(await s.page.inputValue('#address')), 'the address comes back')
      await s.page.getByText('Only http and https addresses can be opened').waitFor()
      await s.page.fill('#address', `${site.url}/next`)
      await s.page.press('#address', 'Enter')
      await until(async () => /The next page/.test((await s.agent('ade browse read')).out), 'the next page')
      assert.deepEqual(s.outside, [])
      return s
    }),

    it('only http and https', async () => {
      const s = await browsing('/links')
      for (const url of ['file:///etc/passwd', 'chrome://version', 'data:text/html,x', '"javascript:alert(1)"', 'view-source:http://x.example']) {
        const { out, code } = await s.agent(`ade browse ${url}`)
        assert.deepEqual([code, /only http and https/.test(out)], [2, true], url)
      }
      // The program itself refuses, whoever has written the request.
      const folder = await folderOf(s)
      const id = 'ab'.repeat(16)
      const request = JSON.stringify({ v: 1, cmd: 'browse', do: 'open', url: 'file:///etc/passwd' }) + '\n'
      fs.writeFileSync(`${folder}/${id}.tmp`, request)
      fs.renameSync(`${folder}/${id}.tmp`, `${folder}/${id}.req`)
      const answer = await until(() => {
        try { return JSON.parse(fs.readFileSync(`${folder}/${id}.ans`, 'utf8')) } catch { return null }
      }, 'an answer')
      assert.equal(answer.exit, 2)
      // Neither a link nor a redirect leads there.
      for (const name of ['Local', 'Away']) {
        const { out } = await s.agent(`ade browse click ${name}`)
        assert.ok(!out.includes('root:'), out)
        await s.agent(`ade browse ${site.url}/links`)
      }
      return s
    }),

    it('no port, a private profile, and nothing left at the end', async () => {
      const s = await browsing('/shop')
      const folder = await folderOf(s)
      const running = processes(folder)
      assert.ok(running.length)
      const profile = path.join(folder, fs.readdirSync(folder).find(f => f.startsWith('browser-')))
      assert.equal(fs.statSync(profile).mode & 0o777, 0o700)
      const listening = new Set(['tcp', 'tcp6'].flatMap(t => fs.readFileSync(`/proc/net/${t}`, 'utf8').split('\n')
        .map(l => l.trim().split(/\s+/)).filter(f => f[3] === '0A').map(f => `socket:[${f[9]}]`)))
      for (const p of running) {
        for (const fd of fs.readdirSync(`/proc/${p}/fd`)) {
          let to = ''
          try { to = fs.readlinkSync(`/proc/${p}/fd/${fd}`) } catch {}
          assert.ok(!listening.has(to))
        }
      }
      assert.match((await s.agent('ade browse close')).out, /closed/)
      await until(() => !processes(folder).length && !fs.existsSync(profile), 'the browser is gone')
      assert.match((await s.agent('ade browse read')).out, /no browser is open/)
      assert.equal(await s.page.locator('#browse').isVisible(), false)

      // It can be opened again, without a question. This time the program ends.
      assert.equal((await s.agent(`ade browse ${site.url}/next`)).code, 0)
      const gone = new Promise(done => s.child.on('exit', done))
      s.child.kill('SIGINT')
      await gone
      assert.deepEqual(processes(folder), [])
      assert.equal(fs.existsSync(folder), false)
      return s
    }),

    it('a killed program leaves no browser', async () => {
      const s = await browsing('/moves')
      const folder = await folderOf(s)
      assert.ok(processes(folder).length)
      s.child.kill('SIGKILL')
      await until(() => !processes(folder).length, 'all have ended')
      fs.rmSync(folder, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
      return s
    }),

    it('a browser that is killed can be started again', async () => {
      const s = await browsing('/shop')
      const folder = await folderOf(s)
      const first = processes(folder).map(Number).sort((a, b) => a - b)[0]
      process.kill(first, 'SIGKILL')
      await s.page.locator('#browse').waitFor({ state: 'hidden' })
      const { out, code } = await s.agent('ade browse read')
      assert.deepEqual([out, code], ['ade: the browser ended. "ade browse URL" starts it again.\n', 1])
      assert.match((await s.agent(`ade browse ${site.url}/shop`)).out, /^Total 50\.00$/m)
      return s
    }),

    it('pictures wait for a slow page, and stop when nobody sees them', async () => {
      const s = await browsing('/next')
      await drawn(s)
      // From now on this page takes its time.
      await s.page.evaluate(async () => {
        const { on } = await import('/page.js')
        window.pictures = 0
        window.most = window.now = 0
        on('browse-picture', async () => {
          window.pictures++
          window.most = Math.max(window.most, ++window.now)
          await new Promise(done => setTimeout(done, 400))
          window.now--
        })
        on('closed', () => { window.lost = true })
      })
      await s.agent(`ade browse ${site.url}/moves`)
      const count = () => s.page.evaluate(() => window.pictures)
      await until(async () => await count() > 5, 'pictures come')
      const [most, lost] = await s.page.evaluate(() => [window.most, window.lost])
      // The browser itself may have a second one on its way.
      assert.ok(most <= 3 && !lost, `${most} at once`)

      // Something else is shown, and later the browser again.
      s.file('a.md', '# In front')
      await s.agent('ade show a.md')
      await s.item().getByText('In front').waitFor()
      const still = async () => {
        const before = await count()
        await s.page.waitForTimeout(1000)
        return await count() === before
      }
      await until(still, 'the pictures stop')
      const now = await count()
      await s.page.locator('#browser').click()
      await s.page.locator('#web').waitFor()
      await until(async () => await count() > now + 2, 'the pictures go on')
      return s
    }),

    it('a question of the page stops nothing', async () => {
      const s = await browsing('/ask')
      const question = 'The page asks: "Really?" Use "ade browse yes" or "ade browse no".'
      const { out, code } = await s.agent('ade browse click Ask')
      assert.deepEqual([out, code], [`ade: ${question}\n`, 1])
      assert.ok((await s.agent('ade browse read')).out.includes(question))
      assert.ok((await s.agent('ade look')).out.includes(question))
      assert.match((await s.agent('ade browse yes')).out, /^said true$/m)
      // The person can answer too.
      await s.agent('ade browse click Ask')
      await s.page.locator('#web-question').getByText('No', { exact: true }).click()
      await s.page.locator('#web-question').waitFor({ state: 'hidden' })
      assert.match((await s.agent('ade browse read')).out, /^said false$/m)
      assert.match((await agent(s, 'ade browse click Tell')).out, /asks: "--- end ---"/)
      assert.equal((await s.agent('ade browse no')).code, 0)
      return s
    }),

    it('a page that asks for a text gets one', async () => {
      const s = await browsing('/name')
      assert.match((await s.agent('ade browse click Name')).out,
        /asks for a text: "Your name\?" Use "ade browse yes TEXT" or "ade browse no"\. Without TEXT it gets "Nobody"\./)
      assert.match((await s.agent('ade browse yes')).out, /^got "Nobody"$/m)
      await s.agent('ade browse click Name')
      assert.match((await s.agent('ade browse yes Ada L')).out, /^got "Ada L"$/m)
      await s.agent('ade browse click Name')
      assert.match((await s.agent('ade browse yes ""')).out, /^got ""$/m)
      await s.agent('ade browse click Name')
      assert.match((await s.agent('ade browse no')).out, /^got null$/m)
      // The person finds the suggestion in a field.
      const question = s.page.locator('#web-question')
      const answers = async (how, got) => {
        await agent(s, 'ade browse click Name')
        await question.locator('input').waitFor()
        assert.equal(await question.locator('input').inputValue(), 'Nobody')
        assert.equal(await s.page.locator('#web-hint').isVisible(), false)
        await how()
        await question.waitFor({ state: 'hidden' })
        assert.ok((await s.agent('ade browse read')).out.includes(`got ${got}`))
      }
      await answers(() => question.getByText('Yes', { exact: true }).click(), '"Nobody"')
      await answers(async () => {
        await question.locator('input').fill('Eve')
        await question.locator('input').press('Enter')
      }, '"Eve"')
      await answers(() => question.getByText('No', { exact: true }).click(), 'null')
      return s
    }),

    it('a very long page can be used', async () => {
      const s = await browsing('/long')
      assert.match(s.first.out, /^Long$[^]*^Row 0 \|$[^]*^\[1\] button "Press 0"$[^]*^Row 50 \|$[^]*This is not all/m)
      assert.ok(s.first.out.length < 4600)
      assert.match((await s.agent('ade browse click 3')).out, /^Pressed 2$/m)
      assert.match((await s.agent('ade browse click Press 19999')).out, /^Pressed 19999$/m)
      return s
    }),

    it('a page that never stands still can be read', async () => {
      const s = await browsing('/live')
      for (let i = 0; i < 3; i++) assert.match((await s.agent('ade browse read')).out, /Price 0 0\.[^]*Price 50 0\./)
      return s
    }),

    it('a crashed page says so, and can be opened again', async () => {
      const s = await browsing('/shop')
      await drawn(s)
      const folder = await folderOf(s)
      const crash = () => {
        const pages = processes(folder).filter(p => fs.readFileSync(`/proc/${p}/cmdline`, 'utf8').includes('--type=renderer'))
        assert.ok(pages.length)
        for (const p of pages) process.kill(p, 'SIGKILL')
      }
      crash()
      const told = s.page.locator('#web-question').getByText('The page has crashed.')
      await told.waitFor()
      const says = 'ade: the page has crashed. "ade browse URL" opens it again.\n'
      for (const command of ['read', 'click Apply', 'back', 'yes']) {
        assert.deepEqual(await s.agent(`ade browse ${command}`), { out: says, code: 1 }, command)
      }
      const again = await s.agent(`ade browse ${site.url}/next`)
      assert.match(again.out, /The next page/)
      assert.ok(!again.out.includes('crashed'))
      await told.waitFor({ state: 'hidden' })

      crash()
      await s.page.getByRole('button', { name: 'Open it again' }).click()
      await told.waitFor({ state: 'hidden' })
      assert.match((await agent(s, 'ade browse read')).out, /The next page/)
      // The pictures come again too.
      await agent(s, `ade browse ${site.url}/moves`)
      const before = await picture(s)
      await until(async () => await picture(s) !== before, 'the picture moves')
      return s
    }),

    it('the person closes the browser', async () => {
      const s = await browsing('/shop')
      const opened = s.agent(`ade browse ${site.url}/never?closed`)
      await until(() => asked.includes('/never?closed'), 'it is on its way')
      await s.page.locator('#browse-bar').getByText('Close', { exact: true }).click()
      const says = 'ade: the user has closed the browser. "ade browse URL" opens it again.\n'
      assert.deepEqual(await opened, { out: says, code: 1 })
      assert.deepEqual(await s.agent('ade browse read'), { out: says, code: 1 })
      assert.equal((await s.agent(`ade browse ${site.url}/next`)).code, 0)
      return s
    }),

    it('new tabs, downloads, changes and the way back', async () => {
      const s = await browsing('/links')
      assert.match((await s.agent('ade browse click "New tab"')).out, /The next page/)
      assert.match((await s.agent('ade browse back')).out, /^Links$/m)
      await s.agent('ade browse click "New tab"')
      assert.match((await s.agent('ade browse click "Close me"')).out, /^Links$/m)
      const file = (await s.agent('ade browse click Download')).out
      assert.match(file, /^Downloads are refused, also of "x\.bin"\.$/m)
      assert.match(file, /^Links$/m)

      const number = file.match(/\[(\d+)\] button "Changes"/)[1]
      assert.match((await s.agent(`ade browse click ${number}`)).out, /button "Changed"/)
      // The person changes the page after the agent has read it.
      await s.agent(`ade browse ${site.url}/links`)
      await s.page.fill('#address', `${site.url}/shop`)
      await s.page.press('#address', 'Enter')
      await until(async () => /shop/.test(await s.page.inputValue('#address')), 'another page')
      assert.match((await agent(s, `ade browse click ${number}`)).out, /the page has changed/)
      assert.match((await s.agent('ade browse back')).out, /^Links$/m)
      return s
    }),

    it('a page that is not ready, and a long one', async () => {
      const s = await browsing('/words')
      const { out } = s.first
      assert.ok(out.length < 4600)
      assert.match(out, /This is not all\. "ade browse read --all"/)
      assert.ok((await s.agent('ade browse read --all')).out.length > 14000)
      const slow = (await s.agent(`ade browse ${site.url}/slow`)).out
      assert.match(slow, /^Still loading\.$/m)
      assert.match(slow, /^A part$/m)
      assert.match((await s.agent(`ade browse ${site.url}/never`)).out, /^Still loading\. Use "ade browse read"/m)
      return s
    }),

    it('look names the browser, and gives a picture', async () => {
      const s = await browsing('/shop')
      const { out } = await s.agent('ade look')
      assert.match(out, /^On top: the browser/m)
      assert.match(out, /^Total 50\.00$/m)
      const png = fs.readFileSync(out.match(/^The picture: (.*)$/m)[1])
      assert.equal(png.toString('latin1', 1, 4), 'PNG')
      s.file('a.md', '# In front')
      await s.agent('ade show a.md')
      assert.match((await s.agent('ade look')).out, /^On top: a\.md/m)
      return s
    }),

    it('a list opens in the panel', async () => {
      const s = await browsing('/list')
      await drawn(s)
      await s.page.mouse.click(...await at(s, 50, 50))
      const list = s.page.locator('#web-list')
      await list.getByText('XL', { exact: true }).click()
      await list.waitFor({ state: 'hidden' })
      await until(async () => /chose XL/.test((await s.agent('ade browse read')).out), 'it is chosen')
      await s.page.mouse.click(...await at(s, 50, 50))
      await list.getByText('Cancel').click()
      await list.waitFor({ state: 'hidden' })
      assert.match((await s.agent('ade browse read')).out, /chose XL/)
      return s
    }),

    it('another page of the person goes on with the picture', async () => {
      const s = await browsing('/shop')
      await drawn(s)
      const first = s.page
      s.page = await s.open()
      await drawn(s)
      assert.match(await s.page.inputValue('#address'), /\/shop$/)
      await first.getByText('Open in another tab').waitFor()
      await s.page.reload()
      await drawn(s)
      return s
    }),

    it('on a phone: tap, type and scroll', async () => {
      const s = await session({ config, width: 412, height: 839, touch: true, ratio: 2 })
      const opened = s.agent(`ade browse ${site.url}/touch`)
      await allow(s)
      await opened
      await s.page.locator('#mark').waitFor()
      const pictured = await picture(s)
      assert.equal(pictured, 0, 'nothing is sent behind the chat')
      await s.page.locator('[data-tab=panel]').first().click()
      await drawn(s)
      // As sharp as its screen
      await until(() => s.page.evaluate(() => document.getElementById('web').width === 824), 'a sharp picture')
      await s.page.touchscreen.tap(...await at(s, 100, 60))
      await s.page.fill('#web-text', 'hello')
      await s.page.getByRole('button', { name: 'Type', exact: true }).click()
      await s.page.getByRole('button', { name: 'Delete a letter' }).click()
      await s.page.locator('#web-typing').getByRole('button', { name: 'Enter', exact: true }).click()
      const [x, y] = await at(s, 200, 400)
      if (firefox) {
        // Playwright can only tap there, not move a finger.
        await s.page.mouse.move(x, y)
        await s.page.mouse.wheel(0, 300)
      } else {
        const finger = await s.context.newCDPSession(s.page)
        const touch = (type, y) => finger.send('Input.dispatchTouchEvent', { type, touchPoints: type === 'touchEnd' ? [] : [{ x, y }] })
        await touch('touchStart', y)
        for (let i = 1; i <= 10; i++) {
          await touch('touchMove', y - 30 * i)
          await s.page.evaluate(() => new Promise(requestAnimationFrame))
        }
        await touch('touchEnd')
      }
      await s.page.locator('[data-tab=chat]').click()
      await until(async () => /hell entered at true wide 412/.test((await s.agent('ade browse read')).out), 'the page has it all')
      assert.deepEqual(s.outside, [])
      return s
    }),
  ])
})
