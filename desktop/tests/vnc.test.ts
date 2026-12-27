import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import test from 'node:test'
import { once } from 'node:events'
import { WebSocketServer, type WebSocket as Peer } from 'ws'
import { openDesktopSocket } from '../src/vnc/socket.ts'
import { DesktopTools } from '../src/vnc/tools.ts'
import { sendInput, type InputClient } from '../src/vnc/input.ts'
import { imageGeometry } from '../src/vnc/geometry.ts'
import { waitForFrame } from '../renderer/vnc.ts'

test('the socket releases cancelled reads and never sends input for late geometry', { timeout: 5000 }, async () => {
  const server = new WebSocketServer({ host: '127.0.0.1', port: 0 })
  const grant = new AbortController()
  try {
    await once(server, 'listening')
    const address = server.address()
    assert.ok(address && typeof address !== 'string')
    const owner = 'a'.repeat(64)
    const geometry = imageGeometry(800, 600, 1)
    let hold = false
    let clicks = 0
    let resume!: () => void
    let started!: () => void
    const waiting = new Promise<void>(resolve => { started = resolve })
    const blocked = new Promise<void>(resolve => { resume = resolve })
    const connected = once(server, 'connection')
    const ready = openDesktopSocket('http://127.0.0.1:' + address.port, grant,
      { relay: randomUUID(), token: 'test', access: 'test' }, async ({ signal }) =>
        new DesktopTools(signal, async () => ({
          geometry: async () => {
            if (hold) { started(); await blocked }
            return geometry
          },
          capture: async () => ({ geometry, image: new ArrayBuffer(16), capturedAt: 'test', refreshed: true }),
          input: { keyEvent() {}, pointerEvent() { clicks++ } }, close() {}
        }), owner))
    const peer = (await connected)[0] as Peer
    const read = async () => JSON.parse(String((await once(peer, 'message'))[0]))
    const send = (data: object) => peer.send(JSON.stringify(data))
    assert.equal((await read()).cancellation, true)
    send({ service_id: 1, owner: null })
    assert.equal((await read()).ready, true)
    assert.equal(await ready, '')
    const call = (name: string, args: object) => {
      const request = randomUUID()
      send({ request, session: randomUUID(), message: { method: 'tools/call',
        params: { name, arguments: args, _meta: { 'galaris.desktop/v1': owner } } } })
      return request
    }
    call('open', {})
    const { session_id } = JSON.parse((await read()).response.result.content[0].text)
    call('screenshot', { session_id })
    const { frame, geometry_generation } = JSON.parse((await read()).response.result.content[0].text)
    hold = true
    const cancel = call('mouse', { session_id, frame, geometry_generation, action: 'click', x: 1, y: 1 })
    await waiting
    send({ cancel })
    hold = false
    const next = call('status', { session_id })
    const reply = await read()
    assert.equal(reply.request, next)
    assert.equal(reply.response.result.isError, false)
    resume()
    send({ ping: true })
    assert.deepEqual(await read(), { pong: true })
    assert.equal(clicks, 0)
    assert.equal(grant.signal.aborted, false)
  } finally {
    grant.abort()
    for (const peer of server.clients) peer.terminate()
    server.close()
  }
})

function fixture(viewOnly = false, client?: InputClient) {
  const grant = new AbortController()
  const keys: [number, boolean][] = []
  const pointer: number[][] = []
  let closed = 0
  let geometry = imageGeometry(800, 600, 1)
  let refreshed = true
  const service = new DesktopTools(grant.signal, async () => ({
    geometry: async () => geometry,
    capture: async () => ({ geometry, image: new ArrayBuffer(16), capturedAt: new Date().toISOString(), refreshed }),
    input: client ?? {
      keyEvent(key, pressed) { keys.push([key, pressed]) },
      pointerEvent(x, y, mask) { pointer.push([x, y, mask]) }
    },
    close: () => { closed++ }
  }), viewOnly ? undefined : 'a'.repeat(64))
  const call = async (name: string, args: object = {}, owner = 'a'.repeat(64)) => {
    const reply = await service.handle({ request: randomUUID(), session: randomUUID(),
      message: { method: 'tools/call', params: { name, arguments: args, _meta: { 'galaris.desktop/v1': owner } } } })
    assert.ok('result' in reply)
    const content = reply.result.content as { type: string; text: string }[]
    return { error: reply.result.isError, content, data: reply.result.isError ? null : JSON.parse(content[0]!.text) }
  }
  return { grant, call, keys, pointer, closed: () => closed,
    setRefresh(value: boolean) { refreshed = value },
    resize(width: number, height: number, x = 0, y = 0) {
      geometry = imageGeometry(width, height, geometry.generation + 1, x, y)
    } }
}

