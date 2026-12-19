import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import test from 'node:test'
import { waylandDesktop } from '../src/vnc/wayland.ts'
import { DesktopTools } from '../src/vnc/tools.ts'

test('Wayland helper delivers RFB input on the observed monitor and stops on a failed acknowledgement',
  { skip: process.platform !== 'linux', timeout: 15_000 }, async t => {
    execFileSync('sh', ['tests/build-monitor.sh', 'dist-native/test-monitor'], { stdio: 'inherit' })
    const grant = new AbortController()
    t.after(() => grant.abort())
    const source = await waylandDesktop('./dist-native/test-monitor', grant.signal, () => grant.abort())
    const tools = new DesktopTools(grant.signal, async () => source, 'a'.repeat(64))
    const call = async (name: string, args: object = {}) => {
      const reply = await tools.handle({ request: randomUUID(), session: randomUUID(),
        message: { method: 'tools/call', params: { name, arguments: args, _meta: { 'galaris.desktop/v1': 'a'.repeat(64) } } } })
      assert.ok('result' in reply)
      const content = reply.result.content as { text: string; data?: string }[]
      return reply.result.isError ? null : { ...JSON.parse(content[0]!.text), jpeg: content[1]?.data }
    }
    const { session_id, view_only } = await call('open')
    assert.equal(view_only, false)
    const before = await call('screenshot', { session_id })
    assert.equal(before.refreshed, true)
    assert.equal(Buffer.from(before.jpeg, 'base64').subarray(0, 3).toString('hex'), 'ffd8ff')
    const click = { session_id, action: 'click', x: before.width - 1, y: before.height - 1,
      geometry_generation: before.geometry_generation, frame: before.frame }
    assert.equal((await call('mouse', click)).sent, true)
    assert.equal(await call('mouse', click), null)
    const next = await call('screenshot', { session_id })
    assert.equal((await call('type', { session_id, frame: next.frame, text: 'Bonjour, été !' })).sent, true)
    const after = await call('screenshot', { session_id })
    assert.notEqual(after.jpeg, before.jpeg)
    // The test portal rejects scrolling. No successful receipt or reuse after failure.
    assert.equal(await call('mouse', { ...click, frame: after.frame, action: 'scroll', delta: 1 }), null)
    assert.equal(grant.signal.aborted, true)
    assert.equal(await call('open'), null)
  })
