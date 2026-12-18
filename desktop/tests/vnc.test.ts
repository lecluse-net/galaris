import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import test from 'node:test'
import { DesktopTools, type Input } from '../src/vnc/tools.ts'
import { imageGeometry } from '../src/vnc/geometry.ts'

function fixture() {
  const grant = new AbortController()
  const sent: Input[] = []
  let closed = 0
  let geometry = imageGeometry(800, 600, 1)
  const service = new DesktopTools(grant.signal, async () => ({
    geometry: async () => geometry,
    capture: async () => ({ geometry, image: new ArrayBuffer(16), capturedAt: new Date().toISOString() }),
    send: async input => { sent.push(input) }, close: () => { closed++ }
  }))
  const call = async (name: string, args: object = {}, owner = 'a'.repeat(64)) => {
    const reply = await service.handle({ request: randomUUID(), session: randomUUID(),
      message: { method: 'tools/call', params: { name, arguments: args, _meta: { 'galaris.desktop/v1': owner } } } })
    assert.ok('result' in reply)
    const content = reply.result.content as { type: string; text: string }[]
    return { error: reply.result.isError, content, data: reply.result.isError ? null : JSON.parse(content[0]!.text) }
  }
  return { grant, call, sent, closed: () => closed,
    resize(width: number, height: number, x = 0, y = 0) {
      geometry = imageGeometry(width, height, geometry.generation + 1, x, y)
    } }
}

test('resizing invalidates observations even when the JPEG size stays the same', async () => {
  const { call, sent, resize, grant } = fixture()
  resize(3200, 1800)
  const { session_id } = (await call('open')).data
  const first = (await call('screenshot', { session_id })).data
  const drag = { session_id, action: 'drag', x: 0, y: 0, end_x: first.width - 1, end_y: first.height - 1,
    geometry_generation: first.geometry_generation }
  resize(3840, 2160, -3840, 50)
  assert.equal((await call('mouse', drag)).error, true)
  const status = (await call('status', { session_id })).data
  assert.equal(status.observed, false)
  assert.equal(status.frame, 1)
  const second = (await call('screenshot', { session_id })).data
  assert.equal(second.width, first.width)
  assert.equal(second.height, first.height)
  assert.equal(second.source_width, 3840)
  assert.equal(second.source_height, 2160)
  assert.equal((await call('mouse', drag)).error, true)
  assert.equal((await call('mouse', { ...drag, geometry_generation: second.geometry_generation })).data.sent, true)
  assert.deepEqual(sent, [{ kind: 'mouse', action: 'drag', x: -3840, y: 50, endX: -1, endY: 2209, delta: 0 }])
  resize(900, 1600)
  const portrait = (await call('screenshot', { session_id })).data
  assert.equal(portrait.frame, 3)
  assert.equal((await call('mouse', { session_id, action: 'click', x: 337, y: 600,
    geometry_generation: portrait.geometry_generation })).data.sent, true)
  assert.deepEqual(sent[1], { kind: 'mouse', action: 'click', x: 450, y: 800, endX: 450, endY: 800, delta: 0 })
  grant.abort()
})

test('one principal can observe and act across MCP exchanges until the local grant is revoked', async () => {
  const { grant, call, sent, closed } = fixture()
  assert.equal((await call('open', {}, '')).error, true)
  assert.equal((await call('open', { host: 'another.invalid' })).error, true)
  const { session_id } = (await call('open')).data
  const other = 'b'.repeat(64)
  assert.equal((await call('open', {}, other)).error, true)
  assert.equal((await call('screenshot', { session_id }, other)).error, true)
  assert.equal((await call('close', { session_id }, other)).error, true)
  const action = { session_id, geometry_generation: 1, action: 'click', x: 200, y: 120 }
  assert.equal((await call('mouse', action)).error, true)
  const frame = await call('screenshot', { session_id })
  assert.equal(frame.content[1]?.type, 'image')
  assert.equal(frame.data.uri, null)
  for (const change of [{ geometry_generation: 2 }, { x: 800 }, { y: -1 }, { action: 'drag' }, { action: 'scroll', delta: 25 }]) {
    assert.equal((await call('mouse', { ...action, ...change })).error, true)
  }
  assert.equal((await call('mouse', action)).data.sent, true)
  assert.equal((await call('mouse', action)).error, true)
  assert.equal(sent.length, 1)
  await call('screenshot', { session_id })
  assert.equal((await call('press', { session_id, keys: ['Control', 'Control'] })).error, true)
  assert.equal((await call('type', { session_id, text: 'Bonjour, été !' })).data.sent, true)
  grant.abort()
  assert.equal(closed(), 1)
  assert.equal((await call('screenshot', { session_id })).error, true)
  assert.equal((await call('open')).error, true)
})

test('closing a VNC grant releases the desktop and discards late captures', async () => {
  const { call, grant, closed } = fixture()
  const session_id = (await call('open')).data.session_id
  const frame = call('screenshot', { session_id })
  const concurrent = call('type', { session_id, text: 'unwanted' })
  grant.abort()
  assert.equal((await frame).error, true)
  assert.equal((await concurrent).error, true)
  assert.equal(closed(), 1)
})

test('keyboard chords release modifiers and an interrupted drag releases the mouse', async () => {
  const { sendInput } = await import('../src/vnc/input.ts')
  const abort = new AbortController()
  const keys: [number, boolean][] = []
  const pointer: number[][] = []
  const peer = {
    keyEvent(key: number, pressed: boolean) { keys.push([key, pressed]) },
    pointerEvent(x: number, y: number, buttons: number) {
      pointer.push([x, y, buttons])
      if (buttons && x > 10) abort.abort()
    }
  }
  await sendInput(peer, key => key === 'Control' ? 65507 : 97, { kind: 'press', keys: ['Control', 'a'] }, abort.signal)
  assert.deepEqual(keys, [[65507, true], [97, true], [97, false], [65507, false]])
  await assert.rejects(sendInput(peer, () => 0,
    { kind: 'mouse', action: 'drag', x: 10, y: 20, endX: 170, endY: 180, delta: 0 }, abort.signal))
  assert.deepEqual(pointer, [[10, 20, 0], [10, 20, 1], [20, 30, 1], [20, 30, 0]])
})
