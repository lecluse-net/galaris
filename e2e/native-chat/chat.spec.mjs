import { expect, test } from '@playwright/test'
import { collectPageErrors } from '../page-errors.mjs'
import { expectApi, fixture, openChat, watchApi } from './fixture.mjs'

const roomPath = `/api/chat/rooms/${fixture.roomId}`

async function expectConversation(page, responses, since = 0) {
  await expectApi(responses, 'GET', roomPath, 200, since)
  await expectApi(responses, 'GET', `${roomPath}/messages`, 200, since)
  await expectApi(responses, 'GET', `${roomPath}/activity`, 200, since)
  // Rendering a visible message acknowledges its journal cursor. If this
  // prerequisite is missing, the actual store clears the room's projection.
  await expectApi(responses, 'POST', `${roomPath}/read`, 200, since)
  const discussion = page.locator('.message-timeline')
  await expect(discussion.getByText(fixture.answer, { exact: true })).toBeVisible()
  const activity = discussion.getByRole('button', { name: /^(Details|Détails)$/ })
  await expect(activity).toContainText(fixture.tool)
  return activity
}

test('opens a stored Chat conversation and activity, then reopens it after reload', async ({ page }, testInfo) => {
  const errors = collectPageErrors(page)
  const responses = watchApi(page)
  try {
    await openChat(page, responses)
    await expectConversation(page, responses)
    const beforeReload = responses.length
    await page.reload()
    await expectApi(responses, 'POST', '/api/auth/refresh', 200, beforeReload)
    await expectConversation(page, responses, beforeReload)
    expect(errors()).toEqual([])
  } finally {
    await testInfo.attach('api-statuses', {
      body: JSON.stringify(responses, null, 2),
      contentType: 'application/json',
    })
  }
})
