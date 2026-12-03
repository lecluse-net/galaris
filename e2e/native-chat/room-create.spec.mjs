import { expect, test } from '@playwright/test'
import { expectApi, signIn, watchApi } from './fixture.mjs'

const rooms = '/api/chat/rooms'
const recipients = '/api/chat/recipients'
const agentCode = 'synthetic-browser-room-keeper'
const name = 'Synthetic Room Keeper'

function matches(response, method, path) {
  return response.request().method() === method && new URL(response.url()).pathname === path
}

test('creates a new private Chat from the real Agent card and reopens it after reload', async ({ page }, info) => {
  const seen = watchApi(page)
  try {
    await signIn(page, seen)
    const catalogue = page.waitForResponse(response => matches(response, 'GET', recipients))
    await page.goto('/chat')
    await expectApi(seen, 'GET', '/api/chat/status')
    await expectApi(seen, 'GET', rooms)
    const selection = await catalogue
    expect(selection.status(), 'the real Chat home must load GET /api/chat/recipients before it can offer a form').toBe(200)
    const { agents } = await selection.json()
    const agent = agents.find(item => item.code === agentCode)
    expect(agent).toMatchObject({ agent_id: expect.any(Number), display_name: name, active: true })

    await page.getByRole('button', { name: `New conversation with ${name}`, exact: true }).click()
    const dialog = page.getByRole('dialog').filter({ hasText: 'New conversation with an agent' })
    await expect(dialog.getByRole('textbox', { name: 'Conversation name', exact: true })).toHaveValue(name)
    await expect(dialog.getByRole('switch', { name: 'Show the last message in the list' })).toBeChecked()
    const created = page.waitForResponse(response => matches(response, 'POST', rooms))
    await dialog.getByRole('button', { name: 'Chat', exact: true }).click()

    const published = await created
    expect(published.status(), 'the real form must create a room with POST /api/chat/rooms').toBe(201)
    expect(published.request().postDataJSON()).toEqual({
      agent_id: agent.agent_id, label: name, topic_id: null, show_last_message: true,
    })
    const room = await published.json()
    const privateRoom = {
      agent_id: agent.agent_id, label: name, role: 'owner', kind: 'direct', conversation_type: 'text',
      topic_id: null, show_last_message: true, last_message: null, archived: false,
    }
    expect(room).toMatchObject(privateRoom)
    expect(room.id).toMatch(/^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/)
    expect(room.external_id).toMatch(new RegExp(`^chat:direct:${agent.agent_id}:\\d+:${room.id}$`))
    expect(room.members).toHaveLength(2)
    expect(room.members).toEqual(expect.arrayContaining([
      expect.objectContaining({ external_id: `agent:${agent.agent_id}`, role: 'member', is_ai: true }),
      expect.objectContaining({ external_id: expect.stringMatching(/^user:\d+$/), role: 'owner', is_ai: false }),
    ]))

    const path = `${rooms}/${room.id}`
    const deepLink = new RegExp(`[?&]room=${room.id}(?:&|$)`)
    const emptyConversation = page.locator('.message-timeline').getByText('No messages', { exact: true })
    await expectApi(seen, 'GET', path)
    await expect(page).toHaveURL(deepLink)
    await expect(dialog).toBeHidden()
    await expect(emptyConversation).toBeVisible()

    const beforeReload = seen.length
    const reopening = page.waitForResponse(response => matches(response, 'GET', path))
    await page.reload()
    const reopened = await reopening
    expect(reopened.status(), 'a fresh authenticated GET must find the same room after reload').toBe(200)
    expect(await reopened.json()).toMatchObject({ ...privateRoom, id: room.id, external_id: room.external_id })
    await expectApi(seen, 'GET', `${path}/messages`, 200, beforeReload)
    await expect(page).toHaveURL(deepLink)
    await expect(emptyConversation).toBeVisible()
    expect(seen.filter(item => item.path === rooms && item.method === 'POST')).toEqual([
      { path: rooms, method: 'POST', status: 201 },
    ])
  } finally {
    await info.attach('room-create-api-statuses', { contentType: 'application/json', body: JSON.stringify(seen) })
  }
})
