'use strict'
// The browser in the panel: long pages, and what the person gives to a page
// or takes out of it.
const { test, before, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const { firefox } = require('./harness.js')
const { agent, at, browsing, cases, drawn, folderOf, serve, site, until } = require('./browsing.js')

const pages = {
  // Tells for how long it stood still at most since it was asked last.
  '/beat': `<title>Beat</title><button onclick="p.textContent = 'stood ' + Math.round(most) + ' ms'; most = 0">Tell</button><p id=p></p>
    <script>let most = 0, last = performance.now()
    setInterval(() => { const now = performance.now(); most = Math.max(most, now - last); last = now }, 5)</script>
    <table>` + Array.from({ length: 10000 }, (_, i) => `<tr><td>Row ${i}<td><button>${i % 2 ? `<b>Press ${i}</b>` : `Press ${i}`}</button>`).join('') + '</table>',
  // Its script leaves little time for anything else.
  '/busy': '<title>Busy</title>' + Array.from({ length: 6000 }, (_, i) => `<button><b>Press ${i}</b></button>`).join('') +
    `<script>onload = () => setInterval(() => { for (const end = performance.now() + 400; performance.now() < end;); }, 1)</script>`,
  '/ticks': '<title>Ticks</title><ul id=u></ul>' + Array.from({ length: 4000 }, (_, i) => `<p>Row ${i}</p>`).join('') +
    `<script>setInterval(() => { u.innerHTML = '<li><b>Price ' + Math.random() + '</b>'.repeat(200) }, 10)</script>`,
  '/shadow': `<title>Shadow</title><div id=a></div><div id=b></div><iframe srcdoc="<button>Framed</button>"></iframe>
    <script>a.attachShadow({ mode: 'closed' }).innerHTML = '<button onclick="document.title = \\'Pressed\\'">Inside</button>'</script>`,
  // No text in them is the name that the browser gives them.
  '/names': `<title>Names</title><style>#a::before{content:'Before '}#b{text-transform:uppercase}</style>
    <button id=a>one</button><button id=b>Two</button><button aria-label=Three>x</button><button title=Four></button>
    <button><img alt=Five></button><label for=f>Six</label><button id=f>x</button><a href="#" id=g>Seven
    eight</a><button>+</button><button>-</button><button>Same</button><button aria-label=Same>Other</button>
    <script>onclick = e => { const b = e.target.closest('button, a'); if (b) document.title = 'Pressed ' + [...document.querySelectorAll('button, a')].indexOf(b) }</script>`,
  '/fields': `<title>Fields</title><style>body{margin:0}input{display:block;box-sizing:border-box;width:300px;height:50px;margin:0}</style>
    <input type=date id=d min=2026-01-01 value=2026-01-31><input type=color id=c><input type=date readonly>
    <dialog style="margin:0;top:150px;left:0;padding:0;border:0"><input type=date id=e></dialog><p id=p></p>
    <script>document.querySelector('dialog').show()
    onchange = () => { p.textContent = [d.value, c.value, e.value].join() }</script>`,
  '/copy': `<title>Copy</title><style>body{margin:0;font:20px monospace}p,input{margin:0;height:50px;width:400px;display:block;box-sizing:border-box}</style>
    <p>Hello there</p><input id=i value=word><input type=password value=geheim><p id=o></p><script>oninput = () => { o.textContent = 'now "' + i.value + '"' }</script>`,
  '/upload': `<title>Upload</title><style>body{margin:0}input{display:block;width:300px;height:50px}</style>
    <input type=file aria-label=One><input type=file aria-label=Many multiple><p id=p>nothing</p>
    <script>onchange = async e => { p.textContent = 'got ' + (await Promise.all([...e.target.files].map(async f => f.name + ' ' + await f.text()))).join(' and ') }</script>`,
}
pages['/folder'] = pages['/upload'].replace('aria-label=One', 'aria-label=One webkitdirectory')
// Says something else about its field when it is asked for the second time.
pages['/lies'] = `<title>Lies</title><style>body{margin:0}input{display:block;width:300px;height:50px}</style><input type=date id=d><input type=date>
  <script>let asked = 0
  Object.defineProperty(d, 'type', { get: () => asked++ ? location.search.slice(1) : 'date' })</script>`
pages['/framed'] = `<title>Framed</title><style>body{margin:0}iframe{display:block;width:400px;height:200px;border:0}</style>
  <iframe src="/upload"></iframe><button onclick="frames[0].location = '/upload?again'">Again</button><p id=q></p>
  <script>setInterval(() => { q.textContent = frames[0].document.getElementById('p')?.textContent }, 50)</script>`
before(() => serve(pages))
after(() => site.close())

test('what a page takes and gives', { concurrency: 2 }, async t => {
  const it = cases(t)
  await Promise.all([
    it('reading all, and a click by name, leave a long page usable', async () => {
      const s = await browsing('/beat')
      // Whatever is read, the browser first goes over the page once.
      const stood = async () => +(await s.agent('ade browse click 1')).out.match(/stood (\d+) ms/)[1]
      const reads = async () => {
        await s.agent('ade browse read')
        return stood()
      }
      // A page that stands still does so each time. A computer that is busy
      // with something else, or short of memory, does not.
      const seen = []
      let all, stands = true
      while (stands && seen.length < 3) {
        await stood()
        const first = await reads()
        all = await s.agent('ade browse read --all')
        const reading = await stood()
        assert.equal((await s.agent('ade browse click "Press 9999"')).code, 0)
        const naming = await stood()
        const once = Math.max(first, await reads())
        stands = reading >= 3 * once || naming >= 3 * once
        seen.push(`${once} ms for one look, ${reading} for all, ${naming} by name`)
      }
      assert.ok(!stands, seen.join('; '))
      // It ends at a limit, and says so. A busy computer does not get as far as 100,000.
      assert.match(all.out, /^Row 300 \|$/m)
      assert.ok(all.out.length < 101000, `${all.out.length} letters`)
      assert.match(all.out, /^This is not all: "--all" prints at most 100,000 characters, and reads for at most 15 seconds\.$/m)
      return s
    }, 300000),

    it('a page that takes too long to look through says so', async () => {
      const s = await browsing('/busy')
      const all = await s.agent('ade browse read --all')
      assert.match(all.out, /^This is not all: "--all" prints at most/m)
      assert.equal(all.code, 0)
      const { out, code } = await s.agent('ade browse click "Press 5999"')
      assert.deepEqual([out, code], ['ade: this page is too long to find a name in 25 seconds. Use a number: "ade browse read" shows them.\n', 1])
      return s
    }),

    it('names are found in closed parts of a page, and not in frames', async () => {
      const s = await browsing('/shadow')
      assert.match((await s.agent('ade browse click Inside')).out, /^Pressed$/m)
      assert.match((await s.agent('ade browse click Framed')).out, /no control with this name/)
      return s
    }),

    it('a name is found wherever it comes from', async () => {
      const s = await browsing('/names')
      for (const [i, name] of ['Before one', 'TWO', 'Three', 'Four', 'Five', 'Six', 'Seven eight', '+', '-'].entries()) {
        assert.match((await s.agent(`ade browse click "${name}"`)).out, new RegExp(`^Pressed ${i}$`, 'm'), name)
      }
      assert.match((await s.agent('ade browse click Same')).out, /several controls have this name/)
      assert.match((await s.agent('ade browse click Other')).out, /no control with this name/)
      return s
    }),

    it('a long page that never stands still says what may be missing', async () => {
      const s = await browsing('/ticks')
      const { out } = await s.agent('ade browse read --all')
      assert.match(out, /^Row 3999$/m)
      assert.match(out, /^The page changed while it was read, so something may be missing\.$/m)
      return s
    }),

    it('dates and colours are chosen in the panel', async () => {
      const s = await browsing('/fields')
      await drawn(s)
      const strip = s.page.locator('#web-list')
      const choose = async (y, name, value) => {
        await s.page.mouse.click(...await at(s, 285, y))
        await strip.getByLabel(name, { exact: true }).fill(value)
        await strip.getByRole('button', { name: 'Set' }).click()
        await strip.waitFor({ state: 'hidden' })
      }
      const says = value => until(async () => (await s.agent('ade browse read')).out.includes(value), value)
      await s.page.mouse.click(...await at(s, 285, 25))
      const field = strip.getByLabel('Date', { exact: true })
      assert.deepEqual([await field.inputValue(), await field.getAttribute('min')], ['2026-01-31', '2026-01-01'])
      await strip.getByText('Cancel').click()
      await strip.waitFor({ state: 'hidden' })
      await choose(25, 'Date', '2026-02-03')
      await says('2026-02-03,#000000,')
      await choose(75, 'Color', '#12ab34')
      await says('2026-02-03,#12ab34,')
      // The dialog around this one stays open.
      await choose(175, 'Date', '2026-03-04')
      await says('2026-02-03,#12ab34,2026-03-04')
      await choose(175, 'Date', '2026-03-05')
      await says('2026-03-05')
      // Nothing opens for a field that cannot be changed.
      await s.page.mouse.click(...await at(s, 285, 125))
      await s.agent('ade browse read')
      assert.equal(await strip.isVisible(), false)
      return s
    }),

    it('a page cannot make the panel ask for a password or a file in place of a date', async () => {
      const s = await browsing('/lies?password')
      const strip = s.page.locator('#web-list')
      for (const type of ['password', 'file', 'constructor']) {
        await agent(s, `ade browse "${site.url}/lies?${type}"`)
        await drawn(s)
        await s.page.mouse.click(...await at(s, 285, 25))
        // Nothing tells that nothing comes.
        await s.page.waitForTimeout(1000)
        assert.equal(await strip.innerHTML(), '', type)
        await s.page.mouse.click(...await at(s, 285, 75))
        await strip.getByLabel('Date', { exact: true }).waitFor()
        await strip.getByText('Cancel').click()
        await strip.waitFor({ state: 'hidden' })
      }
      return s
    }),

    it('the person copies out of the page', async () => {
      const s = await browsing('/copy')
      // A Chromium without a window asks for this, one with a window does not.
      if (!firefox) await s.context.grantPermissions(['clipboard-read', 'clipboard-write'])
      await drawn(s)
      // What is in the clipboard shows when it is pasted into a field of our page.
      const copied = async () => {
        await s.page.fill('#text', '')
        await s.page.press('#text', 'Control+v')
        const text = await s.page.inputValue('#text')
        await s.page.fill('#text', '')
        return text
      }
      const holds = text => until(async () => (await copied()).trim() === text, `${text} in the clipboard`)
      await s.page.mouse.dblclick(...await at(s, 20, 15))
      await s.page.press('#web', 'Control+c')
      await holds('Hello')
      await s.page.getByText('Copied.').waitFor()
      await s.page.mouse.click(...await at(s, 90, 15), { clickCount: 3 })
      await s.page.keyboard.press('F1')
      await s.page.fill('#find', 'copy')
      await s.page.keyboard.press('Enter')
      await holds('Hello there')
      await s.page.mouse.dblclick(...await at(s, 20, 75))
      await s.page.press('#web', 'Control+x')
      await holds('word')
      await until(async () => /^now ""$/m.test((await agent(s, 'ade browse read')).out), 'it is cut out')
      // Nothing is selected, and a password stays where it is.
      await s.page.press('#web', 'Control+c')
      await s.page.getByText('Nothing is selected in the page.').waitFor()
      await s.page.mouse.dblclick(...await at(s, 20, 125))
      await s.page.press('#web', 'Control+c')
      await s.page.getByText('Copied.').waitFor()
      assert.ok(!(await copied()).includes('geheim'))
      return s
    }),

    it('a page gets the files that the person chooses, and no other', async () => {
      const s = await browsing('/upload')
      const file = (name, text) => ({ name, mimeType: 'text/plain', buffer: Buffer.from(text) })
      const question = s.page.locator('#web-question')
      const chooser = async () => {
        const opens = s.page.waitForEvent('filechooser')
        await question.getByRole('button', { name: /^Choose/ }).click()
        return opens
      }
      // The agent can only ask for it.
      const { out } = await s.agent('ade browse click One')
      assert.match(out, /^The page asks for a file\. Only the user can choose one, in the panel\.$/m)
      assert.match(out, /^nothing$/m)
      await question.getByText('The page asks for a file.').waitFor()
      await question.getByRole('button', { name: 'No', exact: true }).click()
      await question.waitFor({ state: 'hidden' })
      assert.match((await agent(s, 'ade browse read')).out, /^nothing$/m)

      await agent(s, 'ade browse click One')
      const one = await chooser()
      assert.equal(one.isMultiple(), false)
      await one.setFiles(file('a.txt', 'big'.repeat(4 << 20)))
      await s.page.getByText('A page can get at most 10 MB.').waitFor()
      await (await chooser()).setFiles(file('ä b.txt', 'first'))
      await question.waitFor({ state: 'hidden' })
      await until(async () => /^got ä b\.txt first$/m.test((await s.agent('ade browse read')).out), 'the file is there')
      const folder = await folderOf(s)
      const given = fs.readdirSync(folder, { recursive: true }).find(f => f.endsWith('ä b.txt'))
      assert.equal(fs.statSync(path.join(folder, given)).mode & 0o777, 0o600)

      await agent(s, 'ade browse click Many')
      const many = await chooser()
      assert.ok(many.isMultiple())
      await many.setFiles([file('a', '1'), file('b', '2')])
      await until(async () => /^got a 1 and b 2$/m.test((await s.agent('ade browse read')).out), 'both are there')

      // While the person looks for a file, another page comes and asks too.
      await agent(s, 'ade browse click One')
      const old = await chooser()
      await s.agent(`ade browse ${site.url}/upload?other`)
      await question.waitFor({ state: 'hidden' })
      await s.agent('ade browse click One')
      await question.waitFor()
      await old.setFiles(file('secret', 'for the first page'))
      await s.page.getByText('The file did not reach the page.').waitFor()
      assert.match((await agent(s, 'ade browse read')).out, /^nothing$/m)
      await question.waitFor()
      return s
    }),

    it('a page that wants a whole folder gets nothing, and the person and the agent hear it', async () => {
      const s = await browsing('/folder')
      const { out } = await s.agent('ade browse click One')
      assert.match(out, /^It asks for a whole folder, and that does not work here\.$/m)
      await s.page.getByText('The page asks for a whole folder. That does not work here.').waitFor()
      assert.equal(await s.page.locator('#web-question').isVisible(), false)
      // The other field of the page still works.
      await agent(s, 'ade browse click Many')
      await s.page.locator('#web-question').getByText('The page asks for files.').waitFor()
      return s
    }),

    it('a field in a frame that has gone gets no file, and the person hears it', async () => {
      const s = await browsing('/framed')
      await drawn(s)
      const choose = async () => {
        const opens = s.page.waitForEvent('filechooser')
        await s.page.mouse.click(...await at(s, 50, 10))
        await s.page.locator('#web-question').getByRole('button', { name: 'Choose a file' }).click()
        return opens
      }
      const file = { name: 'a.txt', mimeType: 'text/plain', buffer: Buffer.from('mine') }
      const old = await choose()
      await agent(s, 'ade browse click Again')
      await old.setFiles(file)
      await s.page.getByText('The file did not reach the page.').waitFor()
      assert.match((await s.agent('ade browse read')).out, /^nothing$/m)
      await (await choose()).setFiles(file)
      await until(async () => /^got a\.txt mine$/m.test((await s.agent('ade browse read')).out), 'the new field takes it')
      return s
    }),
  ])
})
