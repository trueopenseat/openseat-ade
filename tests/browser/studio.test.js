'use strict'
// The page as the OpenSeat Studio opens it: over HTTPS, from a socket, without
// a key. A small server in the harness stands for the Studio.
const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const { spawnSync } = require('node:child_process')
const { start, stop } = require('./harness.js')

after(stop)

const python = spawnSync('python3', ['-V']).status === 0
const connected = s => s.page.locator('#connection', { hasText: /^Connected$/ }).waitFor()
const busy = async s => (await s.context.request.get(`${s.url}busy`)).text()

/** Starts Python and lets it work for a minute. */
async function atWork(options) {
  const s = await start(options)
  await s.sees('INTRO True')
  s.file('code', 'import time; time.sleep(60)')
  await s.say('!ade run py - < code')
  await s.page.locator('#allow').click()
  await s.page.locator('#mode', { hasText: 'busy' }).waitFor()
  s.gone = new Promise(done => s.child.on('exit', code => done(code)))
  return s
}

const wait = (ms, value) => new Promise(done => setTimeout(done, ms, value))

test('from the Studio', { concurrency: 3 }, async t => {
  const it = (name, skip, run) => t.test(name, { timeout: 60000, skip }, run)
  await Promise.all([
    it('the page works without a key', false, async () => {
      const s = await start({ studio: true })
      await connected(s)
      await s.sees('INTRO True')
      s.file('note.md', '# Seen from afar')
      assert.equal((await s.agent('ade show note.md')).code, 0)
      await s.item().getByText('Seen from afar').waitFor()
      assert.match(await busy(s), /"busy"/)
      assert.deepEqual(s.outside, [])
    }),

    it('it comes back after a lost connection', false, async () => {
      const s = await start({ studio: true })
      await s.sees('INTRO True')
      s.file('note.md', '# Still here')
      await s.agent('ade show note.md')
      await s.page.evaluate(() => { window.same = true })
      const lost = s.page.locator('#connection', { hasText: 'No connection' }).waitFor()
      s.front.cut()
      await lost
      await connected(s)
      assert.equal(await s.page.evaluate(() => window.same), true)
      await s.item().getByText('Still here').waitFor()
      assert.equal((await s.agent('echo back')).out.trim(), 'back')
    }),

    it('the Studio can end it while a console works', !python && 'no Python', async () => {
      const s = await atWork({ studio: true })
      s.child.kill('SIGTERM')
      assert.equal(await Promise.race([s.gone, wait(10000, 'still there')]), 0)
    }),

    // The next session may listen at the same place already.
    it('its socket is gone before a stubborn agent is', false, async () => {
      const s = await start({ studio: true, agent: 'stubborn' })
      await s.sees('STUBBORN')
      s.child.kill('SIGTERM')
      await wait(2000)
      assert.equal(s.child.exitCode, null)
      assert.equal(fs.existsSync(s.socket), false)
    }),

    it('Ctrl-C still asks', !python && 'no Python', async () => {
      const s = await atWork()
      s.child.kill('SIGINT')
      assert.equal(await Promise.race([s.gone, wait(1000, 'still there')]), 'still there')
      s.child.kill('SIGINT')
      assert.equal(await s.gone, 0)
    }),
  ])
})
