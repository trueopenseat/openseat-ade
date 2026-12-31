'use strict'
// The conversation in place of the terminal, with a stand-in for an agent.
const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const http = require('node:http')
const path = require('node:path')
const { start, end, stop } = require('./harness.js')

after(stop)

const agent = path.join(__dirname, 'acp.py')
const config = ['chat load', 'joined load joined', 'again resume', 'fresh', 'prompt prompt', 'version version', 'signin signin', 'garbage garbage', 'stuck stuck']
  .map(line => {
    const [name, ...args] = line.split(' ')
    return `[agent.${name}]\ncommand = ["python3", "${agent}", ${args.map(a => `"${a}"`)}]\nchat = "acp"\n`
  }).join('') +
  '[agent.nowhere]\ncommand = ["no-such-agent"]\nchat = "acp"\n' +
  // A wrapper that does not pass its end on.
  `[agent.wrapped]\ncommand = ["sh", "-c", "python3 ${agent}; true"]\nchat = "acp"\n`

/** Starts a session and trusts the folder. */
async function chat({ trust = true, agent = 'chat', ...more } = {}) {
  const s = await start({ agent, config, ...more })
  s.talk = s.page.locator('#talk')
  s.last = s.page.locator('#talk .text').last()
  s.ready = () => s.page.locator('#send:enabled').waitFor()
  s.asks = s.page.locator('#talk .question.open')
  s.received = () => fs.readFileSync(path.join(s.home, 'received.log'), 'utf8').trim().split('\n').map(l => JSON.parse(l))
  if (trust) {
    await s.page.getByRole('button', { name: `Yes, start ${agent}` }).click()
  }
  return s
}

const exists = pid => {
  try {
    process.kill(pid, 0)
    // One that has ended, but whose parent has not looked yet, is gone too.
    return !/^State:\s+Z/m.test(fs.readFileSync(`/proc/${pid}/status`, 'utf8'))
  } catch { return false }
}

