'use strict'
// The look: colours by the system, sizes for a finger, and what a narrow screen holds.
const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const { execFileSync } = require('node:child_process')
const path = require('node:path')
const { start, end, stop } = require('./harness.js')

after(stop)

const python = (() => {
  try {
    execFileSync('python3', ['-V'], { stdio: 'ignore' })
    return true
  } catch { return false }
})()
const phone = { width: 390, height: 844, touch: true }
const talks = {
  agent: 'talks',
  config: `[agent.talks]\ncommand = ["python3", "${path.join(__dirname, 'acp.py')}"]\nchat = "acp"\n`,
}
const MIXED = '# Two changes\n\nThe **limit** is in `net.rs`, see [there](#x).\n\n| Case | After |\n|---|---|\n| lost | 250 ms |\n\n' +
  '```\nplain\n```\n\n```diff\n@@ -1,3 +1,3 @@\n fn retry() {\n-  wait(100);\n+  wait(250);\n }\n```\n\n![](gone.png)\n'

const frame = s => s.page.frames().find(f => f.url().endsWith('/frame'))
const ground = where => where.evaluate(() => getComputedStyle(document.body).backgroundColor)

/** Runs in a page: visible text under 4.5 to its ground, and borders of controls under 3. */
function hardToSee() {
  const parse = c => c.match(/[\d.]+/g).map(Number)
  const over = ([r, g, b, a = 1], under) => [r, g, b].map((v, i) => v * a + under[i] * (1 - a))
  const light = c => c.map(v => v / 255).map(v => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4))
    .reduce((sum, v, i) => sum + v * [0.2126, 0.7152, 0.0722][i], 0)
  const contrast = (a, b) => (Math.max(light(a), light(b)) + 0.05) / (Math.min(light(a), light(b)) + 0.05)
  const ground = node => (node ? over(parse(getComputedStyle(node).backgroundColor), ground(node.parentElement)) : [255, 255, 255])
  const found = []
  const check = (node, what, colour, on, least) => {
    const is = contrast(over(parse(colour), on), on)
    if (is < least) found.push(`${what} of ${node.id || node.className || node.tagName} "${node.textContent.slice(0, 20)}": ${is.toFixed(1)}`)
  }
  for (const node of document.querySelectorAll('body *')) {
    if (!node.checkVisibility({ visibilityProperty: true }) || node.closest('.xterm, svg, :disabled')) continue
    const style = getComputedStyle(node)
    if ([...node.childNodes].some(n => n.nodeType === 3 && n.data.trim())) check(node, 'text', style.color, ground(node), 4.5)
    if (node.placeholder) check(node, 'placeholder', getComputedStyle(node, '::placeholder').color, ground(node), 4.5)
    if (node.matches('button, input, textarea') && parseFloat(style.borderTopWidth)) {
      check(node, 'border', style.borderTopColor, ground(node.parentElement), 3)
    }
  }
  return found
}

/** Runs in a page: what a finger can hardly hit, or what is cut off. */
function hardToHit([width, least]) {
  const found = [document.documentElement.scrollWidth > width && 'the page scrolls sideways']
  for (const b of document.querySelectorAll('button, input, textarea:not(.xterm textarea)')) {
    if (!b.checkVisibility({ visibilityProperty: true })) continue
    const r = b.getBoundingClientRect()
    const name = b.id || b.textContent
    if (r.height < 44 || r.width < least) found.push(`${name} is ${r.width}x${r.height}`)
    if (!b.closest('#files, #names') && (r.left < 0 || r.right > width)) found.push(`${name} is cut off`)
    if (b.tagName !== 'BUTTON' || b.matches('.name, :has(.spoken)')) continue // cut off on purpose
    const text = document.createRange()
    text.selectNodeContents(b)
    const { paddingLeft, paddingRight } = getComputedStyle(b)
    const room = b.clientWidth - parseFloat(paddingLeft) - parseFloat(paddingRight)
    if (text.getBoundingClientRect().width > room + 1) found.push(`${name} is too narrow for its text`)
  }
  return found.filter(Boolean)
}

