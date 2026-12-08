import assert from 'node:assert/strict'
import test from 'node:test'

import { shouldAnimateWorkStatus } from './workActivity.ts'

test('queued and waiting attempts do not suggest active work', () => {
  for (const operationalState of ['QUEUED', 'WAITING', 'PAUSED', 'TERMINAL']) {
    assert.equal(shouldAnimateWorkStatus({ status: 'EXEC', operationalState }), false)
  }
  assert.equal(shouldAnimateWorkStatus({ status: 'EXEC', operationalState: 'RUNNING' }), true)
  assert.equal(shouldAnimateWorkStatus({ status: 'SUCCESS', operationalState: 'RUNNING' }), false)
})

test('an active execution phase is animated', () => {
  assert.equal(shouldAnimateWorkStatus({ status: 'EXEC', paused: false }), true)
})

test('a suspended work never keeps an active phase animation', () => {
  assert.equal(shouldAnimateWorkStatus({ status: 'DISPATCH', paused: true }), false)
  assert.equal(shouldAnimateWorkStatus({ status: 'EXEC', paused: true }), false)
})

test('a static phase is never animated', () => {
  assert.equal(shouldAnimateWorkStatus({ status: 'CREATE', paused: false }), false)
  assert.equal(shouldAnimateWorkStatus({ status: 'SUCCESS', paused: false }), false)
})
