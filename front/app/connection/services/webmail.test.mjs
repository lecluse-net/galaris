import assert from 'node:assert/strict'
import test from 'node:test'
import { setImmediate } from 'node:timers/promises'
import * as axios from 'axios'
import { deferred, loadTypescript } from '../../../test-support/load-typescript.mjs'
import { sessionReadCache } from '../../../test-support/session-read-cache.mjs'
import { sessionStoreScope } from '../../../test-support/session-store.mjs'

function setup(get, patch = async () => ({})) {
  const window = new EventTarget()
  let generation = 'first'
  const { webmail } = loadTypescript(new URL('./webmail.ts', import.meta.url), {
    axios,
    '@/core/api': {
      __esModule: true, AUTH_TOKEN_CHANGED_EVENT: 'auth', sessionGeneration: () => generation,
      isCancelledRequest: error => error.code === 'ERR_CANCELED',
      default: { get, patch },
    },
    '@/core/util/facade': { ...sessionReadCache(window), ...sessionStoreScope(window) },
  })
  return { webmail, switchSession() { generation = 'second'; window.dispatchEvent(new Event('auth')) } }
}

test('shared mailbox reads only matching grants, shares overlapping pages and checks again on reopen', async () => {
  const grants = Array.from({ length: 1200 }, (_, i) => ({
    connection_id: Math.floor(i / 400) + 1, locator: String(i), can_write: false,
  }))
  const offsets = []
  const { webmail } = setup(async (url, { params }) => {
    assert.equal(url, '/connections/shared')
    assert.equal(params.kind, 'mail_message')
    offsets.push(params.skip)
    return { data: grants.slice(params.skip, params.skip + params.limit) }
  })
  const signal = new AbortController().signal
  const [first, second] = await Promise.all([webmail.shared(1, signal), webmail.shared(2, signal)])
  assert.deepEqual(offsets, [0, 500])
  assert.deepEqual(first, grants.slice(0, 400))
  assert.deepEqual(second, grants.slice(400, 800))
  grants.splice(0, 400)
  assert.deepEqual(await webmail.shared(1, signal), [])
  assert.deepEqual(offsets, [0, 500, 0])
})

test('concurrent readers share only pending headers within the same mailbox and can cancel independently', async () => {
  const requests = []
  const { webmail, switchSession } = setup((url, { signal, params }) => {
    const read = deferred()
    requests.push({ ...read, url, params, signal })
    return read.promise
  })
  const leaving = new AbortController()
  const signal = new AbortController().signal
  const old = webmail.headers(1, ['same'], leaving.signal)
  const active = webmail.headers(1, ['same'], signal)
  const other = webmail.headers(2, ['same'], signal)
  await setImmediate()
  assert.deepEqual(requests.map(r => r.url), ['/connections/1/mail', '/connections/2/mail'])
  assert.deepEqual(requests[0].params, { message_ref: 'same', header_only: true })
  leaving.abort()
  await assert.rejects(old, { name: 'AbortError' })
  assert.equal(requests[0].signal.aborted, false)
  requests[0].resolve({ data: { ref: 'same', subject: 'First' } })
  assert.equal((await active)[0].subject, 'First')
  const repeated = webmail.headers(1, ['same'], signal)
  await setImmediate()
  assert.equal(requests.length, 3)
  await webmail.change(1, 'same', { action: 'flags', seen: true })
  await setImmediate()
  assert.equal(requests[2].signal.aborted, true)
  assert.equal(requests[1].signal.aborted, false)
  requests[3].resolve({ data: { ref: 'same', seen: true } })
  assert.equal((await repeated)[0].seen, true)
  switchSession()
  await assert.rejects(other, { name: 'AbortError' })
  assert.equal(requests[1].signal.aborted, true)
  const replacement = webmail.headers(2, ['same'], signal)
  await setImmediate()
  requests[1].resolve({ data: { ref: 'same', subject: 'Old session' } })
  requests[2].resolve({ data: { ref: 'same', subject: 'Old flags' } })
  requests[4].resolve({ data: { ref: 'same', subject: 'Replacement' } })
  assert.equal((await replacement)[0].subject, 'Replacement')
})