test('a chat', { concurrency: 4 }, async t => {
  /** Ends the sessions of a test with it: the system gives all programs
   *  together only a few watchers of folders. */
  const it = (name, run) => t.test(name, { timeout: 90000 }, async () => {
    const mine = []
    try {
      await run(async options => {
        const s = await chat(options)
        mine.push(s)
        return s
      })
    } finally {
      await Promise.all(mine.map(end))
    }
  })
  await Promise.all([
    it('a message gets an answer, and the panel works', async chat => {
      const s = await chat()
      await s.ready()
      assert.equal(await s.page.locator('#terminal').isVisible(), false)
      await s.say('hello\nthere')
      await s.talk.locator('strong', { hasText: 'hello' }).waitFor()
      await s.ready()
      assert.equal(await s.talk.locator('.user').innerText(), 'hello\nthere')
      assert.equal(await s.talk.locator('.text').count(), 1)
      // The introduction goes along once, and is not shown.
      await s.say('more')
      await s.talk.locator('strong', { hasText: 'more' }).waitFor()
      const prompts = s.received().filter(m => m.method === 'session/prompt').map(m => m.params.prompt)
      assert.match(prompts[0][0].text, /^The user watches a panel.*ade\. This note is from the program, not from the user\.$/)
      assert.equal(prompts[0][1].text, 'hello\nthere')
      assert.deepEqual(prompts[1].map(p => p.text), ['more'])
      assert.doesNotMatch(await s.talk.innerText(), /watches/)

      s.file('a.md', '# Findings')
      await s.ready()
      await s.say('!!ade show a.md && ade look')
      await s.item().getByText('Findings').waitFor()
      await s.last.getByText(/On top: a\.md[^]*code 0/).waitFor()
      await s.ready()
      await s.say('!!echo "1 + 1" | ade run py -')
      await s.page.locator('#allow').click()
      await s.last.getByText(/code \d/).waitFor()
      assert.deepEqual(s.outside, [])
    }),

    it('an agent that takes a system prompt gets the introduction there', async chat => {
      const s = await chat({ agent: 'prompt' })
      await s.ready()
      const opened = s.received().find(m => m.method === 'session/new').params
      assert.equal(opened.systemPrompt.mode, 'append')
      assert.match(opened.systemPrompt.content[0].text, /^The user watches/)
      assert.equal(opened.cwd, s.work)
    }),

    it('a new folder is asked about once', async chat => {
      const s = await chat({ trust: false })
      await s.page.getByText('Do you trust this folder?').waitFor()
      assert.equal(await s.page.getByText('Continue the last conversation').isVisible(), false)
      await s.page.reload()
      await s.page.getByRole('button', { name: 'No', exact: true }).click()
      await s.page.getByText('chat was not started').waitFor()
      // Another size of the page is no yes.
      await s.page.setViewportSize({ width: 1000, height: 700 })
      assert.equal(fs.existsSync(path.join(s.home, 'received.log')), false)
      // An agent with a terminal needs no such question.
      await s.page.getByRole('button', { name: 'Another agent' }).click()
      await s.page.getByRole('button', { name: 'Start paste' }).click()
      await s.sees('INTRO True')
      await s.say('exit')
      await s.page.getByRole('button', { name: 'Another agent' }).click()
      await s.page.getByRole('button', { name: 'Start chat', exact: true }).click()
      await s.page.getByRole('button', { name: 'Yes, start chat' }).click()
      await s.ready()
      await end(s)
      const again = await chat({ trust: false, home: s.home, agent: 'fresh' })
      await again.ready()
      assert.equal(await again.page.locator('#cover').isVisible(), false)
      assert.equal(fs.statSync(path.join(s.home, '.local/state/openseat-ade/chats.toml')).mode & 0o777, 0o600)
    }),

    it('a question waits, and shows what is really asked', async chat => {
      const s = await chat()
      await s.ready()
      await s.say('!echo ran > proof \u202e#')
      await s.asks.waitFor()
      const text = await s.asks.innerText()
      assert.ok(text.includes('echo ran > proof'), text)
      assert.match(text, /U\+202E/)
      assert.match(text, /The agent calls it[^]*Look around/)
      // Nothing is chosen, and Enter in the message field is no answer.
      await s.page.locator('#text').fill('yes')
      await s.page.locator('#text').press('Enter')
      assert.equal(await s.page.evaluate(() => document.activeElement.id), 'text')
      await s.page.reload()
      await s.asks.waitFor()
      assert.equal(fs.existsSync(path.join(s.work, 'proof')), false)
      const number = await s.asks.getAttribute('data-n')
      const answer = option => s.page.evaluate(async ([question, option]) =>
        (await import('/page.js')).send({ t: 'chat', do: 'answer', question, option }), [+number, option])
      await answer('always')
      await s.asks.getByRole('button', { name: 'Reject' }).click()
      await s.asks.waitFor({ state: 'detached' })
      await s.ready()
      // Too late.
      await answer('yes')
      await s.say('and now')
      await s.talk.locator('strong', { hasText: 'and now' }).waitFor()
      assert.equal(fs.existsSync(path.join(s.work, 'proof')), false)

      await s.ready()
      await s.say('!echo ran | tee proof')
      await s.asks.getByRole('button', { name: 'Allow once' }).click()
      await s.talk.locator('.tool', { hasText: 'done' }).waitFor()
      assert.equal(fs.readFileSync(path.join(s.work, 'proof'), 'utf8'), 'ran\n')
      const tool = s.talk.locator('.tool').last()
      await tool.locator('summary').click()
      await tool.getByText('echo ran | tee proof').waitFor()
      await tool.getByText('code 0').waitFor()

      await s.ready()
      await s.say('edit')
      await s.asks.waitFor()
      assert.match(await s.asks.innerText(), /\/work\/a\.txt:2/)
      assert.equal(await s.asks.locator('.gone').innerText(), '- two')
      assert.equal(await s.asks.locator('.new').innerText(), '+ 2')
    }),

    it('stop ends the turn', async chat => {
      const s = await chat()
      await s.ready()
      await s.say('!echo ran > proof')
      await s.asks.waitFor()
      await s.page.locator('#working').getByText('The agent waits for your answer').waitFor()
      assert.equal(await s.page.locator('#send').isVisible(), false)
      await s.page.locator('#halt').click()
      await s.asks.waitFor({ state: 'detached' })
      await s.talk.getByText('Stopped.').waitFor()
      await s.say('next')
      await s.talk.locator('strong', { hasText: 'next' }).waitFor()
      assert.equal(fs.existsSync(path.join(s.work, 'proof')), false)

      // What was typed meanwhile stays.
      await s.ready()
      await s.say('deaf')
      await s.page.getByText(/^Working, \d+ s/).waitFor()
      await s.page.locator('#halt').click()
      await s.page.locator('#text').fill('kept')
      await s.page.locator('#text').press('Enter')
      assert.equal(await s.page.inputValue('#text'), 'kept')
      await s.page.getByRole('button', { name: 'End the agent' }).click()
      await s.page.getByText('The agent was stopped').waitFor()
      assert.equal(await s.page.locator('#working').isVisible(), false)
    }),

    it('the last conversation can be continued', async chat => {
      const s = await chat()
      await s.ready()
      await s.say('remember me')
      await s.talk.locator('strong', { hasText: 'remember me' }).waitFor()
      await s.ready()
      await end(s)
      const next = await chat({ trust: false, home: s.home })
      await next.ready()
      assert.doesNotMatch(await next.talk.innerText(), /remember me/)
      await next.page.getByRole('button', { name: 'Continue the last conversation' }).click()
      await next.talk.locator('strong', { hasText: 'remember me' }).waitFor()
      assert.equal(await next.talk.locator('.user').innerText(), 'remember me')
      await next.ready()
      await next.say('crash')
      await next.page.getByText(/ended with code 4: out of luck/).waitFor()
      await next.page.locator('#notice').getByRole('button', { name: 'Continue the last conversation' }).click()
      await next.ready()
      assert.deepEqual(await next.talk.locator('.user').allInnerTexts(), ['remember me', 'crash'])
      // The introduction may come back in one piece with the message.
      const joined = await chat({ agent: 'joined' })
      await joined.ready()
      await joined.say('my first question')
      await joined.talk.locator('strong', { hasText: 'my first question' }).waitFor()
      await joined.ready()
      await end(joined)
      const more = await chat({ agent: 'joined', trust: false, home: joined.home })
      await more.page.getByRole('button', { name: 'Continue the last conversation' }).click()
      await more.talk.locator('strong', { hasText: 'my first question' }).waitFor()
      assert.equal(await more.talk.locator('.user').innerText(), 'my first question')
      // Without its messages, if the agent cannot send them.
      const other = await chat({ agent: 'again' })
      await other.ready()
      await other.say('crash')
      await other.page.getByRole('button', { name: 'Continue the last conversation' }).click()
      await other.talk.getByText('Earlier messages are not shown.').waitFor()
      // And not at all, if it cannot.
      const none = await chat({ agent: 'fresh' })
      await none.ready()
      await none.say('crash')
      await none.page.getByRole('button', { name: 'Start again' }).waitFor()
      assert.equal(await none.page.getByRole('button', { name: 'Continue the last conversation' }).count(), 0)
    }),

    it('the text of the agent is harmless', async chat => {
      const hits = []
      const spy = http.createServer((q, r) => { hits.push(q.url); r.end('x') })
      await new Promise(done => spy.listen(0, '127.0.0.1', done))
      spy.unref()
      const out = `http://127.0.0.1:${spy.address().port}`
      const s = await chat()
      await s.ready()
      s.file('answer.md', `# Title\n\n<script>document.title = 'taken'</script>\n\n<img src=x onerror="document.title = 'taken'">
<div style="position:fixed;inset:0">over all</div>\n\n![seen](${out}/picture)\n\n[bad](javascript:alert(1)) [data](data:text/html,x) [good](${out}/link "a title")
\n\`\`\`"onmouseover=x\n<b>code</b>\n\`\`\`\n\n| a | b |\n|---|:-:|\n| 1 | <i>2</i> |\n\n- [ ] open\n\n**bold** &amp; [ref]\n\n[ref]: ${out}/ref\n`)
      await s.say('file')
      await s.last.locator('h1').waitFor()
      await s.ready()
      const tags = await s.last.evaluate(n => [...n.querySelectorAll('*')].map(e => [e.localName, ...e.getAttributeNames()].join(' ')))
      const allowed = ['h1', 'p', 'strong', 'pre', 'code', 'table', 'thead', 'tbody', 'tr', 'th', 'td', 'ul', 'li',
        'a href title target rel', 'br', 'div class']
      assert.deepEqual(tags.filter(tag => !allowed.includes(tag)), [])
      const text = await s.last.innerText()
      for (const part of ['<script>', 'onerror', 'position:fixed', `${out}/picture`, '<b>code</b>', '<i>2</i>', 'bold & ref']) {
        assert.ok(text.includes(part), `${part} in\n${text}`)
      }
      assert.deepEqual(await s.last.locator('a').evaluateAll(l => l.map(a => a.getAttribute('href'))), [`${out}/link`, `${out}/ref`])
      assert.match(await s.page.title(), /OpenSeat ADE$/)
      assert.deepEqual(hits, [])
      const [opened] = await Promise.all([s.context.waitForEvent('page'), s.last.getByText('good').click()])
      await opened.waitForLoadState()
      assert.equal(await opened.evaluate(() => opener), null)
      assert.ok(hits.includes('/link'))
      assert.deepEqual(s.outside, [])
    }),

    it('text that cannot be formatted is shown as it is', async chat => {
      const s = await chat()
      await s.ready()
      for (const deep of ['>'.repeat(6000) + ' word', '- '.repeat(3000) + 'word']) {
        s.file('answer.md', deep)
        await s.say('file')
        await s.ready()
        await s.last.getByText(deep.slice(0, 100)).waitFor()
      }
      await s.say('hello')
      await s.talk.locator('strong', { hasText: 'hello' }).waitFor()
      await s.page.reload()
      await s.talk.locator('strong', { hasText: 'hello' }).waitFor()
      await s.ready()
      assert.equal(await s.talk.locator('.text').count(), 3)
      assert.deepEqual(s.outside, [])
    }),

    it('an entry that cannot be drawn stops nothing else', async chat => {
      const s = await chat()
      await s.ready()
      await s.page.evaluate(() => {
        const create = document.createElement
        document.createElement = function (tag) {
          if (tag === 'ul') throw Error('no list')
          return create.call(this, tag)
        }
      })
      await s.say('plan')
      await s.talk.locator('.thought').waitFor()
      await s.talk.getByText('This part cannot be shown.').waitFor()
      await s.ready()
      assert.deepEqual(s.outside, ['error in the page: Error: no list'])
      // This one was on purpose.
      s.outside.length = 0
    }),

    it('what is left out is said', async chat => {
      const s = await chat()
      await s.ready()
      await s.say('hello')
      await s.ready()
      await s.say('large')
      await s.last.getByText('after the read').waitFor()
      await s.ready()
      assert.deepEqual(await s.talk.locator('.user').allInnerTexts(), ['hello', 'large'])
      await s.talk.locator('.tool summary').click()
      await s.talk.locator('.tool').getByText(/KB are left out/).waitFor()
      const dropped = s.talk.locator(':scope > :first-child', { hasText: 'Earlier messages are not shown.' })
      assert.equal(await dropped.count(), 0)
      await s.say('much')
      await s.talk.getByText('part 11').waitFor()
      await dropped.waitFor()
      await s.page.reload()
      await dropped.waitFor()
    }),

    it('a question is noticed and read from its start', async chat => {
      const s = await chat({ width: 360, height: 700, touch: true })
      await s.ready()
      await s.say('long')
      const seen = node => node.evaluate(n => {
        const [a, b] = [n.getBoundingClientRect(), document.querySelector('#talk').getBoundingClientRect()]
        return a.top >= b.top - 1 && a.top < b.bottom
      })
      const heading = s.asks.locator('b')
      await heading.waitFor()
      assert.ok(await seen(heading))
      await s.page.reload()
      await heading.waitFor()
      assert.ok(await seen(heading))
      // Away from it, the page still says that it waits.
      await s.asks.getByRole('button', { name: 'Reject' }).scrollIntoViewIfNeeded()
      assert.equal(await seen(heading), false)
      assert.equal(await s.page.getByText(/^Working/).isVisible(), false)
      await s.page.locator('[data-tab=panel]').tap()
      await s.page.locator('#waits').waitFor()
      await s.page.locator('[data-tab=chat]').tap()
      await s.page.getByRole('button', { name: 'Show the question' }).tap()
      assert.ok(await seen(heading))
      await s.asks.getByRole('button', { name: 'Reject' }).tap()
      await s.ready()
      assert.equal(await s.page.locator('#waits').isVisible(), false)
      await s.say('vague')
      await s.asks.getByText('The agent does not say what exactly it wants to do.').waitFor()
    }),

    it('a failed start leaves nothing of the old conversation', async chat => {
      const s = await chat()
      await s.ready()
      await s.say('crash')
      await s.page.getByRole('button', { name: 'Another agent' }).click()
      await s.page.getByRole('button', { name: 'nowhere' }).click()
      await s.page.getByText('cannot start no-such-agent').waitFor()
      await s.talk.locator('.user').waitFor({ state: 'detached' })
    }),

    it('a flood keeps the page', async chat => {
      const s = await chat()
      await s.ready()
      await s.page.evaluate(async () => {
        window.lost = 0
        ;(await import('/page.js')).on('closed', () => window.lost++)
      })
      await s.say('flood 20000')
      await s.last.getByText('19999 dry').waitFor({ timeout: 60000 })
      await s.ready()
      assert.equal(await s.page.evaluate(() => window.lost), 0)
      const text = await s.last.innerText()
      assert.equal(text, Array.from({ length: 20000 }, (_, i) => `${i} `).join('') + 'dry')
    }),

    it('the end reaches all', async chat => {
      const s = await chat({ agent: 'wrapped' })
      await s.ready()
      await s.say('child')
      await s.last.getByText('It has').waitFor()
      const child = +fs.readFileSync(path.join(s.home, 'child'), 'utf8')
      assert.ok(exists(child))
      await end(s)
      // It was killed; the system may need a moment for it. If it stays, the
      // limit of the test ends this.
      while (exists(child)) await new Promise(done => setTimeout(done, 20))
    }),

    it('troubles are told', async chat => {
      for (const [agent, words] of [['version', 'does not speak version 1'], ['signin', 'Sign in to signin in a terminal, then start again'],
        ['garbage', /no message, so it was stopped: Welcome!/]]) {
        const s = await chat({ agent })
        await s.page.locator('#notice').getByText(words).waitFor()
        await s.page.getByRole('button', { name: 'Start again' }).waitFor()
        await end(s)
      }
      const s = await chat()
      await s.ready()
      await s.say('error')
      await s.talk.getByText(/Internal error.*no credit/).waitFor()
      await s.ready()
      const stuck = await chat({ agent: 'stuck' })
      await stuck.page.getByText(/^Starting, \d+ s/).waitFor()
      await stuck.page.getByRole('button', { name: 'End the agent' }).click()
      await stuck.page.getByText('The agent was stopped').waitFor()
    }),

    it('a plan is one list, and thoughts are folded', async chat => {
      const s = await chat()
      await s.ready()
      await s.say('plan')
      await s.talk.locator('.thought').waitFor()
      assert.equal(await s.talk.locator('.plan').count(), 1)
      assert.deepEqual(await s.talk.locator('.plan li').allInnerTexts(), ['✓ Read', '○ Write'])
      assert.equal(await s.talk.getByText('I think').isVisible(), false)
      await s.talk.locator('.thought summary').click()
      await s.talk.getByText('I think').waitFor()
    }),

    it('on a phone', async chat => {
      const s = await chat({ width: 412, height: 839, touch: true })
      await s.ready()
      assert.equal(await s.page.locator('#keys').isVisible(), false)
      await s.page.locator('#text').fill('one')
      await s.page.locator('#text').press('Enter')
      assert.equal(await s.page.inputValue('#text'), 'one\n')
      await s.say(`!echo ${'long'.repeat(60)}`)
      const allow = s.asks.getByRole('button', { name: 'Allow once' })
      await allow.waitFor()
      for (const button of [allow, s.page.locator('#halt')]) assert.ok((await button.boundingBox()).height >= 44)
      assert.equal(await s.page.evaluate(() => document.documentElement.scrollWidth), 412)
      assert.equal(await s.talk.evaluate(n => n.scrollWidth <= n.clientWidth), true)
      await allow.tap()
      await s.talk.locator('.tool', { hasText: 'done' }).waitFor()
      await s.ready()
      await s.say('wait')
      await s.page.locator('#halt').tap()
      await s.talk.getByText('Stopped.').waitFor()
    }),
  ])
})
