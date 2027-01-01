'use strict'
// Data that goes along with a page. The page asks for it and loads nothing.
const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const { execFileSync } = require('node:child_process')
const http = require('node:http')
const { firefox, start, stop } = require('./harness.js')

after(stop)

const python = (() => {
  try { return !!execFileSync('python3', ['-V']) } catch { return false }
})()

/** Bytes that follow from their place, so that the page can check them itself. */
const bytes = length => Buffer.from(Uint8Array.from({ length }, (_, i) => i * 7 % 251))
const SAY = `const say = t => document.body.append(Object.assign(document.createElement('p'), { textContent: t }))
  const whole = b => b instanceof ArrayBuffer && b.byteLength + (new Uint8Array(b).every((x, i) => x === i * 7 % 251) ? ' right' : ' WRONG')`
const page = script => `<!doctype html><body><script>${SAY}</script><script type=module>${script}</script>\n`

test('data', { concurrency: 3 }, async t => {
  const it = (name, skip, run) => t.test(name, { timeout: 90000, skip }, run)
  await Promise.all([
    it('data reaches the page, twice and again later', false, async () => {
      const s = await start()
      await s.sees('>')
      s.file('a.bin', bytes(300001))
      s.file('it is "b".bin', bytes(5))
      s.file('empty', '')
      s.file('p.html', page(`
        const [one, two, b, none] = await Promise.all(['a.bin', 'a.bin', 'it is "b".bin', 'empty'].map(ade.data))
        new Uint8Array(one).fill(0)
        say([whole(two), whole(await ade.data('a.bin')), whole(b), whole(none)].join())`))
      const inner = s.item().frameLocator('iframe[title=Page]')
      const right = inner.getByText('300001 right,300001 right,5 right,0 right', { exact: true })
      assert.match((await s.agent(`ade show p.html a.bin 'it is "b".bin' empty`)).out, /^Shown\.$/m)
      await right.waitFor()

      // The text of the entry is the page alone.
      const read = await s.agent('ade read p.html > out; cmp out p.html')
      assert.equal(read.code, 0, read.out)

      // The next item gets nothing of it, not even by the same name.
      s.file('q.html', page(`await ade.data('a.bin').then(() => say('LEAK'), e => say('refused: ' + e.message))`))
      assert.match((await s.agent('ade show q.html')).out, /^Shown with problems:\n.*"a\.bin"/m)
      await inner.getByText('refused: "a.bin" was not given').waitFor()
      await s.page.click('#back')
      await right.waitFor()
      await s.page.reload()
      await right.waitFor()
      assert.match((await s.agent('ade open p.html')).out, /^Shown\.$/m)
      await right.waitFor()
      assert.deepEqual(s.outside, [])
    }),

    it('a missing name is a problem', false, async () => {
      const s = await start()
      await s.sees('>')
      s.file('a.bin', bytes(9))
      // The second is asked for only after the first has come.
      s.file('p.html', page(`
        await ade.data('a.bin')
        ade.data('b.bin').catch(() => {})
        ade.data('b.bin').catch(() => {})
        ade.data('two\\nlines').catch(() => {})
        await ade.data('../work/a.bin').catch(() => {})
        await ade.data('${s.work}/a.bin').catch(() => say('all refused'))`))
      const { out, code } = await s.agent('ade show p.html a.bin')
      assert.equal(code, 0)
      assert.match(out, /^Shown with problems:$/m)
      assert.equal(out.match(/"b\.bin" was not given/g).length, 1, out)
      assert.match(out, /"two\\nlines" was not given/)
      await s.item().frameLocator('iframe').getByText('all refused').waitFor()

      // A page inside Markdown has no data, and holds nothing up.
      s.file('q.html', page(`ade.data('dot.csv').then(() => say('LEAK'), () => say('none here'))`))
      s.file('dot.csv', 'a,b\n')
      s.file('all.md', '![](q.html)\n![](dot.csv)\n![](q.html)\n\nThe end')
      await s.agent('ade show all.md')
      for (const n of [0, 1]) await s.item().frameLocator('iframe').nth(n).getByText('none here').waitFor()
    }),

    it('news from the page is not taken for the answer to a question', false, async () => {
      const s = await start()
      await s.sees('>')
      s.file('a.bin', bytes(9))
      // As when the person scrolls just then. The second name is asked for only after the first has come.
      s.file('p.html', page(`onload = () => {
        ade.data('a.bin').then(() => ade.data('b.bin')).catch(() => {})
        for (let i = 0; i < 20; i++) parent.postMessage({ t: 'state', y: i, height: 1, visible: '', all: '', selection: '', around: '' }, '*')
      }`))
      assert.match((await s.agent('ade show p.html a.bin')).out, /^ade\.data: "b\.bin" was not given$/m)
    }),

    it('a name that is missed later is told by ade look', false, async () => {
      const s = await start()
      await s.sees('>')
      s.file('p.html', page(`
        say('drawn')
        onclick = () => ade.data('late.bin').catch(() => say('refused'))`))
      assert.match((await s.agent('ade show p.html')).out, /^Shown\.$/m)
      const inner = s.item().frameLocator('iframe')
      assert.doesNotMatch((await s.agent('ade look')).out, /Problem/)
      await inner.getByText('drawn').click()
      await inner.getByText('refused').waitFor()
      assert.match((await s.agent('ade look')).out, /^Problem: ade\.data: "late\.bin" was not given$/m)
      s.file('a.md', '# After')
      await s.agent('ade show a.md')
      assert.doesNotMatch((await s.agent('ade look')).out, /Problem/)
    }),

    it('a page that writes itself anew stays in contact', false, async () => {
      const s = await start()
      await s.sees('>')
      s.file('a.bin', bytes(9))
      const anew = `document.open(); document.write('<!doctype html><title>x</title><p id=new>written anew<p id=more>more'); document.close()`
      for (const [name, script] of Object.entries({
        'when loaded': `onload = () => { ${anew}; ask() }`,
        'without the end': `onload = () => { document.write('<p id=new>written anew<p id=more>more</p>'); ask() }`,
        'empty at first': `onload = () => { document.open(); ask().then(() => { document.write('<p id=new>written anew<p id=more>more</p>'); document.close() }) }`,
        'twice': `onload = () => { ${anew}; ${anew}; ask() }`,
        'with an open question': `onload = () => { ask(); ${anew} }`,
        // The answer to the question before must not count for the page after.
        'when its data has come': `onload = () => ade.data('a.bin').then(() => { ${anew}; ask() })`,
      })) {
        s.file('p.html', `<!doctype html><body><p>old<script>${SAY}
          const ask = async () => { const b = whole(await ade.data('a.bin')); return ade.data('b.bin').catch(() => setTimeout(() => say(b))) }
          ${script}</script>`)
        const before = Date.now()
        const { out } = await s.agent('ade show p.html a.bin')
        const took = Date.now() - before
        assert.match(out, /^ade\.data: "b\.bin" was not given$/m, name)
        assert.ok(took < 5000, `${name}: ${took} ms`)
        const inner = s.item().frameLocator('iframe')
        await inner.getByText('9 right').waitFor({ timeout: 5000 })
        // What the person selects there still arrives by itself.
        await inner.locator('#new').selectText()
        await s.page.locator('#ask').waitFor({ timeout: 5000 })
        assert.match((await s.agent('ade look')).out, /Selected, as the page says: "written anew"[^]*^more$/m, name)
      }
    }),

    it('wrong use shows nothing', false, async () => {
      const s = await start()
      await s.sees('>')
      s.file('a.md', '# First')
      s.file('p.html', page(''))
      s.file('x.bin', bytes(9))
      await s.agent('mkdir other; cp x.bin other; head -c 20000000 /dev/zero > big; head -c 20000000 /dev/zero > big2')
      await s.agent('ade show a.md')
      for (const [command, code, why] of [
        ['ade show a.md x.bin', 2, /only a \.html page takes data/],
        ['ade show p.html x.bin other/x.bin', 2, /two files are named x\.bin/],
        ['ade show p.html gone.bin', 1, /cannot read gone\.bin: there is no such file/],
        ['ade show p.html big big2', 1, /together the files are over 32 MB/],
      ]) {
        const answer = await s.agent(command)
        assert.equal(answer.code, code, answer.out)
        assert.match(answer.out, why)
      }
      assert.match((await s.agent('ade look')).out, /On top: a\.md/)
    }),

    it('data opens no way out', false, async () => {
      const hits = []
      const spy = http.createServer((q, r) => {
        hits.push(q.url)
        r.setHeader('access-control-allow-origin', '*')
        r.end('x')
      })
      spy.on('upgrade', (q, socket) => { hits.push('ws'); socket.destroy() })
      await new Promise(done => spy.listen(0, '127.0.0.1', done))
      spy.unref()
      const out = `http://127.0.0.1:${spy.address().port}`
      const s = await start()
      await s.sees('>')
      s.file('secret.bin', 'SECRET')
      s.file('p.html', page(`
        const bytes = await ade.data('secret.bin')
        const text = new TextDecoder().decode(bytes)
        const to = name => '${out}/' + name + '?' + text
        const refused = async (name, run) => { try { await run(); say('LEAK ' + name) } catch { say(name + ' refused') } }
        await refused('fetch', () => fetch(to('fetch'), { method: 'POST', body: bytes, mode: 'no-cors' }))
        await refused('import', () => import(to('import')))
        await refused('module', () => new Promise((done, fail) =>
          document.head.append(Object.assign(document.createElement('script'), { src: to('script'), onload: done, onerror: fail }))))
        await refused('worker', () => new Promise((done, fail) => {
          const code = 'fetch("' + to('worker') + '", { mode: "no-cors" }).then(() => postMessage(1), () => postMessage(0))'
          const w = new Worker(URL.createObjectURL(new Blob([code])))
          w.onmessage = e => e.data ? done() : fail()
          w.onerror = fail
        }))
        await refused('source', () => new Promise((done, fail) => Object.assign(new EventSource(to('source')), { onopen: done, onerror: fail })))
        try { new WebSocket(to('ws').replace('http', 'ws')) } catch {}
        navigator.sendBeacon(to('beacon'), bytes)
        new Image().src = to('image')
        document.body.style.background = 'url(' + to('css') + ')'
        for (const link of ['preload', 'prefetch', 'dns-prefetch', 'preconnect', 'stylesheet'])
          document.head.append(Object.assign(document.createElement('link'), { rel: link, href: to(link), as: 'image' }))
        // A page of its own inside has the same limits.
        const frame = src => document.body.append(Object.assign(document.createElement('iframe'), src))
        frame({ src: to('frame') })
        frame({ srcdoc: '<img src="' + to('inner') + '"><script>fetch("' + to('innerfetch') + '").catch(() => {})<\\/script>' })
        document.body.append(Object.assign(document.createElement('form'), { id: 'f', method: 'post', action: to('form') }))
        try { f.submit() } catch {}
        try { open(to('window')) } catch {}
        try { top.location = to('top') } catch {}
        // The page of the ADE knows no such message, and the frame answers only the page of the item.
        parent.parent.postMessage({ t: 'data', name: 'secret.bin', bytes }, '*')
        const nosy = 'onmessage = e => parent.postMessage("LEAK", "*"); parent.parent.postMessage({ t: "data", name: "secret.bin", n: 0 }, "*")'
        addEventListener('message', e => { if (e.data === 'LEAK') say('LEAK to a stranger') })
        frame({ srcdoc: '<script>' + nosy + '<\\/script>' })
        onclick = () => { location = to('away'); say('tried to leave') }
        say('all tried')`))
      const inner = s.item().frameLocator('iframe[title=Page]')
      const shown = s.agent('ade show p.html secret.bin')
      await inner.getByText('all tried').waitFor()
      const text = await inner.locator('body').innerText()
      for (const name of ['fetch', 'import', 'module', 'worker', 'source']) assert.ok(text.includes(`${name} refused`), text)
      assert.ok(!text.includes('LEAK'), text)
      await inner.getByText('all tried').click()
      // Firefox stays where it is; others leave for an error of the browser.
      if (firefox) await inner.getByText('tried to leave').waitFor()
      else await inner.getByText('all tried').waitFor({ state: 'detached' })
      await shown
      s.file('a.md', '# After')
      await s.agent('ade show a.md')
      await s.item().getByText('After').waitFor()
      assert.deepEqual(hits, [])
      assert.equal(s.context.pages().length, 1)
      assert.ok(s.page.url().startsWith(s.url))

      const header = async path => (await s.context.request.get(new URL(path, s.url).href)).headers()['content-security-policy']
      assert.equal(await header('/frame'), "sandbox allow-scripts; default-src 'none'; " +
        "script-src 'unsafe-inline' 'wasm-unsafe-eval' blob:; worker-src blob:; style-src 'unsafe-inline'; " +
        "img-src data: blob:; font-src data:; media-src data: blob:; frame-ancestors 'self'; base-uri 'none'; form-action 'none'")
    }),

    it('a million points without a graphics card', false, async () => {
      const s = await start()
      await s.sees('>')
      const points = Float32Array.from({ length: 2e6 }, (_, i) => Math.sin(i * i))
      s.file('points.f32', Buffer.from(points.buffer))
      s.file('p.html', `<canvas width=700 height=500 role=img></canvas><script type=module>
        const p = new Float32Array(await ade.data('points.f32'))
        const c = document.querySelector('canvas'), to = c.getContext('2d'), picture = to.createImageData(700, 500)
        const dots = new Uint32Array(picture.data.buffer)
        for (let i = 0; i < p.length; i += 2) dots[((1 - p[i + 1]) * 249 | 0) * 700 + ((p[i] + 1) * 349 | 0)] = 0xffcc661a
        to.putImageData(picture, 0, 0)
        c.setAttribute('aria-label', p.length / 2 + ' points, ' + dots.filter(Boolean).length + ' dots')
      </script>`)
      assert.match((await s.agent('ade show p.html points.f32')).out, /^Shown\.$/m)
      await s.item().frameLocator('iframe').locator('canvas[aria-label]').waitFor()
      assert.match((await s.agent('ade look --all')).out, /1000000 points, \d{5,} dots/)
    }),

    it('Python hands over arrays', !python && 'not installed', async () => {
      const s = await start()
      await s.sees('>')
      s.file('p.html', page(`
        const f = new Float32Array(await ade.data('x')), b = new Uint8Array(await ade.data('steps'))
        say([...f, '|', ...b].join(' '))`))
      s.file('code', 'from array import array\npage = open("p.html").read()\n' +
        'view(page, "both", data={"x": array("f", [1.5, -2]), "steps": memoryview(bytes(range(10)))[1::3]})')
      const run = s.agent('ade run py - < code')
      await s.page.locator('#allow').click()
      const { out, code } = await run
      assert.equal(code, 0, out)
      assert.match(out, /In the panel: both$/m)
      await s.item().frameLocator('iframe').getByText('1.5 -2 | 1 4 7', { exact: true }).waitFor()

      for (const [data, why] of [['{"x": [1, 2]}', /TypeError/], ['{"x": bytes(70 << 20)}', /ValueError: .*64 MB/]]) {
        s.file('code', `view(page, "bad", data=${data})`)
        const bad = await s.agent('ade run py - < code')
        assert.equal(bad.code, 1)
        assert.match(bad.out, why)
        assert.doesNotMatch(bad.out, /In the panel/)
      }
      // The panel still hears the console.
      s.file('code', 'view("still here", "text")')
      assert.match((await s.agent('ade run py - < code')).out, /In the panel: text$/m)

      // The last message begins before the prompt, but the rest of it comes late.
      s.file('code', `import socket, threading, time
def late(s, data):
    plain = super(socket.socket, s).sendall
    plain(data[:9])
    threading.Thread(target=lambda: (time.sleep(2), plain(data[9:]))).start()
socket.socket.sendall = late`)
      const slow = await s.agent('ade run py - < code')
      assert.equal(slow.code, 0, slow.out)
    }),
  ])
})
