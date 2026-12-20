import assert from 'node:assert/strict'
import test from 'node:test'
import { createVisiblePoller, startVisiblePolling } from './visiblePolling.ts'

class Visibility extends EventTarget {
  hidden = false
  change(hidden) { this.hidden = hidden; this.dispatchEvent(new Event('visibilitychange')) }
}
const flush = async () => { for (let i = 0; i < 8; i++) await Promise.resolve() }

test('visible refresh cadence is preserved; a hidden minute makes no requests; return refreshes immediately', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const visibility = new Visibility()
  let calls = 0
  const stop = startVisiblePolling(() => { calls++ }, 2000, visibility)
  for (let i = 0; i < 30; i++) { t.mock.timers.tick(2000); await flush() }
  assert.equal(calls, 30)
  visibility.change(true)
  t.mock.timers.tick(60_000)
  await flush()
  assert.equal(calls, 30)
  visibility.change(false)
  await flush()
  assert.equal(calls, 31)
  stop()
  visibility.change(true); visibility.change(false)
  t.mock.timers.tick(60_000)
  assert.equal(calls, 31)
})

test('slow requests never overlap, including hide and return while a request is running', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const visibility = new Visibility()
  let calls = 0, finish
  const stop = startVisiblePolling(() => {
    calls++
    return new Promise(resolve => { finish = resolve })
  }, 2000, visibility)
  t.mock.timers.tick(2000)
  t.mock.timers.tick(60_000)
  visibility.change(true); visibility.change(false)
  assert.equal(calls, 1)
  finish(); await flush()
  assert.equal(calls, 2)
  stop()
  finish(); await flush()
  t.mock.timers.tick(60_000)
  assert.equal(calls, 2)
})

test('initially hidden views wait until visible and a failed refresh does not stop later refreshes', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const visibility = new Visibility()
  visibility.hidden = true
  let calls = 0
  const errors = []
  const stop = startVisiblePolling(async () => { if (++calls === 1) throw new Error('offline') }, 2000, visibility, error => errors.push(error))
  t.mock.timers.tick(60_000)
  assert.equal(calls, 0)
  visibility.change(false); await flush()
  assert.equal(errors.length, 1)
  t.mock.timers.tick(2000); await flush()
  assert.equal(calls, 2)
  stop()
})

test('completion after hiding does not recreate a background timer', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const visibility = new Visibility()
  let calls = 0, finish
  const stop = startVisiblePolling(() => { calls++; return new Promise(resolve => { finish = resolve }) }, 2000, visibility)
  t.mock.timers.tick(2000)
  visibility.change(true)
  finish(); await flush()
  t.mock.timers.tick(60_000)
  assert.equal(calls, 1)
  stop()
})

test('a changing cadence is evaluated after each read, including a manual wakeup', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const visibility = new Visibility()
  let calls = 0, delay = 1000
  const monitor = createVisiblePoller(() => {
    calls++
    delay = calls === 1 ? 5000 : null
  }, () => delay, visibility)
  monitor.schedule()
  t.mock.timers.tick(1000); await flush()
  assert.equal(calls, 1)
  t.mock.timers.tick(2000)
  assert.equal(calls, 1)
  await monitor.refresh()
  t.mock.timers.tick(60_000)
  visibility.change(true); visibility.change(false)
  assert.equal(calls, 2, 'terminal results stop both the timer and automatic catch-up')
  visibility.change(true)
  await monitor.refresh()
  assert.equal(calls, 2)
  visibility.change(false); await flush()
  assert.equal(calls, 3, 'an explicit invalidation is reconciled on return')
  monitor.stop()
})

test('background signals and slow manual reads coalesce into one reconciliation without overlapping', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const visibility = new Visibility()
  const pending = []
  const monitor = createVisiblePoller(() => new Promise(resolve => pending.push(resolve)), 1000, visibility)
  void monitor.refresh()
  for (let i = 0; i < 10; i++) void monitor.refresh()
  visibility.change(true)
  pending[0](); await flush()
  t.mock.timers.tick(60_000)
  for (let i = 0; i < 10; i++) void monitor.refresh()
  assert.equal(pending.length, 1)
  visibility.change(false)
  assert.equal(pending.length, 2)
  void monitor.refresh()
  void monitor.refresh()
  pending[1](); await flush()
  assert.equal(pending.length, 3)
  void monitor.refresh()
  monitor.stop()
  pending[2](); await flush()
  visibility.change(true); visibility.change(false)
  t.mock.timers.tick(60_000)
  assert.equal(pending.length, 3, 'disposal discards the queued refresh')
})
