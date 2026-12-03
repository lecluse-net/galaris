import { test, expect } from '@playwright/test'
import { expectApi, openChat, watchApi } from './fixture.mjs'

const fixture = {
  roomId: '4c5c4065-adc0-4b9e-88eb-f05b4f7d0320',
  roomLabel: 'Synthetic Composer room',
  question: 'Does the synthetic station record a blue petal?',
  answer: 'The synthetic station recorded one blue petal.',
  model: 'gpt-4o-synthetic-browser-composer',
}
const provider = 'http://127.0.0.1:19090'

test('ordinary Composer submission appears after the native durable response without a reload', async ({ page, request }) => {
  test.skip(process.env.NATIVE_CHAT_PROFILE !== 'composer', 'Requires the isolated normal Chat recipe.')
  const seen = watchApi(page)
  const room = `/api/chat/rooms/${fixture.roomId}`
  const messageList = `${room}/messages`
  const activity = `${room}/activity`
  const composer = page.getByPlaceholder('Write a message…', { exact: true })
  const answer = page.locator('.message-row').filter({ hasText: fixture.answer })
  const path = response => new URL(response.url()).pathname

  try {
    await openChat(page, seen, fixture)
    await expectApi(seen, 'GET', `${room}/commands`)
    await expectApi(seen, 'GET', `${room}/draft`)
    await expect(composer).toBeEditable()

    const admitted = page.waitForResponse(response => path(response) === messageList
      && response.request().method() === 'POST' && response.status() === 201)
    const inProgress = page.waitForResponse(async response => {
      if (path(response) !== activity || response.status() !== 200) return false
      const body = await response.json().catch(() => null)
      return body?.items.some(item => ['FROZEN', 'CLAIMED', 'RUNNING'].includes(item.status) && !item.response_only)
    })
    await composer.fill(fixture.question)
    await composer.press('Enter')

    const posted = await admitted
    const body = posted.request().postDataJSON()
    const receipt = await posted.json()
    expect(body).toMatchObject({
      text: fixture.question,
      text_format: 'composer_with_topic',
      expected_deep: false,
      task_requested: false,
      topic_id: null,
      draft_revision: expect.any(Number),
      draft_file_keys: [],
    })
    expect(receipt).toMatchObject({
      room_id: fixture.roomId, external_id: body.client_message_id, text: fixture.question,
      direction: 'inbound', status: 'admitted', is_mine: true,
    })
    await inProgress
    await expect.poll(async () => (await (await request.get(`${provider}/fixture/state`)).json()).calls).toBe(1)
    await expect(answer).toHaveCount(0)

    const durable = page.waitForResponse(async response => {
      if (path(response) !== messageList || response.request().method() !== 'GET' || response.status() !== 200) return false
      const body = await response.json().catch(() => null)
      return body?.items.some(message => message.direction === 'outbound'
        && message.text === fixture.answer && message.reply_to === receipt.external_id)
    })
    expect((await request.post(`${provider}/fixture/release`)).status()).toBe(204)
    const messages = (await (await durable).json()).items
    const delivered = messages.find(message => message.direction === 'outbound')
    await expect(answer).toHaveCount(1)
    await expect(answer).toHaveAttribute('data-message-id', delivered.id)
    await expect(composer).toHaveValue('')
    expect(seen.some(entry => entry.method === 'POST' && entry.path.endsWith('/control'))).toBe(false)
    expect(await (await request.get(`${provider}/fixture/state`)).json()).toMatchObject({
      calls: 1, model: fixture.model, toolCount: 0,
    })

    await page.reload()
    await expect(answer).toHaveCount(1)
    await expect(answer).toHaveAttribute('data-message-id', delivered.id)
  } finally {
    await request.post(`${provider}/fixture/release`).catch(() => undefined)
  }
})
