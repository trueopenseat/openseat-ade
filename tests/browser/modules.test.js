'use strict'
// What the page offers to modules, tried with a stand-in in place of a script
// of the program. The test also stands between the page and the program.
const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const { start, stop } = require('./harness.js')

after(stop)

/** Loads the page anew, with this script and without `give.js`. `s.tell` speaks as the program. */
async function withModule(s, script) {
  await s.context.route('**/give.js', route => route.fulfill({ contentType: 'text/javascript', body: script }))
  s.told = []
  await s.page.routeWebSocket(/\/ws$/, page => {
    const program = page.connectToServer()
    page.onMessage(message => {
      s.told.push(JSON.parse(message))
      program.send(message)
    })
    s.tell = head => page.send(Buffer.from(JSON.stringify(head) + '\n'))
  })
  await s.page.reload()
  await s.sees('>')
}

test('modules in the page', { concurrency: 2 }, async t => {
  const it = (name, run) => t.test(name, { timeout: 60000 }, run)
  await Promise.all([
    it('a view covers the item, and back leads to it', async () => {
      const s = await start()
      await s.sees('>')
      await withModule(s, `
        import { commands, make, on } from '/page.js'
        import { addView } from '/panel.js'
        const text = make('p', { textContent: 'nothing yet' })
        addView('stand', 'Stand-in', text)
        commands(() => [['Do as the stand-in', () => {}]])
        on('stand', async head => {
          await new Promise(done => setTimeout(done, 300))
          text.textContent = head.text
        })`)
      const text = s.page.locator('.view p')
      s.file('a.md', '# The item')
      await s.agent('ade show a.md')
      assert.equal(await text.isVisible(), false)
      s.tell({ t: 'top', view: 'stand' })
      await text.waitFor()
      assert.equal(await s.page.locator('#title').innerText(), 'Stand-in')

      // The program learns when a message was taken, and not before.
      s.tell({ t: 'stand', text: 'taken', hand: 7 })
      await s.page.waitForTimeout(100)
      const got = () => s.told.filter(m => m.t === 'got')
      assert.deepEqual(got(), [])
      await s.page.getByText('taken', { exact: true }).waitFor()
      await s.page.waitForTimeout(100)
      assert.deepEqual(got(), [{ t: 'got', hand: 7 }])

      await s.page.locator('#back').click()
      assert.equal(s.told.at(-1).t, 'go')
      s.tell({ t: 'top', view: null })
      await text.waitFor({ state: 'hidden' })
      assert.equal(await s.page.locator('#title').innerText(), 'a.md')
      await s.item().getByText('The item').waitFor()

      // Its commands stand before the last ones, which are always the same.
      await s.page.keyboard.press('F1')
      await s.page.locator('.entry', { hasText: 'a.md' }).waitFor()
      const names = await s.page.locator('.entry .name span').allInnerTexts()
      assert.deepEqual(names.slice(0, 3), ['Write a message', 'Go to the terminal', 'Go to the panel'])
      assert.deepEqual(names.slice(names.indexOf('Do as the stand-in')),
        ['Do as the stand-in', 'History', 'Stop the agent', 'a.md'])
      await s.page.keyboard.press('Escape')

      // Nobody can allow what is not said.
      s.tell({ t: 'ask', what: 'stand' })
      s.tell({ t: 'ask', what: 'stand', text: 'Let the agent do this?' })
      await s.page.getByText('Let the agent do this?').waitFor()
      await s.page.locator('#deny').click()
      assert.equal(await s.page.locator('#question').isVisible(), false)
      // The same question was on its way while the person answered it.
      s.tell({ t: 'ask', what: 'stand', text: 'Let the agent do this?' })
      s.tell({ t: 'ask', what: 'other', text: 'And this?' })
      await s.page.getByText('And this?').waitFor()
      await s.page.locator('#deny').click()
      assert.equal(await s.page.locator('#question').isVisible(), false)
      assert.deepEqual(s.outside, [])
    }),

    it('scripts that come late miss nothing of the frame', async () => {
      const s = await start()
      await s.sees('>')
      await s.context.route('**/panel.js', async route => {
        await new Promise(done => setTimeout(done, 1500))
        await route.continue()
      })
      await s.page.reload()
      await s.sees('>')
      s.file('a.md', '# In time')
      assert.match((await s.agent('ade show a.md')).out, /^Shown\.$/m)
      await s.item().getByText('In time').waitFor()
    }),

    it('a script that fails stops only itself', async () => {
      const s = await start()
      await s.sees('>')
      await withModule(s, `
        import { on } from '/page.js'
        on('item', () => { throw Error('broken while running') })
        throw Error('broken at the start')`)
      s.file('a.md', '# Still there')
      assert.match((await s.agent('ade show a.md')).out, /^Shown\.$/m)
      await s.item().getByText('Still there').waitFor()
      assert.deepEqual(s.outside.map(e => e.match(/broken.*/)[0]), ['broken at the start', 'broken while running'])
      // These two were on purpose.
      s.outside.length = 0
    }),
  ])
})