test('design', { concurrency: 3 }, async t => {
  const it = (name, run, skip = false) => t.test(name, { timeout: 90000, skip }, run)
  await Promise.all([
    it('the page follows the system, and an HTML item stays readable', async () => {
      const s = await start()
      await s.sees('>')
      s.file('p.html', '<p id=a>black, as pages without colours are</p>')
      await s.agent('ade show p.html')
      for (const [colorScheme, colour] of [['dark', 'rgb(27, 33, 42)'], ['light', 'rgb(255, 255, 255)']]) {
        await s.page.emulateMedia({ colorScheme })
        assert.equal(await ground(s.page), colour)
        assert.equal(await ground(frame(s)), colour)
        const item = s.item().locator('iframe[title=Page]')
        assert.equal(await item.evaluate(n => getComputedStyle(n).backgroundColor), 'rgb(255, 255, 255)')
        const text = s.item().frameLocator('iframe[title=Page]').locator('#a')
        assert.equal(await text.evaluate(n => getComputedStyle(n).color), 'rgb(0, 0, 0)')
      }
    }),

    it('text and borders can be seen', async () => {
      const s = await start()
      await s.sees('>')
      await s.page.locator('#empty').waitFor()
      s.file('all.md', MIXED)
      for (const colorScheme of ['light', 'dark']) {
        await s.page.emulateMedia({ colorScheme })
        assert.deepEqual(await s.page.evaluate(hardToSee), [])
      }
      await s.agent('ade show all.md && ade give all.md')
      await s.page.locator('#files button').waitFor()
      const asked = s.agent('ade list --all')
      await s.page.locator('#question').waitFor()
      for (const open of [false, true]) {
        if (open) {
          await s.page.click('#past')
          await s.page.getByLabel('Delete all.md').first().click()
          await s.page.getByText('Delete?').waitFor()
        }
        for (const colorScheme of ['light', 'dark']) {
          await s.page.emulateMedia({ colorScheme })
          assert.deepEqual(await s.page.evaluate(hardToSee), [], colorScheme)
          assert.deepEqual(await frame(s).evaluate(hardToSee), [], colorScheme)
        }
      }
      await s.page.keyboard.press('Escape')
      await s.page.click('#deny')
      await asked
    }),

    it('a conversation can be seen, and has the whole screen', async () => {
      const s = await start({ ...phone, ...talks })
      const seen = async () => {
        for (const colorScheme of ['light', 'dark']) {
          await s.page.emulateMedia({ colorScheme })
          assert.deepEqual(await s.page.evaluate(hardToSee), [], colorScheme)
        }
      }
      await s.page.getByText('Do you trust').waitFor()
      await seen()
      await s.page.getByRole('button', { name: 'Yes, start' }).tap()
      const ready = () => s.page.locator('#send:enabled').waitFor()
      await ready()
      await s.say('`code` [there](https://127.0.0.1/)')
      await s.page.locator('#talk .text code').waitFor()
      await ready()
      await s.say('!false')
      await s.page.getByRole('button', { name: 'Reject' }).tap()
      await s.page.locator('#talk .tool.failed').waitFor()
      await ready()
      await s.say('edit')
      await s.page.locator('.question.open .new').waitFor()
      await s.page.getByRole('button', { name: 'Show the question' }).waitFor()
      await seen()
      assert.deepEqual(await s.page.evaluate(hardToHit, [phone.width, 40]), [])
      // No keys, so no empty place for them.
      const say = await s.page.locator('#say').boundingBox()
      const tabs = await s.page.locator('#tabs').boundingBox()
      assert.equal(say.y + say.height, tabs.y)
      assert.equal(await s.page.locator('#keys').isVisible(), false)
    }),

    it('line numbers stand beside the code', async () => {
      const s = await start()
      await s.sees('>')
      s.file('all.md', MIXED)
      await s.agent('ade show all.md')
      const line = s.item().locator('tr', { hasText: 'wait(250)' })
      const numbers = await line.locator('.d2h-code-linenumber').boundingBox()
      const code = await line.locator('.d2h-code-line-prefix').boundingBox()
      const gap = code.x - numbers.x - numbers.width
      assert.ok(gap >= 0 && gap < 24, `${gap}`)
    }),

    ...[390, 320].map(width => it(`a finger can hit everything at ${width}`, async () => {
      const s = await start({ ...phone, width })
      await s.sees('INTRO')
      s.file('all.md', MIXED)
      await s.agent('ade show all.md && ade give all.md')
      const fits = async where => {
        assert.deepEqual(await s.page.evaluate(hardToHit, [width, width < 390 ? 32 : 40]), [], where)
      }
      await fits('chat')
      // Without its word, the dot alone tells that there is a connection.
      assert.equal((await s.page.locator('#connection').boundingBox()).width, 8)
      const asked = s.agent('ade list --all')
      await s.page.locator('#question').waitFor()
      await fits('question')
      await s.page.locator('#deny').tap()
      await asked
      await s.page.locator('#tabs [data-tab=panel]').tap()
      await s.item().getByText('limit').selectText()
      await s.page.locator('#ask').waitFor()
      await fits('panel')
      assert.equal(await s.page.locator('#keys').isVisible(), false)
      await s.page.locator('#past').tap()
      await s.page.getByLabel('Delete all.md').first().tap()
      await s.page.getByText('Delete?').waitFor()
      await fits('finder')
      // It fills the screen, so there is nothing beside it to tap on.
      await s.page.locator('#close').tap()
      await s.page.locator('#finder').waitFor({ state: 'hidden' })
      await end(s)
      await s.page.getByText('No connection').waitFor()
      await fits('no connection')
    })),

    it('lines of a change are equally high on a phone', async () => {
      const s = await start({ ...phone })
      await s.sees('>')
      s.file('c.diff', '--- a/c\n+++ b/c\n@@ -98,3 +98,3 @@\n one\n-two\n+three\n four\n')
      await s.agent('ade show c.diff')
      await s.page.click('[data-tab=panel]')
      const lines = s.item().locator('tr:has(.d2h-code-line-ctn)')
      await lines.first().waitFor()
      const seen = await lines.evaluateAll(all => all.map(line => [line.querySelector('.d2h-code-linenumber').innerText.trim(), Math.round(line.getBoundingClientRect().height)]))
      assert.deepEqual(seen.map(([number]) => number), ['98', '99', '99', '100'])
      assert.equal(new Set(seen.map(([, height]) => height)).size, 1, JSON.stringify(seen))
    }),

    it('the newest file is in sight', async () => {
      const s = await start(phone)
      await s.sees('INTRO')
      const give = async n => {
        s.file(`file-${n}.md`, 'text')
        await s.agent(`ade give file-${n}.md`)
        const newest = await s.page.locator('#files button', { hasText: `file-${n}.md` }).boundingBox()
        assert.ok(newest.x >= 0 && newest.x + newest.width <= phone.width, `file ${n} at ${newest.x}`)
      }
      for (const n of [1, 2, 3, 4]) await give(n)
      // Also when the person has moved the row.
      await s.page.locator('#files').evaluate(row => { row.scrollLeft = row.scrollLeft ? 0 : row.scrollWidth })
      await give(5)
    }),

    it('the keys reach a console on a phone', async () => {
      const s = await start(phone)
      await s.sees('INTRO')
      const size = () => s.page.evaluate(async () => {
        const { terminal } = await import('/agent.js')
        return `${terminal.cols}x${terminal.rows}`
      })
      const before = await size()
      await s.page.locator('#commands').tap()
      await s.page.locator('.entry .name', { hasText: 'Open Python' }).tap()
      const mode = what => s.page.locator('#mode', { hasText: what }).waitFor()
      await mode('free')
      await s.page.locator('#screens .open').tap()
      await s.page.keyboard.type('import time; time.sleep(600)\n')
      await mode('busy')
      await s.page.getByRole('button', { name: 'Ctrl-C' }).tap()
      await mode('free')
      // The keyboard of the phone stays open.
      assert.equal(await s.page.evaluate(() => !!document.activeElement.closest('#screens')), true)
      assert.equal(await size(), before)
    }, !python && 'not installed'),

    it('the terminal that gets the typing has a mark', async () => {
      const s = await start()
      await s.sees('>')
      await s.page.keyboard.press('F1')
      await s.page.keyboard.type('open python')
      await s.page.keyboard.press('Enter')
      await s.page.locator('#mode', { hasText: 'free' }).waitFor()
      const marked = () => s.page.evaluate(() => ['terminal', 'screens']
        .filter(id => getComputedStyle(document.getElementById(id)).boxShadow !== 'none'))
      assert.deepEqual(await marked(), ['screens'])
      await s.page.click('#terminal')
      assert.deepEqual(await marked(), ['terminal'])
      await s.page.click('#text')
      assert.deepEqual(await marked(), [])
    }, !python && 'not installed'),
  ])
})
