'use strict'
// The person and the agent at the same work: a review, one console for both,
// and a page that is closed meanwhile.
const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const { spawnSync } = require('node:child_process')
const fs = require('node:fs')
const { start, stop } = require('./harness.js')

after(stop)

const works = (command, ...args) => spawnSync(command, args, { stdio: 'ignore' }).status === 0

/** For each language: a list `a` of the agent and `b` of the person. */
const languages = {
  r: { title: 'R', there: works('R', '--version'), empty: n => `${n} <- c()`, add: (n, i) => `${n} <- c(${n}, ${i})`, print: n => `cat(${n}, "\\n")` },
  py: { title: 'Python', there: works('python3', '-V'), empty: n => `${n} = []`, add: (n, i) => `${n}.append(${i})`, print: n => `print(*${n})` },
  jl: { title: 'Julia', there: works('julia', '--version'), empty: n => `${n} = [];`, add: (n, i) => `push!(${n}, ${i});`, print: n => `println(join(${n}, " "))` },
  ex: { title: 'Elixir', there: works('elixir', '--version'), empty: n => `${n} = []`, add: (n, i) => `${n} = ${n} ++ [${i}]`, print: n => `IO.puts(Enum.join(${n}, " "))` },
}
const noPython = !languages.py.there && 'no Python'

const mode = (s, text) => s.page.locator('#mode', { hasText: text }).waitFor()
/** Goes to the console and types there. */
async function type(s, text) {
  await s.page.locator('#screens .open').click()
  await s.page.keyboard.type(text, { delay: 5 })
}
async function allowed(s, run) {
  await s.page.locator('#allow').click()
  return run
}

const REVIEW = `# The change

\`\`\`diff
-const LIMIT = 10
+const LIMIT = 4096
\`\`\`

\`\`\`mermaid
flowchart LR
 A[Read]-->B[Check the limit]
\`\`\`

| case | seconds |
|---|---|
| before | 12.5 |
| after | 0.8 |
`

