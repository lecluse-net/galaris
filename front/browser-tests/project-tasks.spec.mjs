import { test, expect, mount, jsonRoute } from './fixtures.mjs'

test('switch tasks directly by title or number without carrying a note into another task', async ({ page }) => {
  const tasks = ['First example', 'Second example'].map((title, index) => ({
    id: index + 1, title, status: 'NEW', status_label: 'New', priority: 'NORMAL', progress: 0,
    comments: [], attachments: [], relations: [], topics: [], ancestors: [], can_comment: true,
    resource_uri: 'galaris://task/' + (index + 1),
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
  await page.route('**/api/project/comment', route => {
    const { id, content } = route.request().postDataJSON()
    tasks.find(task => task.id === id).comments.push({ id: 1, content, created_at: '2026-01-01T10:00:00Z', author_user_id: 1 })
    return route.fulfill({ json: { id: 1 } })
  })
  await editor.click()
  await expect(page.getByRole('button', { name: 'Font color', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Block equation', exact: true }).click()
  await expect(page.getByRole('dialog', { name: 'Equation editor' })).toBeVisible()
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Code block', exact: true }).click()
  await editor.locator('pre').click()
  await page.keyboard.insertText('if (a < b) {\n  run()\n}')
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  await expect(page.getByRole('log').locator('pre code')).toHaveText('if (a < b) {\n  run()\n}')
  await expect(editor).toHaveText('')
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
  await page.getByRole('button', { name: 'Notes', exact: true }).click()
  await expect(page.getByRole('log').locator('pre code')).toBeVisible()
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
  const uri = 'galaris://task/23'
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

test('project access and task selection follow the browser session', async ({ page }) => {
  const project = { id: 1, label: 'Field survey', description: 'Map the new walking paths.', icon: 'folder:green', count: 3,
    can_manage: true, sharing: { level: 'private', can_write: false, grants: [
      { kind: 'team', id: 1, label: 'Design', can_write: false },
      { kind: 'agent', id: 1, label: 'Atlas', can_write: true },
    ] } }
  const options = { route: '/project', shell: true, privileges: ['PROJECT_ACCESS', 'PROJECT_EDIT'] }
  const projects = [
    { id: 1, label: project.label, icon: project.icon, can_write: true, current: false },
    { id: 2, label: 'Exhibition', icon: null, can_write: true, current: true },
  ]
  const lists = []
  await page.route('**/api/project/catalog', route => route.fulfill({ json: {
    projects, principals: [], trackers: [], categories: [], statuses: [],
  } }))
  await page.route('**/api/project/list', route => {
    lists.push(route.request().postDataJSON().project_id)
    return route.fulfill({ json: { items: [], total: 0 } })
  })
  await jsonRoute(page, '**/api/project/projects', [
    project,
    { ...project, id: 2, label: 'Exhibition', can_manage: false, description: 'Prepare the gallery for opening day.', icon: 'folder:iris',
      sharing: { level: 'public', can_write: false, grants: [] } },
    { ...project, id: 3, label: 'Research', count: 0, icon: null, description: '',
      sharing: { level: 'private', can_write: false, grants: [] } },
  ])
  const enter = () => mount(page, 'app/project/pages/index.vue', options)
  await enter()
  const shared = page.getByRole('article', { name: project.label })
  await expect(shared.getByLabel('Design: Read')).toBeVisible()
  await expect(shared.getByLabel('Atlas: Write')).toBeVisible()
  await expect(page.getByRole('article', { name: 'Research' })).toContainText('Private')
  await expect(page.getByRole('article', { name: 'Exhibition' }).getByLabel('Public: Read')).toBeVisible()
  await jsonRoute(page, '**/api/project/project', {
    ...project, lock_version: 1, sharing: { ...project.sharing, owner: null, options: [], owner_groups: [] },
  })
  await shared.getByRole('button', { name: 'Edit', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Project', exact: true })
  await expect(dialog.getByRole('textbox', { name: 'Project name' })).toHaveValue(project.label)
  await page.keyboard.press('Escape')
  await expect(dialog).toBeHidden()
  expect(lists).toEqual([])
  await shared.getByRole('button', { name: 'Open tasks for Field survey' }).press('Enter')
  await expect.poll(() => lists).toEqual([1])
  await enter()
  await expect.poll(() => lists).toEqual([1, 1])
  await page.getByRole('combobox', { name: 'Project', exact: true }).click()
  await page.getByRole('option', { name: 'Exhibition' }).click()
  await expect.poll(() => lists).toEqual([1, 1, 2])
  await page.getByRole('link', { name: 'Projects', exact: true }).click()
  await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.path)).toBe('/project/projects')
  await page.evaluate(async () => (await import('/core/api.ts')).invalidateSessionRequests())
  await enter()
  await expect(shared).toBeVisible()
  expect(lists).toEqual([1, 1, 2])
  await shared.click()
  await expect.poll(() => lists.at(-1)).toBe(1)
  projects.shift()
  await jsonRoute(page, '**/api/project/projects', [])
  await enter()
  await expect(page.getByText('No accessible projects.')).toBeVisible()
  expect(lists).toEqual([1, 1, 2, 1])
})
