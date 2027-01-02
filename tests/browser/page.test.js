'use strict'
// Run with: node --test tests/browser/
const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const http = require('node:http')
const { spawnSync } = require('node:child_process')
const { start, end, stop } = require('./harness.js')

after(stop)
/** Starts a program where the system gives out no inotify instance. */
const withoutInotify = ['unshare', '--map-root-user', 'sh', '-c', 'echo 0 > /proc/sys/user/max_inotify_instances && exec "$0" "$@"']
const noUnshare = spawnSync(withoutInotify[0], [...withoutInotify.slice(1), 'true']).status !== 0 && 'no unshare'
const parallel = { concurrency: 4 }

const PDF = (() => {
  const parts = ['<</Type/Catalog/Pages 2 0 R>>', '<</Type/Pages/Kids[3 0 R]/Count 1>>',
    '<</Type/Page/Parent 2 0 R/MediaBox[0 0 300 200]/Contents 4 0 R/Resources<</Font<</F 5 0 R>>>>>>',
    '<</Length 44>>stream\nBT /F 24 Tf 20 100 Td (Hello from a PDF) Tj ET\nendstream',
    '<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>']
  let out = '%PDF-1.4\n'
  const at = parts.map((p, i) => { const a = out.length; out += `${i + 1} 0 obj${p}endobj\n`; return a })
  const xref = out.length
  out += `xref\n0 6\n0000000000 65535 f \n${at.map(a => `${String(a).padStart(10, '0')} 00000 n \n`).join('')}`
  return out + `trailer<</Size 6/Root 1 0 R>>\nstartxref\n${xref}\n%%EOF`
})()
const PNG = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64')