test('together', { concurrency: 3 }, async t => {
  const it = (name, skip, run) => t.test(name, { timeout: 120000, skip }, run)
  await Promise.all([
    ...[
      ['a review', {}],
      ['a review with an agent that has only a command', { agent: 'plain' }],
      ['a review on a phone', { width: 412, height: 839, touch: true }],
    ].map(([name, options]) => it(name, false, async () => {
      const s = await start(options)
      await s.sees('>')
      const press = async what => options.touch ? what.tap() : what.click()
      if (options.agent) {
        await s.say('Help me review')
        await s.sees(/GOT 'The user watches[^]*Help me review'/)
      }
      s.file('review.md', REVIEW)
      const shown = await s.agent('ade show review.md')
      assert.match(shown.out, /^Shown\.$/m)
      if (options.touch) {
        await s.page.locator('#mark').waitFor()
        await s.page.locator('[data-tab=panel]').tap()
      }
      await s.item().getByText('Check the limit').waitFor()
      await s.item().locator('.d2h-ins', { hasText: '4096' }).first().waitFor()

      // The person asks about one number.
      await s.item().getByText('0.8', { exact: true }).selectText()
      await press(s.page.locator('#ask'))
      assert.equal(await s.page.inputValue('#text'), 'About "0.8": ')
      await s.say('About "0.8": What does this one mean?')
      await s.sees(`GOT 'About "0.8": What does this one mean?'`)
      const look = await s.ade('look')
      assert.match(look.out, /On top: review\.md/)
      assert.match(look.out, /Selected by the user: "0\.8"\nIt stands in: "after\s*0\.8"/)
    })),

    ...Object.entries(languages).map(([lang, l]) => it(`${l.title}: both write at the same time`, !l.there && 'not installed', async () => {
      const s = await start()
      await s.sees('INTRO True')
      const first = await allowed(s, s.ade('run', lang, `${l.empty('a')}\n${l.empty('b')}`))
      assert.equal(first.code, 0, first.out)

      let typed = 0
      let writing = true
      const person = (async () => {
        await s.page.locator('#screens .open').click()
        while (writing) await s.page.keyboard.type(`${l.add('b', ++typed)}\n`, { delay: 15 })
      })()
      const taken = []
      let refused = 0
      // Until both have happened, and often enough.
      for (let i = 1; i <= 40 || (!(taken.length && refused) && i <= 400); i++) {
        const { code, out } = await s.ade('run', lang, l.add('a', i))
        if (code === 0) taken.push(i)
        else {
          assert.match(out, /the user is typing there|the console is busy/)
          refused++
        }
      }
      writing = false
      await person
      assert.ok(taken.length && refused, `${taken.length} taken, ${refused} refused`)

      // Everything ran once and in order, and nothing got into something else.
      await s.sees('>')
      let end
      for (let i = 0; i < 100; i++) {
        end = await s.ade('run', lang, `${l.print('a')}\n${l.print('b')}`)
        if (end.code === 0) break
        await s.page.waitForTimeout(100)
      }
      const lines = end.out.split('\n').map(line => line.trim())
      const all = Array.from({ length: typed }, (_, i) => i + 1)
      assert.ok(lines.includes(taken.join(' ')), end.out)
      assert.ok(lines.includes(all.join(' ')), end.out)

      // The start of a line, while code of the agent runs, is left alone.
      s.file('wait', '')
      const long = s.ade('run', lang, { r: 'while (file.exists("wait")) Sys.sleep(0.05)', py: 'import os, time\nwhile os.path.exists("wait"): time.sleep(0.05)', jl: 'while isfile("wait") sleep(0.05) end', ex: 'Stream.repeatedly(fn -> Process.sleep(50) end) |> Enum.find(fn _ -> not File.exists?("wait") end)' }[lang])
      await mode(s, 'busy')
      await type(s, 'hal')
      fs.rmSync(`${s.work}/wait`)
      assert.equal((await long).code, 0)
      const typing = await s.ade('run', lang, l.add('a', 0))
      assert.equal(typing.code, 1)
      assert.match(typing.out, /the user is typing/)
      for (let i = 0; i < 3; i++) await s.page.keyboard.press('Backspace')
      await s.page.keyboard.press('Enter')
      await mode(s, 'free')
      assert.equal((await s.ade('run', lang, l.print('a'))).out.includes(taken.join(' ')), true)
    })),

    it('the agent learns of a picture of the person', noPython, async () => {
      const s = await start()
      await s.sees('INTRO True')
      const picture = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=='
      await allowed(s, s.ade('run', 'py', `import base64\nclass Plot:\n    def _repr_png_(self): return base64.b64decode("${picture}")\nheight = 3\nplants = Plot()`))
      await type(s, 'height = 5\nplants\n')
      await s.item().locator('img').waitFor()
      const news = await s.ade('run', 'py')
      assert.match(news.out, /height = 5/)
      const [, file] = news.out.match(/In the panel: plants \(picture: (.*)\)/)
      assert.equal(fs.readFileSync(file).toString('base64'), picture)
      assert.match((await s.ade('look')).out, /On top: plants/)
      assert.match((await s.ade('run', 'py', 'height')).out, /^5$/m)
    }),

    it('a page that is closed while the agent works loses nothing', noPython, async () => {
      const s = await start()
      await s.sees('INTRO True')
      const again = async () => {
        await s.page.close()
        s.page = await s.open()
        await s.sees('INTRO True')
      }
      s.file('wait', '')
      const run = s.ade('run', 'py', 'import os, time\nprint("beg" + "un", flush=True)\nwhile os.path.exists("wait"): time.sleep(0.05)\nprint("do" + "ne")')
      // The question is there again, and the console.
      await s.page.locator('#wish', { hasText: 'run code in consoles' }).waitFor()
      await again()
      await s.page.locator('#wish', { hasText: 'run code in consoles' }).waitFor()
      await s.page.locator('#allow').click()
      const shows = async line => {
        const there = () => s.page.evaluate(async line => {
          if (document.readyState !== 'complete') return false
          const { consoles } = await import('/consoles.js')
          const b = consoles.get('py')?.terminal.buffer.active
          return !!b && [...Array(b.length)].some((_, y) => b.getLine(y).translateToString(true) === line)
        }, line)
        while (!await there()) await s.page.waitForTimeout(50)
      }
      await shows('begun')
      await again()
      await shows('begun')
      await mode(s, 'busy')
      // It ends while nobody watches.
      await s.page.close()
      fs.rmSync(`${s.work}/wait`)
      const { code, out } = await run
      assert.equal(code, 0)
      assert.match(out, /^begun\n[^]*^done$/m)
      s.page = await s.open()
      await shows('done')
      await mode(s, 'free')
      assert.equal(await s.page.locator('#question').isVisible(), false)
    }),
  ])
})