test('a static stream stays observable but cannot confirm an action or authorize input', async () => {
  const { call, keys, grant, setRefresh } = fixture()
  const { session_id, view_only } = (await call('open')).data
  assert.equal(view_only, false)
  await call('screenshot', { session_id })
  const callbacks = new Map<number, VideoFrameRequestCallback>()
  const video = {
    requestVideoFrameCallback(callback: VideoFrameRequestCallback) { callbacks.set(1, callback); return 1 },
    cancelVideoFrameCallback(id: number) { callbacks.delete(id) }
  }
  setRefresh(await waitForFrame(video))
  assert.equal(callbacks.size, 0)
  const stale = await call('screenshot', { session_id })
  assert.equal(stale.content[1]?.type, 'image')
  assert.equal(stale.data.refreshed, false)
  assert.equal((await call('status', { session_id })).data.observed, false)
  assert.equal((await call('press', { session_id, frame: stale.data.frame, keys: ['Return'] })).error, true)
  const next = waitForFrame(video)
  callbacks.get(1)!(0, {} as VideoFrameCallbackMetadata)
  setRefresh(await next)
  const fresh = (await call('screenshot', { session_id })).data
  assert.equal(fresh.refreshed, true)
  assert.equal((await call('press', { session_id, frame: fresh.frame, keys: ['Return'] })).data.sent, true)
  assert.deepEqual(keys, [[0xff0d, true], [0xff0d, false]])
  grant.abort()
})

test('a capture-only grant rejects input and an old close cannot release a new session', async () => {
  const { call, keys, grant, closed } = fixture(true)
  const { session_id, view_only } = (await call('open')).data
  assert.equal(view_only, true)
  assert.equal((await call('screenshot', { session_id })).data.refreshed, true)
  assert.equal((await call('type', { session_id, frame: 1, text: 'not allowed' })).error, true)
  assert.equal(keys.length, 0)
  assert.equal((await call('close', { session_id })).data.closed, true)
  const next = (await call('open')).data.session_id
  assert.equal((await call('close', { session_id }, 'b'.repeat(64))).error, true)
  assert.equal((await call('close', { session_id })).data.closed, true)
  assert.equal(closed(), 1)
  assert.equal((await call('screenshot', { session_id })).error, true)
  assert.equal((await call('screenshot', { session_id: next })).error, false)
  grant.abort()
  assert.equal(closed(), 2)
})