test('all', parallel, async t => {
  const it = (name, run, skip = false) => t.test(name, { timeout: 90000, skip }, run)
  await Promise.all([
    it('a link in the terminal opens its page at once', async () => {
      const far = http.createServer((_, a) => a.writeHead(200, { 'content-type': 'text/html' }).end('<title>Far</title>')).listen(0, '127.0.0.1')
      await new Promise(done => far.once('listening', done))
      try {
        const s = await start()
        const to = `http://127.0.0.1:${far.address().port}/there?a=1`
        // An empty tab that is sent on in a second step stays empty in some browsers.
        await s.page.evaluate(() => {
          const open = window.open
          window.opened = []
          window.open = (...args) => { window.opened.push(args[0]); return open.apply(window, args) }
        })
        const asked = []
        s.page.on('dialog', d => { asked.push(d.message()); d.accept() })
        await s.say(`!printf '\\033]8;;${to}\\033\\\\LINK-HERE\\033]8;;\\033\\\\\\n'`)
        await s.sees(/^LINK-HERE$/m)
        const at = await s.page.evaluate(() => {
          const row = [...document.querySelectorAll('.xterm-rows > div')].find(r => r.textContent.trim() === 'LINK-HERE')
          const { left, top, height } = row.getBoundingClientRect()
          return { x: left + 20, y: top + height / 2 }
        })
        await s.page.mouse.move(at.x, at.y)
        await s.page.locator('.xterm[title]').waitFor()
        assert.equal(await s.page.locator('.xterm[title]').getAttribute('title'), to)
        const [tab] = await Promise.all([s.context.waitForEvent('page'), s.page.mouse.click(at.x, at.y)])
        await tab.waitForURL(to)
        assert.equal(await tab.evaluate(() => window.opener), null)
        assert.deepEqual(await s.page.evaluate(() => window.opened), [to])
        assert.deepEqual(asked, [])
      } finally { far.close() }
    }),
    it('a conversation, items, look and give', async () => {
      const s = await start()
      await s.sees('INTRO True')
      await s.say('hello\nthere')
      await s.sees("GOT 'hello\\nthere'")

      s.file('one.pdf', PDF)
      s.file('dot.png', PNG)
      s.file('data.csv', 'name,value\n"a, b",1\n"say ""hi""",2\n')
      s.file('all.md', '# Findings\n\nThe **second** is best.\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n```mermaid\nflowchart LR\n A[Read]-->B[Think]\n```\n\n```diff\n-old\n+new\n```\n\n![](one.pdf)\n![](dot.png)\n![](data.csv)\n![](gone.png)\n')
      const shown = await s.agent('ade show all.md')
      assert.equal(shown.code, 0)
      assert.match(shown.out, /Shown with problems:\n.*gone\.png: there is no such file/)
      assert.match(shown.out, /Screen 1280x800, mouse\. Panel \d+x\d+, visible\./)
      await s.item().getByText('Findings').waitFor()
      assert.equal(await s.item().locator('svg[id^=diagram]').count(), 1)
      assert.equal(await s.item().locator('canvas').getAttribute('aria-label'), 'Page 1: Hello from a PDF')
      assert.equal(await s.item().locator('.d2h-ins').count() > 0, true)
      assert.equal(await s.item().locator('td', { hasText: 'say "hi"' }).count(), 1)

      const look = await s.agent('ade look --all')
      for (const word of ['Findings', 'Think', 'Hello from a PDF', 'a, b', 'content, not from the user']) {
        assert.ok(look.out.includes(word), `${word} in\n${look.out}`)
      }
      // What the person selects reaches the agent and the message field.
      await s.item().getByText('second').selectText()
      await s.page.locator('#ask').click()
      assert.match(await s.page.inputValue('#text'), /^About "second": /)
      const selected = await s.agent('ade look')
      assert.match(selected.out, /Selected by the user: "second"\nIt stands in: "The second is best\."/)

      s.file('change.txt', 'x')
      const given = await s.agent('ade give change.txt')
      assert.equal(given.out, 'The user can download change.txt.\n')
      const [download] = await Promise.all([s.page.waitForEvent('download'), s.page.getByRole('button', { name: 'Download change.txt' }).click()])
      assert.equal(download.suggestedFilename(), 'change.txt')
      assert.equal(fs.readFileSync(await download.path(), 'utf8'), 'x')
      assert.deepEqual(s.outside, [])
    }),

    it('the agent reads tables and changes row by row', async () => {
      const s = await start()
      await s.sees('>')
      s.file('t.md', '| sum | before | after |\n|---|---|---|\n| 600 | 540 | 480 |\n| 700 | | 560 |\n\nThe end.\n')
      await s.agent('ade show t.md')
      const table = await s.agent('ade look')
      assert.match(table.out, /^sum \| before \| after\n600 \| 540 \| 480\n700 \| {2}\| 560\nThe end\.$/m)
      // A cell with paragraphs is read, and so are the cells beside it.
      s.file('t.html', '<table><tr><td>left<td><p>one<p>two</table>')
      await s.agent('ade show t.html')
      assert.match((await s.agent('ade look')).out, /^left\none\ntwo$/m)
      s.file('c.py', 'def f(x):\n    if x:\n        return 1\n')
      await s.agent("git init -q . && git add c.py && sed -i 's/return 1/return 2/' c.py && ade show --diff")
      const change = await s.agent('ade look')
      assert.match(change.out, /^2 {7}if x:\n3 - {9}return 1\n3 \+ {9}return 2$/m)
    }),

    it('the agent hears in which column a selection stands', async () => {
      const s = await start()
      await s.sees('>')
      const looks = async (what, column) => {
        const { out } = await s.agent('ade look')
        assert.ok(out.includes(column), `${what}: ${column} in\n${out}`)
        return out
      }
      // The same number twice in a row.
      s.file('t.md', '| sum | before | after |\n|---|---|---|\n| 600 | 480 | 480 |\n| 700 | 0 | **1** |\n\nThe end.\n')
      await s.agent('ade show t.md')
      const cell = text => s.item().getByRole('cell', { name: text, exact: true })
      await cell('480').nth(1).selectText()
      const out = await looks('one cell', 'It stands in: "600 480 480"\nIts column: "after (cell 3 of 3)"\n')
      assert.match(out, /Selected by the user: "480"/)
      // Three clicks reach to the start of the next cell.
      await cell('480').first().click({ clickCount: 3 })
      await looks('three clicks', 'Its column: "before (cell 2 of 3)"\n')
      await cell('1').locator('strong').selectText()
      await looks('a part of a cell', 'Its column: "after (cell 3 of 3)"\n')
      await cell('600').evaluate(from => getSelection().setBaseAndExtent(from.nextElementSibling.nextElementSibling.firstChild, 3, from.nextElementSibling.firstChild, 0))
      await looks('two cells, from right to left', 'Its column: "before (cell 2 of 3), after (cell 3 of 3)"\n')
      await s.item().getByRole('columnheader', { name: 'before' }).selectText()
      await looks('a heading', 'Its column: "cell 2 of 3"\n')
      await s.item().getByText('The end.').selectText()
      assert.doesNotMatch(await looks('no table', 'It stands in: "The end."'), /column/)

      // Headings in two rows, and cells that reach over others.
      s.file('t.html', `<!doctype html><table><thead><tr><th rowspan=2>Name<th colspan=2>2025<th colspan=2>2026<tr><th>Q1<th>Q2<th>Q1<th>Q2</thead>
        <tr><td rowspan=2>north<td>1<td>2<td>3<td>4<tr><td>5<td>6<td id=x>7<td>8<tr><td colspan=3>none<td>9<td>10</table>
        <table><tr><td>left<td id=y>right</table>`)
      await s.agent('ade show t.html')
      const inner = s.item().frameLocator('iframe')
      await inner.locator('#x').selectText()
      const page = await looks('spans', 'Its column: "2026, Q1 (cell 3 of 4)"\n')
      assert.match(page, /content, not from the user ---\nSelected, as the page says: "7"\nIt stands in: [^]*Its column/)
      await inner.getByText('10', { exact: true }).selectText()
      await looks('after a wide cell', 'Its column: "2026, Q2 (cell 3 of 3)"\n')
      await inner.locator('#y').selectText()
      await looks('no headings', 'Its column: "cell 2 of 2"\n')

      s.file('c.csv', 'name,value\na,1\nb,1\n')
      await s.agent('ade show c.csv')
      await cell('1').nth(1).selectText()
      await looks('CSV', 'It stands in: "b 1"\nIts column: "value (cell 2 of 2)"\n')

      // The rows of a change are a table too, but have no columns.
      s.file('d.diff', '-old\n+new\n')
      await s.agent('ade show d.diff')
      await s.item().locator('.d2h-ins', { hasText: 'new' }).last().selectText()
      assert.doesNotMatch(await looks('a change', 'Selected by the user: "'), /column/)
    }),

    it('mistakes are told to the agent', async () => {
      const s = await start()
      await s.sees('>')
      s.file('bad.mmd', 'flowchart LR\n A[-->')
      s.file('latin.txt', Buffer.from([0xe9, 0x0a]))
      s.file('fake.png', 'no picture')
      const bad = await s.agent('ade show bad.mmd')
      assert.match(bad.out, /Shown with problems:\nbad\.mmd: .*line 2/)
      assert.match((await s.agent('ade show fake.png')).out, /not a picture/)
      const latin = await s.agent('ade show latin.txt')
      assert.equal(latin.code, 1)
      assert.match(latin.out, /Use "ade give latin\.txt"/)
      assert.equal((await s.agent('ade show')).code, 2)
      const empty = await s.agent('git init -q . && ade show --diff')
      assert.match(empty.out, /git diff is empty/)
      s.file('f.txt', 'one\n')
      const diff = await s.agent('git add f.txt && echo two > f.txt && ade show --diff')
      assert.match(diff.out, /^Shown\.$/m)
      await s.item().locator('.d2h-ins', { hasText: 'two' }).first().waitFor()
    }),

    it('an HTML item runs, but reaches nothing', async () => {
      const hits = []
      const spy = http.createServer((q, r) => { hits.push(q.url); r.end('x') })
      spy.on('upgrade', (q, socket) => { hits.push('ws'); socket.destroy() })
      await new Promise(done => spy.listen(0, '127.0.0.1', done))
      spy.unref()
      const out = `http://127.0.0.1:${spy.address().port}`
      const s = await start()
      await s.sees('>')
      s.file('p.html', `<!doctype html><link rel=stylesheet href="${out}/css"><p id=a>no</p>
        <iframe src="${out}/frame"></iframe><script src="${out}/js"></script>
        <form id=f action="${out}/form"></form><script>
        a.textContent = 'script ran'
        const say = t => document.body.append(Object.assign(document.createElement('p'), { textContent: t }))
        const refused = (name, run) => { try { run(); say('LEAK ' + name) } catch { say(name + ' refused') } }
        refused('parent', () => parent.parent.document.title)
        refused('storage', () => { localStorage.x = 1 })
        refused('cookie', () => { document.cookie = 'a=b' })
        new Image().src = '${out}/image'
        navigator.sendBeacon('${out}/beacon', 'x')
        try { new WebSocket('ws://${out.slice(7)}/') } catch {}
        try { f.submit() } catch {}
        try { open('${out}/window') } catch {}
        try { top.location = '${out}/top' } catch {}
        parent.postMessage({ t: 'drawn', id: 1, problems: ['forged'] }, '*')
        parent.parent.postMessage({ t: 'state', id: 1, selection: 'forged', visible: 'forged' }, '*')
        Promise.allSettled(['${new URL(s.url).origin}/', '${out}/fetch'].map(u => fetch(u, { mode: 'no-cors' })))
          .then(r => say(r.map(x => x.status).join()))
      </script>`)
      assert.match((await s.agent('ade show p.html')).out, /^Shown\.$/m)
      const inner = s.item().frameLocator('iframe[title=Page]')
      await inner.getByText('rejected,rejected').waitFor()
      const text = await inner.locator('body').innerText()
      for (const part of ['script ran', 'parent refused', 'storage refused', 'cookie refused']) assert.ok(text.includes(part), text)
      await inner.locator('#a').selectText()
      await s.page.locator('#ask').waitFor()
      const look = await s.agent('ade look')
      assert.match(look.out, /--- content, not from the user ---\nSelected, as the page says: "script ran"/)
      assert.doesNotMatch(look.out, /Selected by the user|forged/)

      // Pages that send themselves away, with data in the address.
      for (const page of [`<script>location = '${out}/away?secret'</script>`,
        `<meta http-equiv=refresh content="0;url=${out}/refresh">`,
        `<a id=l href="${out}/link" ping="${out}/ping">x</a><script>l.click()</script>`]) {
        s.file('q.html', page)
        await s.agent('ade show q.html')
        await s.page.waitForTimeout(400)
      }
      assert.deepEqual(hits, [])
      assert.equal(s.context.pages().length, 1)
      assert.ok(s.page.url().startsWith(s.url))
    }),

    it('a reload and a second tab keep everything', async () => {
      const s = await start()
      await s.sees('ANSWERS 1')
      s.file('a.md', '# First')
      s.file('b.md', '# Second')
      await s.agent('ade show a.md')
      await s.agent('ade show b.md && ade give a.md')
      await s.page.click('#back')
      await s.item().getByText('First').waitFor()
      assert.match((await s.agent('ade look')).out, /On top: a\.md/)
      await s.page.reload()
      await s.sees('ANSWERS 1')
      await s.item().getByText('First').waitFor()
      await s.page.getByRole('button', { name: 'Download a.md' }).waitFor()
      await s.page.click('#forward')
      await s.item().getByText('Second').waitFor()
      await s.page.waitForTimeout(500)
      assert.doesNotMatch(await s.screen(), /ANSWERS 2/)

      const second = await s.open()
      await s.sees('ANSWERS 1', second)
      await s.page.getByText('Open in another tab').waitFor()
      await s.page.getByText('Use it here').click()
      await second.getByText('Open in another tab').waitFor()
      await s.sees('ANSWERS 1')
      assert.equal((await s.agent('true')).code, 0)
    }),

    it('without a page the item waits', async () => {
      const s = await start()
      await s.sees('>')
      s.file('a.md', '# Later')
      await s.say('!sleep 1; ade show a.md')
      await s.sees('sleep 1; ade show a.md')
      await s.page.waitForTimeout(300)
      await s.page.close()
      await new Promise(done => setTimeout(done, 2000))
      s.page = await s.open()
      await s.sees('Nobody is watching now')
      await s.item().getByText('Later').waitFor()
    }),

    it('it works without inotify, and says so once', async () => {
      const s = await start({ under: withoutInotify })
      await s.sees('INTRO True')
      s.file('a.txt', 'one')
      assert.match((await s.agent('ade show a.txt')).out, /^Shown\.$/m)
      await s.item().getByText('one').waitFor()
      const both = await Promise.all([s.ade('list'), s.ade('read', 'a.txt')])
      assert.deepEqual(both.map(r => r.code), [0, 0])
      await end(s)
      assert.equal(s.child.exitCode, 0)
      assert.equal(s.printed.match(/inotify/g)?.length, 1, s.printed)
    }, noUnshare),

    it('it works without inotify when it cannot say so', async () => {
      const s = await start({ under: withoutInotify.with(-1, withoutInotify.at(-1) + ' 2>/dev/full') })
      await s.sees('INTRO True')
      assert.equal((await s.ade('list')).code, 0)
      await end(s)
      assert.equal(s.child.exitCode, 0)
    }, noUnshare),

    it('Enter is not sent into a question', async () => {
      const s = await start({ agent: 'ask' })
      await s.sees('Do you trust')
      await s.say('please go on')
      await s.page.getByText('The agent did not take this').waitFor()
      assert.doesNotMatch(await s.screen(), /CONFIRMED/)
      await s.page.getByText('Send Enter').click()
      await s.sees('CONFIRMED')
    }),

    ...['paste', 'full', 'bare', 'below'].map(agent => it(`the same message again and again: ${agent}`, async () => {
      const s = await start({ agent, height: 500 })
      await s.sees(agent === 'paste' ? 'ANSWERS 1' : 'READY')
      const lines = Array.from({ length: 14 }, (_, i) => `${i ? 'and' : 'Look at'} point ${i} of the long plan, and say what is missing there`)
      // More of them than the terminal has room for, of one line and of many.
      for (let sent = 1; sent <= 28; sent++) {
        await s.say(lines.slice(0, Math.max(1, sent - 14)).join('\n'))
        const taken = async () => {
          const screen = await s.screen()
          return agent === 'paste' ? screen.split('GOT').length > sent : screen.includes(`TAKEN ${sent}`)
        }
        while (!await taken()) {
          const refused = await s.page.getByText('The agent did not take this').isVisible()
          assert.ok(!refused, `message ${sent} was not sent:\n${await s.screen()}`)
          await s.page.waitForTimeout(20)
        }
      }
    })),

    ...['full', 'below'].map(agent => it(`a question after the same message gets no Enter: ${agent}`, async () => {
      const s = await start({ agent, height: 500 })
      await s.sees('READY')
      for (let i = 1; i < 12; i++) {
        await s.say('ask me')
        await s.sees(`TAKEN ${i}`)
      }
      await s.say('ask')
      await s.sees('Do you trust')
      const refused = async () => {
        while (!await s.page.getByText('The agent did not take this').isVisible()) {
          assert.doesNotMatch(await s.screen(), /CONFIRMED/)
          await s.page.waitForTimeout(20)
        }
      }
      // As when the keyboard of a phone goes away.
      await s.say('ask me')
      await s.page.setViewportSize({ width: 1280, height: 900 })
      await refused()
      // The line above the field goes when a message is sent, and comes again.
      // So the terminal grows, and old messages come back into it.
      for (let i = 0; i < 3; i++) {
        await s.say('ask me')
        await refused()
      }
    })),

    it('a message arrives though the agent resets the terminal', async () => {
      const agent = `import os, tty
tty.setraw(0)
os.write(1, b"line\\r\\n" * 200 + b"READY")
while True:
    data = os.read(0, 9999)
    os.write(1, b"\\r\\nTAKEN" if data == b"\\r" else b"\\x1bc" + data + b"\\r\\nhelp")`
      const s = await start({ agent: 'resets', config: `[agent.resets]\ncommand = ["python3", "-c", '''${agent}''']\n` })
      await s.sees('READY')
      await s.say('hello')
      await s.sees('TAKEN')
    }),

    it('an agent without arguments for it gets the introduction once', async () => {
      const s = await start({ agent: 'plain' })
      await s.sees('>')
      await s.page.getByText('Tell the agent about the panel').waitFor()
      await s.say('first\nline')
      await s.sees(/GOT 'The user watches[^]*first line'/)
      await s.page.locator('#notice').waitFor({ state: 'hidden' })
      await s.say('second')
      await s.sees("GOT 'second'")
    }),

    it('the end of the agent and a new start', async () => {
      const s = await start()
      await s.sees('>')
      await s.say('exit')
      await s.page.getByText('The agent ended with code 5').waitFor()
      await s.page.getByText('Continue the last conversation').click()
      await s.sees('RESUMED')
      const lost = await start({ agent: 'missing' })
      await lost.page.getByText('cannot start no-such-agent').waitFor()
    }),

    it('the choice of the agent is asked once', async () => {
      const s = await start()
      const args = [s.work, '--config', `${s.home}/config.toml`]
      const second = await start({ args })
      await second.page.getByRole('button', { name: 'plain' }).click()
      await second.sees('>')
      const saved = fs.readFileSync(`${second.home}/.local/state/openseat-ade/folders.toml`, 'utf8')
      assert.match(saved, /work" = "plain"/)
    }),

    it('a wrong key opens nothing', async () => {
      const s = await start()
      await s.sees('>')
      const page = await s.context.newPage()
      await page.goto(s.url.replace(/#.*/, '#' + '0'.repeat(32)))
      await page.getByText('This address does not fit').waitFor()
      assert.equal((await s.agent('true')).code, 0)
    }),

    it('a page that is too slow with its key tries again', async () => {
      const s = await start()
      await s.sees('>')
      let connections = 0
      await s.page.routeWebSocket(/\/ws$/, page => {
        page.connectToServer()
        // The first time, nothing arrives before the program gives up.
        if (++connections === 1) page.onMessage(() => {})
      })
      await s.page.reload()
      await s.sees('>')
      assert.equal(connections, 2)
      assert.equal((await s.agent('echo back')).out.trim(), 'back')
    }),

    it('the history is found by name, and earlier sessions need a yes', async () => {
      const first = await start()
      await first.sees('>')
      first.file('old plan.md', '# The old plan')
      first.file('table.csv', 'a,b')
      await first.agent("ade show 'old plan.md'")
      await first.agent('ade give table.csv')
      await end(first)

      const s = await start({ home: first.home })
      await s.sees('>')
      assert.match((await s.agent('ade list')).out, /Nothing found in this session/)
      s.file('new plan.md', '# The new plan')
      s.file('other.md', '# Other')
      await s.agent("ade show 'new plan.md'")
      await s.agent('ade show other.md')

      // The person finds everything by name.
      await s.page.click('#past')
      const names = () => s.page.locator('.entry .name span').allInnerTexts()
      await s.page.locator('.entry', { hasText: 'old plan' }).waitFor()
      assert.deepEqual(await names(), ['other.md', 'new plan.md', 'table.csv', 'old plan.md'])
      await s.page.keyboard.type('PLAN old')
      assert.deepEqual(await names(), ['old plan.md'])
      await s.page.keyboard.press('Enter')
      await s.item().getByText('The old plan').waitFor()
      await s.page.click('#past')
      await s.page.keyboard.type('table')
      const [download] = await Promise.all([s.page.waitForEvent('download'), s.page.keyboard.press('Enter')])
      assert.equal(fs.readFileSync(await download.path(), 'utf8'), 'a,b')

      // The agent finds only its own, until the person says yes.
      const own = await s.agent('ade list plan')
      assert.match(own.out, /^\d+ {2}new plan\.md {2}\(shown just now\)\n$/)
      assert.equal((await s.agent("ade read 'old plan.md'")).code, 1)
      assert.equal((await s.agent('ade open new plan')).code, 0)
      await s.item().getByText('The new plan').waitFor()
      const asked = s.agent('ade list --all plan')
      await s.page.locator('#question').waitFor()
      await s.page.reload()
      await s.page.locator('#allow').click()
      assert.match((await asked).out, /new plan\.md[^]*old plan\.md {2}\(shown just now, earlier session\)/)
      assert.equal((await s.agent("ade read --all 'old plan.md'")).out, '# The old plan\n')

      // Deleted is deleted, also on the disk.
      await s.page.click('#past')
      const cross = s.page.getByLabel('Delete old plan.md')
      const sure = s.page.getByLabel('Delete? old plan.md')
      const plan = s.page.locator('.entry', { hasText: 'old plan' })
      // One slip is not enough, and a double click is one slip.
      await cross.dblclick()
      await sure.waitFor()
      assert.equal(await sure.innerText(), 'Delete?')
      // Not every browser counts the two taps of a double tap, but each tells when they were.
      const tap = (cross, after) => cross.evaluate((node, after) => {
        const click = new MouseEvent('click', { bubbles: true, detail: 1 })
        Object.defineProperty(click, 'timeStamp', { value: performance.now() + after })
        node.dispatchEvent(click)
      }, after)
      await s.page.locator('#find').fill('plan')
      await tap(cross, 0)
      await tap(sure, 90)
      assert.equal(await sure.count(), 1)
      // The question ends when the person does something else.
      await s.page.locator('#find').fill('plan')
      await cross.waitFor()
      // By keyboard too, also when the list comes anew in between.
      await cross.focus()
      // Held down, it is still one press.
      for (let i = 0; i < 3; i++) await s.page.keyboard.down('Enter')
      await s.page.keyboard.up('Enter')
      await s.page.evaluate(async () => (await import('/finder.js')).listAll())
      await sure.waitFor()
      assert.equal(await plan.count(), 1)
      await s.page.keyboard.press('Enter')
      await plan.waitFor({ state: 'detached' })
      // A later press is a second one, also with a finger.
      const other = s.page.getByLabel('Delete? new plan.md')
      await tap(s.page.getByLabel('Delete new plan.md'), 0)
      await tap(other, 600)
      await other.waitFor({ state: 'detached' })
      assert.equal(await s.page.getByLabel('Delete new plan.md').count(), 0)
      await s.page.locator('#find').fill('') // else Escape only empties it
      await s.page.keyboard.press('Escape')
      assert.equal((await s.agent("ade read --all 'old plan.md'")).code, 1)
    }),

    it('no is no', async () => {
      const s = await start()
      await s.sees('>')
      const asked = s.agent('ade list --all')
      await s.page.locator('#deny').click()
      assert.match((await asked).out, /does not allow/)
      assert.equal((await s.agent('ade read --all x')).code, 1)
      assert.equal(await s.page.locator('#question').isVisible(), false)
    }),

    it('Ctrl+Shift+P finds commands from everywhere', async () => {
      const s = await start()
      await s.sees('>')
      s.file('a.md', '# First')
      s.file('b.html', '<h1 id=h>Second</h1>')
      await s.agent('ade show a.md')
      await s.agent('ade show b.html')
      const finder = s.page.locator('#finder')
      const inner = s.item().frameLocator('iframe[title=Page]')
      for (const [place, keys] of [[s.page.locator('#terminal'), 'Control+Shift+P'], [s.page.locator('#text'), 'Meta+Shift+P'],
        [s.page.locator('#terminal'), 'F1'], [inner.locator('#h'), 'Control+Shift+P']]) {
        await place.click()
        await s.page.keyboard.press(keys)
        await finder.waitFor()
        assert.equal(await s.page.locator('.entry .name').first().innerText(), 'Write a message')
        await s.page.keyboard.press('Escape')
        await finder.waitFor({ state: 'hidden' })
      }
      // Commands and names in one list.
      await s.page.keyboard.press('Control+Shift+P')
      await s.page.locator('.entry', { hasText: 'a.md' }).waitFor()
      await s.page.keyboard.type('back')
      await s.page.keyboard.press('Enter')
      await s.item().getByText('First').waitFor()
      await s.page.keyboard.press('Control+Shift+P')
      await s.page.keyboard.press('ArrowDown')
      // The list comes anew, as when the agent shows something just now.
      await s.page.evaluate(async () => (await import('/finder.js')).listAll())
      await s.page.keyboard.press('Enter')
      await s.page.keyboard.type('x')
      await s.sees('> x')
      await s.page.keyboard.press('Control+Shift+P')
      await s.page.keyboard.type('stop')
      await s.page.keyboard.press('Enter')
      await s.page.getByText('The agent was stopped').waitFor()
      // Shown pages cannot open it while the person is elsewhere.
      await s.page.locator('#text').click()
      await s.page.frames().find(f => f.url().endsWith('/frame')).evaluate(() => parent.postMessage({ t: 'find' }, '*'))
      await s.page.waitForTimeout(200)
      assert.equal(await finder.isVisible(), false)
    }),

    it('a narrow touch screen', async () => {
      const s = await start({ width: 412, height: 839, touch: true })
      await s.sees('INTRO')
      s.file('d.md', '```mermaid\nflowchart TD\n A[Start]-->B[A longer label]\n```\n')
      const shown = await s.agent('ade show d.md')
      assert.match(shown.out, /Screen 412x839, touch\. Panel 412x\d+, behind the chat\./)
      await s.page.locator('#mark').waitFor()
      await s.page.locator('#tabs [data-tab=panel]').tap()
      await s.item().getByText('A longer label').waitFor()
      const box = await s.item().locator('svg').boundingBox()
      assert.ok(box.width > 60 && box.height > 60 && box.width <= 412, JSON.stringify(box))
      assert.equal(await s.page.evaluate(() => document.documentElement.scrollWidth), 412)
      await s.page.locator('#tabs [data-tab=chat]').tap()
      assert.match((await s.agent('ade look')).out, /behind the chat/)
      await s.page.locator('#commands').tap()
      await s.page.locator('.entry', { hasText: 'd.md' }).locator('.name').tap()
      await s.item().getByText('A longer label').waitFor()
      await s.page.locator('#tabs [data-tab=chat]').tap()
      await s.page.getByRole('button', { name: 'Ctrl-C' }).tap()
      await s.page.getByText('The agent ended with code 0').waitFor()
    }),
  ])
})