for (const held of ['first', 'second']) {
  test(`shared page rechecks only the changed message when the ${held} header is still loading`, async () => {
    const saved = deferred(), delayed = deferred()
    const calls = []
    let updated = false
    const { webmail } = setup(async (_url, { params: { message_ref: ref } }) => {
      calls.push(ref)
      const data = { ref, seen: updated && ref === 'first' }
      if (!updated && ref === held) await delayed.promise
      return { data }
    }, async () => { await saved.promise; updated = true; return { data: {} } })
    const write = webmail.change(1, 'first', { action: 'flags', seen: true })
    const read = webmail.headers(1, ['first', 'second'], new AbortController().signal)
    await setImmediate()
    assert.equal(calls.at(-1), held)
    saved.resolve()
    await write
    delayed.resolve()
    assert.deepEqual(await read, [{ ref: 'first', seen: true }, { ref: 'second', seen: false }])
    assert.deepEqual(calls.sort(), ['first', 'first', 'second'])
  })
}

test('switching sessions cancels both queued rechecks and unread headers', async () => {
  const delayed = deferred()
  const calls = []
  const { webmail, switchSession } = setup(async (_url, { params: { message_ref: ref } }) => {
    calls.push(ref)
    if (ref === 'second') await delayed.promise
    return { data: { ref } }
  })
  const read = webmail.headers(1, ['first', 'second', 'third'], new AbortController().signal)
  await setImmediate()
  await webmail.change(1, 'first', { action: 'flags', seen: true })
  switchSession()
  delayed.resolve()
  await assert.rejects(read, { name: 'AbortError' })
  assert.deepEqual(calls, ['first', 'second'])
})

test('a transport outage stops a shared page after one failed header and leaves it retryable', async () => {
  const outage = new axios.AxiosError('Network unavailable', 'ERR_NETWORK')
  const references = Array.from({ length: 500 }, (_, i) => String(i))
  let calls = 0
  let offline = true
  const { webmail } = setup(async (_url, { params }) => {
    calls++
    if (offline) throw outage
    return { data: { ref: params.message_ref } }
  })
  const signal = new AbortController().signal
  const failure = await webmail.headers(1, references, signal).catch(error => error)
  assert.equal(calls, 1)
  assert.equal(failure, outage)
  offline = false
  assert.deepEqual(await webmail.headers(1, references.slice(0, 2), signal), [{ ref: '0' }, { ref: '1' }])
})

test('missing shared messages preserve order but loss of mailbox access halts subsequent reads', async () => {
  const calls = []
  let reading = false
  const { webmail } = setup(async (_url, { params: { message_ref: ref } }) => {
    assert.equal(reading, false)
    reading = true
    calls.push(ref)
    await setImmediate()
    reading = false
    if (ref === 'gone' || ref === 'denied') throw { isAxiosError: true, response: { status: ref === 'gone' ? 404 : 403 } }
    return { data: { ref } }
  })
  const signal = new AbortController().signal
  assert.deepEqual(await webmail.headers(1, ['gone', 'ok'], signal), [null, { ref: 'ok' }])
  await assert.rejects(webmail.headers(1, ['denied', 'later'], signal), error => error.response.status === 403)
  assert.deepEqual(calls, ['gone', 'ok', 'denied'])
})

test('conversation grouping requires header ancestry and handles delayed parents and cycles', () => {
  const { groupMessages } = loadTypescript(new URL('../components/webmail/reading.ts', import.meta.url), {})
  const rows = ['a', 'b', 'c', 'd'].map(key => ({ ref: key, message_id: '<' + key + '@example.test>', subject: 'Same' }))
  rows[0].references = [rows[2].message_id]
  rows[1].in_reply_to = rows[0].message_id
  rows[2].references = [rows[1].message_id]
  assert.deepEqual(groupMessages(rows), [rows.slice(0, 3), [rows[3]]])
})

test('mail search combines quoted fields with ordinary words and keeps unknown operators', () => {
  const { searchTerms } = loadTypescript(new URL('../components/webmail/reading.ts', import.meta.url), {})
  const text = 'train subject:"booking reference" from:alex is:unread has:attachment after:2026-01-01 ticket:245'
  assert.deepEqual(searchTerms({ text }), { text: 'train ticket:245', subject: 'booking reference', from_address: 'alex',
    unread: true, has_attachments: true, since: '2026-01-01' })
})