test('resizing invalidates observations even when the JPEG size stays the same', async () => {
  const { call, pointer, resize, grant } = fixture()
  resize(3200, 1800)
  const { session_id } = (await call('open')).data
  const first = (await call('screenshot', { session_id })).data
  const drag = { session_id, frame: first.frame, action: 'drag', x: 0, y: 0, end_x: first.width - 1, end_y: first.height - 1,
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
  assert.equal((await call('mouse', { ...drag, frame: second.frame })).error, true)
  assert.equal(pointer.length, 0)
  assert.equal((await call('mouse', { ...drag, frame: second.frame, geometry_generation: second.geometry_generation })).data.sent, true)
  assert.deepEqual(pointer.slice(0, 2), [[-3840, 50, 0], [-3840, 50, 1]])
  assert.deepEqual(pointer.slice(-2), [[-1, 2209, 1], [-1, 2209, 0]])
  resize(900, 1600)
  const portrait = (await call('screenshot', { session_id })).data
  assert.equal(portrait.frame, 3)
  assert.equal((await call('mouse', { session_id, frame: portrait.frame, action: 'click', x: 337, y: 600,
    geometry_generation: portrait.geometry_generation })).data.sent, true)
  assert.deepEqual(pointer.slice(-3), [[450, 800, 0], [450, 800, 1], [450, 800, 0]])
  grant.abort()
})

test('one principal can observe and act across MCP exchanges until the local grant is revoked', async () => {
  const { grant, call, keys, pointer, closed } = fixture()
  assert.equal((await call('open', {}, '')).error, true)
  assert.equal((await call('open', { host: 'another.invalid' })).error, true)
  assert.equal((await call('open', {}, 'b'.repeat(64))).error, true)
  const { session_id } = (await call('open')).data
  const other = 'b'.repeat(64)
  assert.equal((await call('open', {}, other)).error, true)
  assert.equal((await call('screenshot', { session_id }, other)).error, true)
  assert.equal((await call('close', { session_id }, other)).error, true)
  const action = { session_id, frame: 1, geometry_generation: 1, action: 'click', x: 200, y: 120 }
  assert.equal((await call('mouse', action)).error, true)
  const frame = await call('screenshot', { session_id })
  assert.equal(frame.content[1]?.type, 'image')
  assert.equal(frame.data.uri, null)
  for (const change of [{ geometry_generation: 2 }, { x: 800 }, { y: -1 }, { action: 'drag' }, { action: 'scroll', delta: 25 }]) {
    assert.equal((await call('mouse', { ...action, ...change })).error, true)
  }
  assert.equal((await call('mouse', action)).data.sent, true)
  assert.equal((await call('mouse', action)).error, true)
  const next = (await call('screenshot', { session_id })).data
  assert.equal((await call('mouse', action)).error, true)
  assert.deepEqual(pointer, [[200, 120, 0], [200, 120, 1], [200, 120, 0]])
  const fields = { session_id, frame: next.frame }
  assert.equal((await call('press', { ...fields, keys: ['Control', 'Control'] })).error, true)
  assert.equal((await call('type', { ...fields, text: 'Unsupported 💡' })).error, true)
  const text = 'Bonjour, été !'
  assert.equal((await call('type', { ...fields, text })).data.sent, true)
  assert.deepEqual(keys, [...text].flatMap(c => [[c.charCodeAt(0), true], [c.charCodeAt(0), false]]))
  for (const [delta, mask] of [[2, 16], [-2, 8]] as const) {
    const { frame } = (await call('screenshot', { session_id })).data
    assert.equal((await call('mouse', { ...action, frame, action: 'scroll', delta })).data.sent, true)
    assert.deepEqual(pointer.slice(-5).map(event => event[2]), [0, mask, 0, mask, 0])
  }
  grant.abort()
  assert.equal(closed(), 1)
  assert.equal((await call('screenshot', { session_id })).error, true)
  assert.equal((await call('open')).error, true)
})

test('closing a VNC grant releases the desktop and discards late captures', async () => {
  const { call, grant, closed } = fixture()
  const session_id = (await call('open')).data.session_id
  const frame = call('screenshot', { session_id })
  const concurrent = call('type', { session_id, frame: 1, text: 'unwanted' })
  grant.abort()
  assert.equal((await frame).error, true)
  assert.equal((await concurrent).error, true)
  assert.equal(closed(), 1)
})

test('keyboard chords release modifiers and an interrupted drag releases the mouse', async () => {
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
  await sendInput(peer, { kind: 'press', keys: ['Control', 'a'] }, abort.signal)
  assert.deepEqual(keys, [[65507, true], [97, true], [97, false], [65507, false]])
  await assert.rejects(sendInput(peer,
    { kind: 'mouse', action: 'drag', x: 10, y: 20, endX: 170, endY: 180, delta: 0 }, abort.signal))
  assert.deepEqual(pointer, [[10, 20, 0], [10, 20, 1], [20, 30, 1], [20, 30, 0]])
})

test('lost input acknowledgements release all keys and buttons without retrying the action', async () => {
  const keys: [number, boolean][] = []
  const buttons: number[] = []
  const client: InputClient = {
    async keyEvent(key, pressed) {
      keys.push([key, pressed])
      if (!pressed && key === 97) throw new Error('Synthetic key release failure')
    },
    async pointerEvent(_x, _y, mask) {
      buttons.push(mask)
      if (mask) throw new Error('Synthetic button press failure')
    }
  }
  for (const [name, args] of [
    ['press', { keys: ['Control', 'Shift', 'a'] }],
    ['mouse', { geometry_generation: 1, action: 'double_click', x: 10, y: 15 }]
  ] as const) {
    const { call, closed } = fixture(false, client)
    const { session_id } = (await call('open')).data
    const { frame } = (await call('screenshot', { session_id })).data
    const request = { ...args, session_id, frame }
    assert.equal((await call(name, request)).error, true)
    assert.equal((await call(name, request)).error, true)
    assert.equal(closed(), 1)
  }
  assert.deepEqual(keys, [[0xffe3, true], [0xffe1, true], [97, true], [97, false], [0xffe1, false], [0xffe3, false]])
  assert.deepEqual(buttons, [0, 1, 0])
})

test('local revocation during typing releases the active key before closing the driver', async () => {
  const events: [number, boolean, number][] = []
  const { call, grant, closed } = fixture(false, {
    keyEvent(key, pressed) {
      if (pressed) grant.abort()
      events.push([key, pressed, closed()])
    },
    pointerEvent() {}
  })
  const { session_id } = (await call('open')).data
  const { frame } = (await call('screenshot', { session_id })).data
  assert.equal((await call('type', { session_id, frame, text: 'abc' })).error, true)
  assert.deepEqual(events, [[97, true, 0], [97, false, 0]])
  assert.equal(closed(), 1)
})

test('only the session owner can interrupt typing and close waits for key release', async () => {
  let markPressed!: () => void
  let resume!: () => void
  const pressed = new Promise<void>(resolve => { markPressed = resolve })
  const pending = new Promise<void>(resolve => { resume = resolve })
  const keys: [number, boolean][] = []
  const { call, closed, grant } = fixture(false, {
    async keyEvent(key, down) {
      keys.push([key, down])
      if (down) { markPressed(); await pending }
    },
    pointerEvent() {}
  })
  const { session_id } = (await call('open')).data
  const { frame } = (await call('screenshot', { session_id })).data
  const typing = call('type', { session_id, frame, text: 'abc' })
  await pressed
  assert.equal((await call('close', { session_id }, 'b'.repeat(64))).error, true)
  assert.equal((await call('close', { session_id: randomUUID() })).error, true)
  const closing = call('close', { session_id })
  assert.equal(closed(), 0)
  resume()
  assert.equal((await typing).error, true)
  assert.equal((await closing).data.closed, true)
  assert.deepEqual(keys, [[97, true], [97, false]])
  assert.equal(closed(), 1)

  const next = (await call('open')).data.session_id
  const shot = (await call('screenshot', { session_id: next })).data
  const checking = call('press', { session_id: next, frame: shot.frame, keys: ['Return'] })
  assert.equal((await call('close', { session_id: next })).data.closed, true)
  assert.equal((await checking).error, true)
  assert.deepEqual(keys, [[97, true], [97, false]])
  assert.equal(closed(), 2)
  grant.abort()
})

test('slow typing releases its current key and never continues past the input deadline', async t => {
  const keys: [number, boolean][] = []
  const { call, closed } = fixture(false, {
    keyEvent(key, down) {
      keys.push([key, down])
      if (down) t.mock.timers.tick(8000)
    },
    pointerEvent() {}
  })
  const { session_id } = (await call('open')).data
  const { frame } = (await call('screenshot', { session_id })).data
  t.mock.timers.enable({ apis: ['setTimeout'] })
  assert.equal((await call('type', { session_id, frame, text: 'abc' })).error, true)
  assert.deepEqual(keys, [[97, true], [97, false]])
  assert.equal(closed(), 1)
  assert.equal((await call('open')).error, true)
})

test('a driver abort during button release cannot be mistaken for a successful close', async () => {
  let closing: ReturnType<typeof call> | undefined
  const { call, closed } = fixture(false, {
    keyEvent() {},
    pointerEvent(_x, _y, mask) {
      if (mask) closing = call('close', { session_id })
      else if (closing) throw Object.assign(new Error('Synthetic release failure'), { name: 'AbortError' })
    }
  })
  const { session_id } = (await call('open')).data
  const { frame, geometry_generation } = (await call('screenshot', { session_id })).data
  assert.equal((await call('mouse', { session_id, frame, geometry_generation, action: 'click', x: 2, y: 3 })).error, true)
  assert.equal((await closing)?.error, true)
  assert.equal(closed(), 1)
  assert.equal((await call('open')).error, true)
})
