import { expect, test } from '@playwright/test'
import { fixture, openChat, watchApi } from './fixture.mjs'

const room = `/api/chat/rooms/${fixture.roomId}`
const launch = '/api/processes/internal/definitions/synthetic_browser_binary_process/runs'
const title = 'Synthetic inspection'
const question = 'Does the synthetic specimen pass inspection?'

function watchChatSocket(page) {
  const state = { upgraded: false, joined: false, messages: [] }
  const socketPath = url => new URL(url).pathname === '/socket.io/'
  const event = frame => typeof frame === 'string' && frame.startsWith('42[')
    ? JSON.parse(frame.slice(2)) : []
  const sent = frame => {
    const [name, data] = event(frame)
    if (name === 'room.join' && data?.room === `ChatRoom:${fixture.roomId}`) state.joined = true
  }
  // The actual Socket.IO client may send the room join during Engine.IO's
  // polling handshake. Store only room-scoped events, never its auth frames.
  page.on('request', request => {
    if (request.method() === 'POST' && socketPath(request.url())) {
      request.postData()?.split('\x1e').forEach(sent)
    }
  })
  page.on('websocket', socket => {
    if (!socketPath(socket.url())) return
    socket.on('framesent', ({ payload }) => {
      if (payload === '5') state.upgraded = true
      sent(payload)
    })
    socket.on('framereceived', ({ payload }) => {
      const [name, { data } = {}] = event(payload)
      if ((name === 'chat.personal_message' || name === 'chat.message')
          && data?.room_id === fixture.roomId && data.personal_room === true) {
        state.messages.push({ name, id: data.message_id, new: data.is_new })
      }
    })
  })
  return state
}

function matches(response, method, path, status = 200) {
  return response.request().method() === method && new URL(response.url()).pathname === path
    && response.status() === status
}

test('a native BPMN choice is answered once in the already-open private Chat', async ({ page, request }, info) => {
  const seen = watchApi(page)
  const socket = watchChatSocket(page)
  const choice = page.getByRole('region', { name: title })
  const yes = choice.getByRole('button', { name: 'Yes', exact: true })
  const no = choice.getByRole('button', { name: 'No', exact: true })
  try {
    await openChat(page, seen)
    await expect(page.getByText(fixture.answer, { exact: true })).toBeVisible()
    await expect(choice).toHaveCount(0)
    await expect.poll(() => ({ upgraded: socket.upgraded, joined: socket.joined }), {
      message: 'real Chromium socket completes upgrade and joins the already-open private room',
    }).toEqual({ upgraded: true, joined: true })
    const navigation = await page.evaluate(() => performance.timeOrigin)

    // Definition publication is seeded because this package has no native
    // graphical launcher for this route. Admission uses the real actor's HTTP
    // session, with the browser already connected in its own session.
    const login = await request.post('/api/auth/login-json', {
      data: { email: process.env.NATIVE_CHAT_TEST_EMAIL, password: process.env.NATIVE_CHAT_TEST_PASSWORD },
    })
    expect(login.status()).toBe(200)
    const headers = { Authorization: `Bearer ${(await login.json()).access_token}` }
    const read = await request.get(room, { headers })
    expect(read.status()).toBe(200)
    const { agent_id } = await read.json()
    expect(agent_id).toEqual(expect.any(Number))

    const launchedHistory = page.waitForResponse(async response => matches(response, 'GET', `${room}/messages`)
      && (await response.json()).items.some(item => item.interaction?.title === title))
    const started = await request.post(launch, {
      headers,
      data: { agent_id, input: {}, idempotency_key: 'synthetic-browser-process-choice' },
    })
    expect(started.status(), `native Process admission: ${await started.text()}`).toBe(202)
    const run = `/api/processes/internal/runs/${(await started.json()).run_id}`

    await expect(choice.getByText(question, { exact: true })).toBeVisible()
    await expect(yes).toBeEnabled()
    await expect(no).toBeEnabled()
    const { items: live } = await (await launchedHistory).json()
    const prompts = live.filter(item => item.interaction?.title === title)
    expect(prompts).toHaveLength(1)
    const prompt = prompts[0]
    expect(prompt.interaction).toMatchObject({ status: 'PENDING', can_answer: true })
    await expect.poll(() => socket.messages.some(entry => entry.id === prompt.id && entry.new
      && entry.name === 'chat.personal_message')).toBe(true)
    expect(await page.evaluate(() => performance.timeOrigin)).toBe(navigation)

    const answered = page.waitForResponse(response => matches(response, 'POST', `${room}/interactions/${prompt.interaction.id}/answer`))
    await yes.click()
    const answerResponse = await answered
    expect(answerResponse.request().postDataJSON()).toEqual({ option_id: 'true' })
    expect(await answerResponse.json()).toMatchObject({ status: 'RESOLVED', selected_option_id: 'true', can_answer: false })
    await expect(yes).toHaveAttribute('aria-pressed', 'true')
    await expect(yes).toBeDisabled()
    await expect(no).toBeDisabled()
    expect(await page.evaluate(() => performance.timeOrigin)).toBe(navigation)

    async function readRun() {
      const state = await request.get(run, { headers })
      expect(state.status()).toBe(200)
      return state.json()
    }
    const result = {
      status: 'success', node_statuses: { entry: 'success', confirmation: 'success', accept: 'success' },
      operational: { activities: [] },
    }
    await expect.poll(readRun).toMatchObject(result)
    expect((await readRun()).node_statuses).toEqual(result.node_statuses)

    const replay = page.waitForResponse(response => matches(response, 'GET', `${room}/messages`))
    await page.reload()
    const { items: persisted } = await (await replay).json()
    await expect(choice).toHaveCount(1)
    await expect(yes).toBeDisabled()
    await expect(yes).toHaveAttribute('aria-pressed', 'true')
    const reopened = persisted.filter(item => item.interaction?.id === prompt.interaction.id)
    expect(reopened).toHaveLength(1)
    expect(reopened[0].interaction).toMatchObject({ status: 'RESOLVED', selected_option_id: 'true', can_answer: false })
    const receipts = persisted.filter(item => item.interaction_answer?.reference === prompt.interaction.reference)
    expect(receipts).toHaveLength(1)
    expect(receipts[0].interaction_answer).toEqual({ title, reference: prompt.interaction.reference, answer: 'Yes' })
    const receipt = page.locator(`[data-message-id="${receipts[0].id}"]`)
    await expect(receipt).toBeVisible()
    await expect(receipt).toContainText('Yes')
    expect((await readRun()).node_statuses).toEqual(result.node_statuses)
  } finally {
    await info.attach('private-chat-transport', { contentType: 'application/json', body: JSON.stringify({ socket, seen }) })
  }
})
