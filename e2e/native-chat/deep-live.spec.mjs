import { expect, test } from '@playwright/test'
import { expectApi, openChat, watchApi } from './fixture.mjs'

const fixture = {
  roomId: '4c5c4065-adc0-4b9e-88eb-f05b4f7d0320',
  roomLabel: 'Synthetic Deep room',
  question: 'Does the synthetic station record a blue petal?',
  answer: 'The synthetic station recorded one blue petal.',
  model: 'gpt-4o-synthetic-browser-composer',
}
const room = `/api/chat/rooms/${fixture.roomId}`
const messages = `${room}/messages`
const deep = `${room}/deep`
const provider = 'http://127.0.0.1:19090'

function matches(response, method, path) {
  return response.request().method() === method && new URL(response.url()).pathname === path
}

test('the real Composer activates Deep and displays a committed live reply without reload', async ({ page, request }, info) => {
  const seen = watchApi(page)
  const wakeups = []
  let socketOpen = false
  page.on('websocket', socket => {
    if (new URL(socket.url()).pathname !== '/socket.io/') return
    socket.on('framereceived', ({ payload }) => {
      if (typeof payload !== 'string') return
      if (payload === '3probe' || payload.startsWith('40{')) socketOpen = true
      if (!/^42\["chat\.(deep|personal_message)"/.test(payload)) return
      const [event, envelope] = JSON.parse(payload.slice(2))
      if (envelope.data?.room_id === fixture.roomId) wakeups.push({ event, ...envelope.data })
    })
  })
  const composer = page.getByPlaceholder('Write a message…', { exact: true })
  const roomToolbar = page.getByRole('toolbar').filter({ hasText: fixture.roomLabel })
  const badge = roomToolbar.getByRole('status').filter({ hasText: /^Deep$/ })
  const answer = page.locator('.message-row').filter({ hasText: fixture.answer })
  async function submit(text, expected) {
    const response = page.waitForResponse(item => matches(item, 'POST', messages))
    await composer.fill(text)
    await composer.press('Enter')
    const receipt = await response
    expect(receipt.status(), `Composer admits ${text}`).toBe(201)
    expect(receipt.request().postDataJSON()).toMatchObject({ text, expected_deep: expected, topic_id: null })
    return receipt.json()
  }
  try {
    await openChat(page, seen, fixture)
    await expectApi(seen, 'GET', `${room}/commands`)
    await expectApi(seen, 'GET', deep)
    await expect.poll(() => socketOpen, { message: 'the browser establishes the actual Socket.IO connection' }).toBe(true)
    await expect(composer).toBeEditable()
    await expect(badge).toHaveCount(0)
    await submit('@deep', false)
    await expect(badge).toBeVisible()

    const running = page.waitForResponse(async response => {
      if (!matches(response, 'GET', deep) || response.status() !== 200) return false
      const body = await response.json().catch(() => null)
      return body?.enabled === true && body.submissions.some(item => item.state === 'running')
    })
    const incoming = await submit(fixture.question, true)
    const runningItem = (await (await running).json()).submissions.find(item => item.message_id === incoming.id)
    expect(runningItem?.state).toBe('running')
    await expect.poll(async () => (await (await request.get(`${provider}/fixture/state`)).json()).calls).toBe(1)
    await expect(answer).toHaveCount(0)

    const completed = page.waitForResponse(async response => {
      if (!matches(response, 'GET', deep) || response.status() !== 200) return false
      const body = await response.json().catch(() => null)
      return body?.submissions.some(item => item.id === runningItem.id && item.state === 'completed')
    })
    const beforeRelease = wakeups.length
    expect((await request.post(`${provider}/fixture/release`)).status()).toBe(204)
    const done = (await (await completed).json()).submissions.find(item => item.id === runningItem.id)
    await expect.poll(() => wakeups.slice(beforeRelease)).toContainEqual({
      event: 'chat.personal_message', room_id: fixture.roomId, message_id: done.response_message_id,
      is_new: true, personal_room: true,
    })
    await expect.poll(() => wakeups.slice(beforeRelease)).toContainEqual({ event: 'chat.deep', room_id: fixture.roomId })
    await expect(answer).toHaveCount(1)
    await expect(answer).toBeVisible()
    await expect(answer).toHaveAttribute('data-message-id', done.response_message_id)
    await expect(composer).toHaveValue('')

    await submit('@deep', true)
    await expect(badge).toHaveCount(0)
    const reopened = page.waitForResponse(response => matches(response, 'GET', deep))
    await page.reload()
    expect(await (await reopened).json()).toMatchObject({ enabled: false, submissions: [done] })
    await expect(badge).toHaveCount(0)
    await expect(answer).toHaveAttribute('data-message-id', done.response_message_id)
    expect(await (await request.get(`${provider}/fixture/state`)).json()).toMatchObject({
      calls: 1, model: fixture.model, toolCount: 0,
    })
  } finally {
    await request.post(`${provider}/fixture/release`).catch(() => undefined)
    await info.attach('native-deep-observations', { contentType: 'application/json', body: JSON.stringify({ seen, wakeups }) })
  }
})
