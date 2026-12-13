import { test, expect, mount, jsonRoute } from './fixtures.mjs'

test('switch tasks directly by title or number without carrying a note into another task', async ({ page }) => {
  const tasks = ['First example', 'Second example'].map((title, index) => ({
    id: index + 1, title, status: 'NEW', status_label: 'New', priority: 'NORMAL', progress: 0,
    comments: [], attachments: [], relations: [], topics: [], ancestors: [], can_comment: true,
    resource_uri: 'galaris://project_task/' + (index + 1),
  }))
  await jsonRoute(page, '**/api/project/catalog', { projects: [], principals: [], trackers: [], categories: [], statuses: [] })
  await page.route('**/api/project/get', route => route.fulfill({ json: tasks[route.request().postDataJSON().id - 1] }))
  await page.route('**/api/project/list', route => {
    const { parent_id, search } = route.request().postDataJSON()
    const items = parent_id ? [] : tasks.filter(item => !search || item.title.includes(search) || String(item.id) === search)
    return route.fulfill({ json: { items, total: items.length } })
  })
  await mount(page, 'app/project/components/TaskDialog.vue', {
    props: { taskId: 1 }, privileges: ['PROJECT_ACCESS', 'PROJECT_COMMENT'],
  })
  const search = page.getByRole('combobox', { name: 'Search tasks' })
  await expect(page.getByRole('heading', { name: 'First example' })).toBeVisible()
  await search.fill('Second')
  await page.getByRole('option', { name: '#2 Second example' }).click()
  await expect(page.getByRole('heading', { name: 'Second example' })).toBeVisible()
  await expect(page.getByRole('dialog')).toHaveCount(1)
  const editor = page.locator('[data-editor-surface]')
  await editor.fill('Unfinished note')
  await search.fill('#1')
  await expect(page.getByRole('option', { name: '#1 First example' })).toBeVisible()
  await search.press('Enter')
  await expect(page.getByRole('heading', { name: 'First example' })).toBeVisible()
  await expect(editor).not.toContainText('Unfinished note')
  await page.setViewportSize({ width: 390, height: 844 })
  await page.evaluate(() => window.testApp.dark(true))
  await search.fill('2')
  await search.press('Enter')
  await expect(page.getByRole('heading', { name: 'Second example' })).toBeVisible()
})

test('failed sends keep the draft and retry with the current task reference', async ({ page }) => {
  const room = { id: 'room-task', label: 'Sample conversation', kind: 'direct', agent_id: 7,
    agent_name: 'Alice', writable: true, members: [], unread_count: 0, conversation_type: 'text' }
  const base = '**/api/chat/rooms/room-task'
  for (const [url, json] of [
    ['**/api/chat/status', { enabled: true, chat_enabled: true }],
    ['**/api/chat/inbox', { unread_count: 0 }],
    ['**/api/chat/rooms?*', { items: [room], total: 1 }],
    ['**/api/chat/emojis/frequent', { items: [] }],
    [base, room], [base + '/activity?*', { items: [], total: 0 }],
    [base + '/commands', { commands: [] }], [base + '/read', {}],
    [base + '/messages?*', { items: [], total: 0, page: 1 }],
    [base + '/messages/*/previews*', []], [base + '/speech/status*', { available_agent_ids: [] }],
  ]) await jsonRoute(page, url, json)
  await page.route('**/api/chat/agents/7/avatar', route => route.fulfill({ status: 404 }))
  const uri = 'galaris://project_task/23'
  await jsonRoute(page, '**/api/chat/objects/*/conversation', { room_id: room.id })
  await jsonRoute(page, base + '?*', room)
  const sent = []
  await page.route(base + '/messages', route => {
    const body = route.request().postDataJSON()
    sent.push(body)
    if (sent.length === 1) return route.fulfill({ status: 422, body: 'Invalid message' })
    return route.fulfill({ status: 201, json: { id: body.client_message_id, external_id: body.client_message_id,
      room_id: room.id, direction: 'inbound', text: body.text, files: [], is_mine: true,
      created_at: new Date().toISOString(), status: 'admitted' } })
  })
  await mount(page, 'app/chat/components/EmbeddedConversationPanel.vue', {
    props: { objectUri: uri }, privileges: ['CHAT_SEND'], containerStyle: { height: '720px' },
  })
  // A stored conversation is selected without using the picker.
  const input = page.getByPlaceholder('Write a message…')
  await input.fill('Sample question')
  await input.press('Enter')
  await expect(page.getByRole('alert')).toContainText('HTTP 422')
  await expect(input).toHaveValue('Sample question')
  expect(sent.map(body => body.object_uri)).toEqual([uri])
  await page.getByRole('button', { name: 'Retry' }).click()
  await expect(input).toHaveValue('')
  await input.fill('Another question')
  await input.press('Enter')
  await expect(input).toHaveValue('')
  expect(sent.map(body => body.object_uri)).toEqual([uri, uri, uri])
  expect(sent[1].text).toBe('Sample question')
})
