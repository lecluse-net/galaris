import { expect, test } from '@playwright/test'
import { openChat, watchApi } from './fixture.mjs'

const fixture = {
  roomId: '4c5c4065-adc0-4b9e-88eb-f05b4f7d0320',
  roomLabel: 'Synthetic Composer room',
}
const objective = 'Inventory the synthetic lighthouse.'
const demand = `Create a task: ${objective}`
const reviewPath = '/api/services/action-authorizations'
const messages = `/api/chat/rooms/${fixture.roomId}/messages`
const activity = `/api/chat/rooms/${fixture.roomId}/activity`
const provider = 'http://127.0.0.1:19090/fixture/state'

function isResponse(response, method, path) {
  return new URL(response.url()).pathname === path && response.request().method() === method
}

test('the owner approves in another tab and receives the committed Task reply in the already-open Chat', async ({ page, request }, info) => {
  const seen = watchApi(page)
  const wakeups = []
  const subscriptions = []
  const eventNames = []
  const connections = new Set()
  let durable
  let number = 0
  let review
  let reviewRequests = []
  function observeOutgoing(payload, transport) {
    if (typeof payload !== 'string' || !/^42\["(events.subscribe|room.join)"/.test(payload)) return
    const [event, data] = JSON.parse(payload.slice(2))
    subscriptions.push({ transport, event, ...data })
  }
  page.on('request', request => {
    if (request.method() === 'POST' && new URL(request.url()).pathname === '/socket.io/') {
      request.postData()?.split('\x1e').forEach(part => observeOutgoing(part, 'polling'))
    }
  })
  page.on('websocket', socket => {
    if (new URL(socket.url()).pathname !== '/socket.io/') return
    const connection = ++number
    socket.on('close', () => connections.delete(connection))
    socket.on('framesent', ({ payload }) => {
      if (payload === '5') connections.add(connection)
      observeOutgoing(payload, 'websocket')
    })
    socket.on('framereceived', ({ payload }) => {
      if (typeof payload !== 'string') return
      if (payload.startsWith('40{')) connections.add(connection)
      if (!payload.startsWith('42[')) return
      const [event, envelope] = JSON.parse(payload.slice(2))
      eventNames.push({ connection, event })
      if (/^chat\.(personal_message|message|activity)$/.test(event) && envelope?.data?.room_id === fixture.roomId) {
        wakeups.push({ event, connection, ...envelope.data })
      }
    })
  })
  const history = page.getByRole('region', { name: 'Message history' })
  const result = history.locator('.message-row').filter({ hasText: 'Task created.' })
  try {
    await openChat(page, seen, fixture)
    await expect.poll(() => connections.size, { message: 'the Chat upgrades its real Socket.IO connection' }).toBeGreaterThan(0)
    const roomUrl = page.url()
    const documentStart = await page.evaluate(() => performance.timeOrigin)
    const navigations = []
    page.on('framenavigated', frame => {
      if (frame === page.mainFrame()) navigations.push(frame.url())
    })
    await expect.poll(() => connections.size, { message: 'the Chat tab upgrades its real Socket.IO connection' }).toBeGreaterThan(0)
    const composer = page.getByPlaceholder('Write a message…', { exact: true })
    await expect(composer).toBeEditable()
    await composer.fill(demand)
    const [post] = await Promise.all([
      page.waitForResponse(response => isResponse(response, 'POST', messages)),
      composer.press('Enter'),
    ])
    expect(post.status(), await post.text()).toBe(201)
    const input = await post.json()
    await expect.poll(() => seen.filter(item => item.method === 'GET' && item.path === activity).length).toBeGreaterThan(0)
    await expect(history.getByText(demand, { exact: true })).toBeVisible()
    await expect(result).toHaveCount(0)

    const permissionLink = page.getByRole('link', { name: 'Permissions', exact: true })
    await expect(permissionLink).toHaveAttribute('href', '/permissions')
    review = await page.context().newPage()
    reviewRequests = watchApi(review)
    const loaded = review.waitForResponse(response => isResponse(response, 'GET', reviewPath), { timeout: 15_000 })
    await review.goto(new URL(await permissionLink.getAttribute('href'), roomUrl).href)
    await expect(review.getByRole('heading', { name: 'Permissions', exact: true })).toBeVisible()
    const requests = await loaded
    expect(requests.status()).toBe(200)
    const pending = (await requests.json()).items.filter(item => item.capability_name === 'task_run')
    expect(pending).toHaveLength(1)
    const [{ id, status }] = pending
    expect(status).toBe('pending')

    const panel = review.getByRole('region', { name: 'Pending approvals', exact: true })
    await panel.getByRole('button', { name: 'Review request', exact: true }).click()
    const dialog = review.getByRole('dialog')
    await expect(dialog.getByText(objective, { exact: true }).first()).toBeVisible()
    const allow = dialog.getByRole('button', { name: 'Allow this action', exact: true })
    await expect.poll(() => connections.size).toBeGreaterThan(0)
    const beforeDecision = wakeups.length
    const connectedBefore = new Set(connections)
    const [answer] = await Promise.all([
      review.waitForResponse(response => isResponse(response, 'POST', `${reviewPath}/${id}/answer`)),
      allow.click(),
    ])
    expect(answer.status(), await answer.text()).toBe(200)
    expect(answer.request().postDataJSON()).toEqual({ approved: true })
    await expect(allow).toHaveAttribute('aria-pressed', 'true')
    await dialog.locator('.galaris-dialog-actions').getByRole('button', { name: 'Cancel', exact: true }).click()
    await expect(dialog).toHaveCount(0)

    // Read the committed journal through the real HTTP API using the review
    // tab's credential. This does not refresh or otherwise touch the Chat tab.
    const authorization = await answer.request().headerValue('authorization')
    expect(typeof authorization === 'string').toBe(true)
    let journal
    await expect.poll(async () => {
      const readback = await request.get(messages, { headers: { authorization } })
      expect(readback.status()).toBe(200)
      journal = (await readback.json()).items
      const reply = journal.find(message => message.direction === 'outbound' && message.reply_to === input.external_id)
      durable = reply && { id: reply.id, text: reply.text }
      return !!durable
    }, { message: 'the approved reply is durably readable without touching the Chat tab' }).toBe(true)
    expect(journal).toHaveLength(2)
    const reply = journal.find(message => message.direction === 'outbound')
    expect(reply.text).toMatch(/^Task created\. galaris:\/\/task\/[0-9a-f-]{36}$/)
    await expect.poll(() => wakeups.slice(beforeDecision).filter(item =>
      item.event === 'chat.personal_message' && item.message_id === reply.id), {
      message: 'the durable output wakes the original Chat connection after approval in the other tab',
    }).toEqual([expect.objectContaining({
      event: 'chat.personal_message', room_id: fixture.roomId, message_id: reply.id,
      is_new: true, personal_room: true,
    })])
    const notification = wakeups.slice(beforeDecision).find(item =>
      item.event === 'chat.personal_message' && item.message_id === reply.id)
    expect(connectedBefore.has(notification.connection)).toBe(true)
    await expect(result).toHaveCount(1)
    await expect(result).toHaveAttribute('data-message-id', reply.id)
    await expect(page).toHaveURL(roomUrl)
    expect(await page.evaluate(() => performance.timeOrigin)).toBe(documentStart)
    expect(navigations).toEqual([])
    expect((await (await request.get(provider)).json()).calls).toBe(0)
  } finally {
    await info.attach('native-chat-task-observed', {
      body: JSON.stringify({ seen, reviewRequests, subscriptions, eventNames, wakeups, durable }),
      contentType: 'application/json',
    })
    await review?.close()
  }
})
