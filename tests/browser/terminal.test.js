'use strict'
// Reading and copying in the terminal of the agent, with a mouse and a finger.
const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const { firefox, start, stop } = require('./harness.js')

after(stop)

/** What is in the clipboard shows when it is pasted into a field. */
async function copied(s) {
  await s.page.fill('#text', '')
  await s.page.press('#text', 'Control+v')
  const text = await s.page.inputValue('#text')
  await s.page.fill('#text', '')
  return text
}
const holds = async (s, text) => {
  await s.page.getByText('Copied', { exact: true }).waitFor()
  assert.equal(await copied(s), text)
}

/** The middle of a cell of the terminal. */
const cell = (s, x, y) => s.page.evaluate(async ([x, y]) => {
  const { terminal } = await import('/agent.js')
  const { left, top, width, height } = document.querySelector('.xterm-screen').getBoundingClientRect()
  return [left + (x + 0.5) * width / terminal.cols, top + (y + 0.5) * height / terminal.rows]
}, [x, y])

const top = async s => Number((await s.screen()).match(/line (\d+)/)[1])

/** One finger, from one place to another. */
async function drag(s, from, to) {
  const cdp = await s.context.newCDPSession(s.page)
  const touch = (type, at) => cdp.send('Input.dispatchTouchEvent', { type, touchPoints: at ? [{ x: at[0], y: at[1] }] : [] })
  await touch('touchStart', from)
  for (let i = 1; i <= 10; i++) await touch('touchMove', from.map((f, k) => f + (to[k] - f) * i / 10))
  await touch('touchEnd')
}

/** Without https, as in a local network, a page has no `navigator.clipboard`. */
const plainHttp = s => s.page.evaluate(() => Object.defineProperty(navigator, 'clipboard', { value: undefined }))

// One by one, because they have one clipboard.
test('terminal', { concurrency: 1 }, async t => {
  const it = (name, run, skip = false) => t.test(name, { timeout: 60000, skip }, run)
  await Promise.all([
    ...[false, true].map(plain => it(`what is selected is copied${plain ? ', also without https' : ''}`, async () => {
      const s = await start()
      if (!firefox) await s.context.grantPermissions(['clipboard-read', 'clipboard-write'])
      if (plain) await plainHttp(s)
      await s.say('!echo; echo one two; echo three')
      const screen = (await s.sees(/^three$/m)).split('\n')
      const row = screen.findIndex(l => l === 'one two')
      await s.page.mouse.move(...await cell(s, -0.3, row))
      await s.page.mouse.down()
      await s.page.mouse.move(...await cell(s, 6.3, row), { steps: 5 })
      await s.page.mouse.up()
      await holds(s, 'one two')
      // A click alone selects nothing and leaves the clipboard as it is.
      await s.page.getByText('Copied', { exact: true }).waitFor({ state: 'hidden' })
      await s.page.mouse.click(...await cell(s, 2, row))
      await s.page.mouse.dblclick(...await cell(s, 1, row + 1))
      await holds(s, 'three')
      // The typing goes on in the terminal.
      await s.page.mouse.click(...await cell(s, 2, row))
      await s.page.keyboard.type('typed')
      await s.sees('typed')
    })),

    ...[false, true].map(plain => it(`what the agent copies for the person arrives${plain ? ', also without https' : ''}`, async () => {
      const s = await start({ agent: 'mouse' })
      if (!firefox) await s.context.grantPermissions(['clipboard-read', 'clipboard-write'])
      if (plain) await plainHttp(s)
      await s.sees('READY')
      await s.page.mouse.move(...await cell(s, 0, 1))
      await s.page.mouse.down()
      await s.page.mouse.move(...await cell(s, 6, 1), { steps: 5 })
      await s.page.mouse.up()
      await s.sees('RELEASED')
      await holds(s, 'chosen — in the agent')
      await s.page.mouse.click(...await cell(s, 2, 1))
      await s.page.getByText('Copied', { exact: true }).waitFor({ state: 'hidden' })
      await s.page.keyboard.type('c')
      await holds(s, 'asked with a key')
    })),

    it('an agent cannot fill the clipboard by itself, nor when the page loads again', async () => {
      const s = await start({ agent: 'mouse' })
      if (!firefox) await s.context.grantPermissions(['clipboard-read', 'clipboard-write'])
      await s.sees('READY')
      await s.page.mouse.click(...await cell(s, 2, 1))
      await holds(s, 'chosen — in the agent')
      await s.page.evaluate(async () => { (await import('/agent.js')).terminal.type('l') })
      // Looking at the page through the test counts as if the person did something.
      await s.page.waitForTimeout(8500)
      await s.sees('LATE')
      assert.equal(await copied(s), 'chosen — in the agent')
      await s.page.reload()
      await s.sees('LATE')
      await s.page.waitForTimeout(300)
      assert.equal(await s.page.getByText('Copied', { exact: true }).isVisible(), false)
    }),

    it('the wheel scrolls an agent that takes the mouse', async () => {
      const s = await start({ agent: 'mouse' })
      await s.sees('READY')
      const was = await top(s)
      await s.page.mouse.move(...await cell(s, 5, 2))
      await s.page.mouse.wheel(0, -300)
      await s.sees('SCROLLED')
      assert.ok(await top(s) < was)
    }),

    it('a finger scrolls an agent that takes the mouse', async () => {
      const s = await start({ agent: 'mouse', width: 412, height: 839, touch: true })
      await s.sees('READY')
      const was = await top(s)
      await drag(s, await cell(s, 5, 2), await cell(s, 5, 12))
      await s.sees('SCROLLED')
      await s.page.waitForTimeout(300)
      const now = await top(s)
      // The text goes with the finger: ten rows down.
      assert.ok(was - now >= 8 && was - now <= 11, `${was} ${now}`)
      assert.doesNotMatch(await s.screen(), /RELEASED/)
      await drag(s, await cell(s, 5, 12), await cell(s, 5, 2))
      await s.page.waitForTimeout(300)
      assert.ok(Math.abs(await top(s) - was) <= 2, `${was} ${await top(s)}`)
    }, firefox && 'no touch there'),

    it('a finger scrolls what has gone up', async () => {
      const s = await start({ width: 412, height: 839, touch: true })
      await s.say('!seq 200')
      await s.sees(/^200$/m)
      const at = () => s.page.evaluate(async () => (await import('/agent.js')).terminal.buffer.active.viewportY)
      const was = await at()
      await drag(s, await cell(s, 5, 2), await cell(s, 5, 12))
      await s.page.waitForTimeout(600)
      const now = await at()
      assert.ok(was - now >= 8, `${was} ${now}`)
    }, firefox && 'no touch there'),
  ])
})
