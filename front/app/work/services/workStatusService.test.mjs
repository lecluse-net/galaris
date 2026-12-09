import assert from 'node:assert/strict'
import test from 'node:test'
import { loadTypescript } from '../../../test-support/load-typescript.mjs'
import * as activity from '../workActivity.ts'

const service = loadTypescript(new URL('./workStatusService.ts', import.meta.url), {
  '@/core/i18n': { i18n: { global: { t: key => key } } }, '../workActivity': activity,
})

test('terminal statuses use semantic tones and unknown statuses have a safe fallback', () => {
  assert.equal(service.getWorkStatusTone('SUCCESS'), 'success')
  assert.equal(service.getWorkStatusTone('ERROR'), 'error')
  assert.equal(service.getWorkStatusTone('EXEC'), 'active')
  assert.equal(service.getWorkStatusTone('unknown'), 'neutral')
})

test('manual pauses take precedence over automatic wait and the execution phase', () => {
  assert.equal(service.getWorkOperationalIcon({ status: 'EXEC', paused: false }), 'play_circle')
  assert.equal(service.getWorkOperationalIcon({ status: 'EXEC', paused: true, data: { pause_reasons: ['await'] } }), 'hourglass_top')
  assert.equal(service.getWorkOperationalIcon({ status: 'EXEC', paused: true, data: { pause_reasons: ['await', 'user'] } }), 'pause_circle')
  assert.equal(service.pauseBadge({ paused: true, data: { pause_reasons: ['await', 'user'] } }).waiting, false)
  assert.equal(service.pauseBadge({ paused: true, data: { pause_reasons: ['input'] } }).waiting, true)
  assert.equal(service.pauseBadge({ paused: true, data: { pause_reasons: ['input', 'user'] } }).waiting, false)
  const heldByAgent = { paused: true, data: { pause_reasons: ['input', 'agent:7:00000000-0000-4000-8000-000000000001'] } }
  assert.equal(service.isManuallyPaused(heldByAgent), true)
  assert.equal(service.pauseBadge(heldByAgent).waiting, false)
})
