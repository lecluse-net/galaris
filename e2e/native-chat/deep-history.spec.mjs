import { expect, test } from '@playwright/test'
import { fixture, openChat, watchApi } from './fixture.mjs'

const room = `/api/chat/rooms/${fixture.roomId}`
const deep = `${room}/deep`
const submission = '4c5c4065-adc0-4b9e-88eb-f05b4f7d0331'
const events = `${deep}/${submission}/events`
const draft = `${room}/draft`

function matches(response, method, path) {
  return response.request().method() === method && new URL(response.url()).pathname === path
}

test('the real Chat replays a closed Deep trace after opening and reloading', async ({ page }, info) => {
  const seen = watchApi(page)
  const timeline = page.locator('.message-timeline')
  const message = 'Read the synthetic archived sensor.'
  const failure = 'The harness received HTTP error 502.'
  async function replay(action) {
    const overview = page.waitForResponse(response => matches(response, 'GET', deep))
    const activity = page.waitForResponse(response => matches(response, 'GET', events))
    // On a baseline missing the endpoint, the overview fails before the
    // app requests events. Keep that real first failure as the diagnostic.
    activity.catch(() => undefined)
    await action()
    const response = await overview
    expect(response.status(), 'the real Chat must receive the Deep history for this room').toBe(200)
    const history = await response.json()
    expect(history).toMatchObject({ enabled: false, submissions: [{
      id: submission, state: 'failed', sequence: 2, has_activity: true,
      approvals: [], failure: { code: 'http', http_status: 502 },
    }] })
    const eventResponse = await activity
    expect(eventResponse.status()).toBe(200)
    expect((await eventResponse.json()).map(event => [event.sequence, event.kind]))
      .toEqual([[1, 'activity'], [2, 'failure']])
    expect(await response.text()).not.toContain('synthetic-private-checkpoint')
    await expect(timeline.getByText(message, { exact: true })).toBeVisible()
    const failureTrace = timeline.locator('.message-row').filter({ hasText: failure })
    await expect(failureTrace).toHaveCount(1)
    await failureTrace.getByRole('button', { name: 'Details', exact: true }).click()
    const detail = failureTrace.locator('.trace-detail')
    await detail.getByText('read_archived_sensor', { exact: true }).click()
    await expect(detail.getByText('One synthetic archived measurement.', { exact: true })).toBeVisible()
  }
  try {
    await replay(() => openChat(page, seen))
    await replay(() => page.reload())
    expect(seen.some(entry => ['POST', 'PUT', 'DELETE'].includes(entry.method) && entry.path.startsWith(deep))).toBe(false)
  } finally {
    await info.attach('deep-history-api-statuses', { contentType: 'application/json', body: JSON.stringify(seen) })
  }
})

test('the real Composer saves and reloads a draft with the normal scheduler', async ({ page }, info) => {
  const seen = watchApi(page)
  try {
    const opened = page.waitForResponse(response => matches(response, 'GET', draft))
    await openChat(page, seen)
    const initial = await opened
    expect(initial.status()).toBe(200)
    expect(await initial.json()).toEqual({ revision: 0, content: null })
    const body = 'An unsent synthetic draft for the observatory.'
    const input = page.getByPlaceholder('Write a message…', { exact: true })
    const saving = page.waitForResponse(response => matches(response, 'PUT', draft))
    await input.fill(body)
    const saved = await saving
    expect(saved.status()).toBe(200)
    expect(saved.request().postDataJSON()).toMatchObject({ expected_revision: 0, content: { text: body } })
    const receipt = await saved.json()
    expect(receipt).toMatchObject({ revision: 1, content: { text: body } })
    const reopened = page.waitForResponse(response => matches(response, 'GET', draft))
    await page.reload()
    const restored = await reopened
    expect(restored.status()).toBe(200)
    expect(await restored.json()).toEqual(receipt)
    await expect(input).toHaveValue(body)
    expect(seen.filter(entry => entry.method === 'POST' && entry.path === `${room}/messages`)).toEqual([])
  } finally {
    await info.attach('native-draft-api-statuses', { contentType: 'application/json', body: JSON.stringify(seen) })
  }
})
