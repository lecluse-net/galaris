import { test, expect, mount, jsonRoute, setPrivileges } from './fixtures.mjs'

for (const legacy of [false, true]) {
  test(`parent changes can be cancelled or saved alone and with the title (${legacy ? 'legacy' : 'current'} API)`, async ({ page }) => {
    const parent = { id: 2, title: 'Release checklist', can_write: true, parent_id: null }
    const task = { id: 8, title: 'Check packaging', status: 'NEW', status_label: 'New', priority: 'NORMAL',
      start_date: null, due_date: null, parent_id: 1, ancestors: [{ id: 1, title: 'Planning' }], lock_version: 3, progress: 0,
      comments: [], attachments: [], relations: [], topics: [], can_write: true, resource_uri: 'galaris://task/8' }
    await jsonRoute(page, '**/api/project/catalog', { projects: [], principals: [], trackers: [], categories: [], statuses: [] })
    await page.route('**/api/project/get', route => route.fulfill({ json: legacy ? task : { ...task, subtasks: [] } }))
    await jsonRoute(page, '**/api/project/list', { items: [parent], total: 1 })
    const edits = []
    function applyParent(id) {
      task.parent_id = id
      task.ancestors = id ? [parent] : []
    }
    const moves = []
    await page.route('**/api/project/preview', route => route.fulfill({ json: {
      old_parent_id: task.parent_id, preview_token: 'preview-' + task.lock_version,
    } }))
    await page.route('**/api/project/move', route => {
      const command = route.request().postDataJSON()
      moves.push(command)
      if (command.expected_lock_version !== task.lock_version || command.preview_token !== 'preview-' + task.lock_version) {
        return route.fulfill({ status: 409, json: {} })
      }
      applyParent(command.parent_id)
      task.lock_version++
      return route.fulfill({ json: { id: task.id } })
    })
    await page.route('**/api/project/edit', route => {
      const command = route.request().postDataJSON()
      edits.push(command)
      task.title = command.title ?? task.title
      if (!legacy) applyParent(command.parent_id)
      task.lock_version++
      return route.fulfill({ json: { id: task.id } })
    })
    await mount(page, 'app/project/components/TaskDialog.vue', {
      props: { taskId: task.id }, privileges: ['PROJECT_ACCESS', 'PROJECT_EDIT'],
    })
    const title = page.getByRole('textbox', { name: 'Task title' })
    const save = page.getByRole('button', { name: 'Save', exact: true })
    const clear = page.getByRole('button', { name: 'Remove parent task' })
    const search = page.getByRole('combobox', { name: 'Parent task' })
    await expect(search).toHaveValue('#1 Planning')
    await clear.click()
    await expect(save).toBeEnabled()
    await page.getByRole('button', { name: 'Cancel', exact: true }).click()
    await expect(search).toHaveValue('#1 Planning')
    await expect(save).toBeDisabled()
    expect(edits).toHaveLength(0)
    await search.fill('Release')
    await page.getByRole('option', { name: '#2 Release checklist' }).click()
    await expect(search).toHaveValue('#2 Release checklist')
    expect(moves).toHaveLength(0)
    await expect(save).toBeEnabled()
    expect(edits).toHaveLength(0)
    await save.click()
    await expect.poll(() => edits.length).toBe(1)
    await expect.poll(() => task.parent_id).toBe(2)
    await expect(search).toBeEnabled()
    await expect(search).toHaveValue('#2 Release checklist')
    await title.fill('Check shipping labels')
    await clear.click()
    await expect(search).toHaveValue('')
    expect(edits).toHaveLength(1)
    await save.click()
    await expect.poll(() => edits.length).toBe(2)
    await expect.poll(() => task.parent_id).toBeNull()
    await expect(search).toBeEnabled()
    await expect(search).toHaveValue('')
    await expect(title).toHaveValue('Check shipping labels')
    expect(edits).toMatchObject([
      { id: 8, parent_id: 2, expected_lock_version: 3 },
      { id: 8, parent_id: null, title: 'Check shipping labels', expected_lock_version: legacy ? 5 : 4 },
    ])
    expect(moves).toHaveLength(legacy ? 2 : 0)
  })
}

test('access-token renewal preserves a pending task edit, its draft and its retry event', async ({ page }) => {
  const task = { id: 8, title: 'Check packaging', status: 'NEW', status_label: 'New', priority: 'NORMAL',
    start_date: null, due_date: null, parent_id: null, ancestors: [], lock_version: 1, progress: 0, comments: [], attachments: [],
    relations: [], topics: [], can_write: true, resource_uri: 'galaris://task/8' }
  const edits = []
  let renewals = 0, details = 0, catalogues = 0
  await page.route('**/api/auth/refresh', route => route.fulfill({
    json: { access_token: 'renewed-' + ++renewals, token_type: 'bearer' },
  }))
  await page.route('**/api/project/catalog', route => {
    catalogues++
    return route.fulfill({ json: { projects: [], principals: [], trackers: [], categories: [], statuses: [] } })
  })
  await page.route('**/api/project/get', route => { details++; return route.fulfill({ json: task }) })
  await page.route('**/api/project/edit', route => {
    const command = route.request().postDataJSON()
    edits.push(command)
    if (edits.length === 1) return route.fulfill({ status: 401, json: { detail: 'Expired' } })
    if (edits.length === 2) return route.fulfill({ status: 503, json: { detail: 'Write unavailable' } })
    task.title = command.title
    task.lock_version++
    return route.fulfill({ json: { id: task.id } })
  })
  await mount(page, 'app/project/components/TaskDialog.vue', {
    props: { taskId: task.id }, privileges: ['PROJECT_ACCESS', 'PROJECT_EDIT'],
  })
  const title = page.getByRole('textbox', { name: 'Task title' })
  const save = page.getByRole('button', { name: 'Save', exact: true })
  await expect(title).toHaveValue(task.title)
  await expect(save).toBeDisabled()
  await title.fill('Verify packing slips')
  await save.click()
  await expect(page.getByRole('alert')).toContainText('Write unavailable')
  await expect(save).toBeEnabled()
  await page.evaluate(async () => (await import('/core/api.ts')).refreshAccessToken())
  await expect(title).toHaveValue('Verify packing slips')
  await save.click()
  await expect.poll(() => task.lock_version).toBe(2)
  await expect(title).toBeEditable()
  await expect(save).toBeDisabled()
  await expect(title).toHaveValue('Verify packing slips')
  expect(renewals).toBe(2)
  expect(edits[0].event_id).toBeTruthy()
  expect(edits).toEqual([edits[0], edits[0], edits[0]])
  // Opening and reconciling each save are the only reasons to read again.
  await expect.poll(() => [details, catalogues]).toEqual([3, 3])
  await setPrivileges(page, [])
  await expect(title).toHaveCount(0)
})

test('a failed topic assignment after creation identifies the saved task and can be retried on reopening', async ({ page }) => {
  const topic = { id: 'release', revision: 1, title: 'Release notes', description: '', keywords: [] }
  const catalog = { projects: [{ id: 1, label: 'Shipping', icon: 'folder' }], principals: [], trackers: [], categories: [], statuses: [] }
  const privileges = ['PROJECT_ACCESS', 'PROJECT_EDIT', 'TOPIC_EDIT', 'AGENT_MANAGE_ALL']
  const task = { id: 42, project_id: 1, title: 'Pack boxes', status: 'NEW', priority: 'NORMAL',
    parent_id: null, start_date: null, due_date: null, ancestors: [], lock_version: 1, progress: 0,
    comments: [], attachments: [], relations: [], subtasks: [], topics: [], can_write: true }
  let created = 0
  let attempts = 0
  await jsonRoute(page, '**/api/project/catalog', catalog)
  await jsonRoute(page, '**/api/topics?*', { items: [topic], total: 1 })
  await jsonRoute(page, '**/api/topics/release', topic)
  await page.route('**/api/project/create', route => {
    created++
    return route.fulfill({ json: { id: task.id } })
  })
  await page.route('**/api/project/get', route => route.fulfill({ json: task }))
  await page.route('**/api/project/topic', route => {
    expect(route.request().postDataJSON()).toMatchObject({ id: task.id, topic_id: topic.id, expected_lock_version: 1 })
    if (++attempts === 1) return route.fulfill({ status: 409, json: {} })
    task.topics = [topic]
    task.lock_version++
    return route.fulfill({ json: { id: task.id } })
  })
  async function pick() {
    await page.getByRole('button', { name: 'No topic', exact: true }).click()
    await page.getByRole('combobox', { name: 'Topic', exact: true }).fill('Release')
    await page.getByRole('option', { name: topic.title }).click()
    await expect(page.getByRole('button', { name: topic.title, exact: true })).toBeVisible()
  }
  await mount(page, 'app/project/components/TaskDialog.vue', { props: { draft: { catalog, projectId: 1 } }, privileges })
  await page.getByRole('textbox', { name: 'Task title' }).fill(task.title)
  await pick()
  expect(attempts).toBe(0)
  await page.getByRole('button', { name: 'Create task', exact: true }).click()
  await expect(page.getByText(/Task #42 was created/)).toBeVisible()
  await mount(page, 'app/project/components/TaskDialog.vue', { props: { taskId: task.id }, privileges })
  await pick()
  expect(attempts).toBe(2)
  expect(created).toBe(1)
})

test('linking and unlinking a topic preserves the task draft', async ({ page }) => {
  const topic = { id: 'release', revision: 3, title: 'Release notes', description: 'Public changes', keywords: [] }
  const historical = { id: 'archive', title: 'Packaging' }
  const task = { id: 8, title: 'Check packaging', status: 'NEW', status_label: 'New', priority: 'NORMAL',
    parent_id: null, ancestors: [], lock_version: 1, progress: 0, comments: [], attachments: [],
    relations: [], topics: [topic, historical], can_write: true, resource_uri: 'galaris://task/8' }
  await jsonRoute(page, '**/api/project/catalog', { projects: [], principals: [], trackers: [], categories: [], statuses: [] })
  await page.route('**/api/project/get', route => route.fulfill({ json: task }))
  await jsonRoute(page, '**/api/topics?*', { items: [topic], total: 1 })
  await page.route('**/api/project/topic', route => {
    const command = route.request().postDataJSON()
    if (command.topic_id !== topic.id || command.id !== task.id) return route.fulfill({ status: 422, json: {} })
    task.topics = [{ id: topic.id, title: topic.title }]
    task.lock_version++
    return route.fulfill({ json: { id: task.id } })
  })
  await page.route('**/api/project/untopic', route => {
    const command = route.request().postDataJSON()
    if (!task.topics.some(item => item.id === command.topic_id) || command.id !== task.id) return route.fulfill({ status: 422, json: {} })
    task.topics = task.topics.filter(item => item.id !== command.topic_id)
    task.lock_version++
    return route.fulfill({ json: { id: task.id } })
  })
  await jsonRoute(page, '**/api/topics/release', topic)
  await mount(page, 'app/project/components/TaskDialog.vue', {
    props: { taskId: task.id }, privileges: ['PROJECT_ACCESS', 'PROJECT_EDIT', 'TOPIC_EDIT', 'AGENT_MANAGE_ALL'],
  })
  const title = page.getByRole('textbox', { name: 'Task title' })
  await title.fill('Unfinished packaging draft')
  const legacy = page.getByRole('button', { name: historical.title, exact: true })
  const confirmation = page.getByRole('dialog').filter({ hasText: /Remove the link to Packaging/ })
  await expect(legacy).toBeVisible()
  await legacy.click()
  await expect(confirmation).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(confirmation).toBeHidden()
  await expect(legacy).toBeVisible()
  await legacy.click()
  await expect(confirmation.getByRole('button', { name: 'OK' })).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(legacy).toBeHidden()
  await page.getByRole('button', { name: topic.title, exact: true }).click()
  await page.getByRole('dialog', { name: 'Topic', exact: true }).getByRole('button', { name: /clear/i }).click()
  await page.getByRole('button', { name: 'No topic', exact: true }).click()
  const picker = page.getByRole('dialog', { name: 'Link topic', exact: true })
  await picker.getByRole('combobox', { name: 'Topic', exact: true }).fill('Release')
  await page.getByRole('option', { name: 'Release notes' }).click()
  await page.getByRole('button', { name: 'Release notes', exact: true }).click()
  await page.getByRole('dialog', { name: 'Topic', exact: true }).getByRole('button', { name: /clear/i }).click()
  await expect(page.getByRole('button', { name: 'No topic', exact: true })).toBeVisible()
  await expect(title).toHaveValue('Unfinished packaging draft')
})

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

test('a task opens the selected child work and stays open when details close', async ({ page }) => {
  const parent = { id: 'root', label: 'Prepare release', status: 'SUCCESS', paused: false, revision: 1, data: {} }
  const child = { ...parent, id: 'child', parent_id: parent.id, label: 'Review packaging' }
  const task = { id: 8, title: 'Release checklist', status: 'NEW', status_label: 'New', priority: 'NORMAL',
    ancestors: [], comments: [], attachments: [], relations: [], subtasks: [], topics: [], report: { works: [child, parent] } }
  await jsonRoute(page, '**/api/project/catalog', { projects: [], principals: [], trackers: [], categories: [], statuses: [] })
  await jsonRoute(page, '**/api/project/get', task)
  await jsonRoute(page, '**/api/work/child', { ...child, llm_calls: [] })
  await jsonRoute(page, '**/api/work/child/children?summary=true', [])
  await jsonRoute(page, '**/api/work/child/budget', { work_id: child.id, limits: {}, usage: {}, exceeded: false })
  await mount(page, 'app/project/components/TaskDialog.vue', {
    props: { taskId: task.id }, privileges: ['PROJECT_ACCESS', 'WORK_ACCESS'],
  })
  await page.getByRole('tab', { name: 'Execution' }).click()
  const row = page.getByRole('button', { name: /Review packaging/ })
  await row.press('Enter')
  await expect(page.getByRole('dialog')).toHaveCount(2)
  await expect(page.getByRole('dialog').last()).toContainText(child.label)
  await page.keyboard.press('Escape')
  await expect(page.getByRole('dialog')).toHaveCount(1)
  await expect(row).toBeVisible()
})

test('task history compares consecutive versions across comments and reports combined changes', async ({ page }) => {
  const snapshot = { title: 'Release checklist', priority: 'NORMAL', progress: 0, status: 'NEW' }
  const event = { actor_user_id: 1, occurred_at: '2026-03-01T10:00:00Z', changes: {} }
  const task = { id: 8, ...snapshot, status_label: 'New', ancestors: [], comments: [], attachments: [],
    relations: [], subtasks: [], topics: [], events: [
      { ...event, id: 'edit', event_type: 'edit', version: 2, snapshot: { ...snapshot, priority: 'HIGH' },
        changes: { parent_change: 'detached', description_changed: true } },
      { ...event, id: 'note', event_type: 'comment', version: null, snapshot: null },
      { ...event, id: 'create', event_type: 'create', version: 1, snapshot },
    ] }
  await jsonRoute(page, '**/api/project/catalog', { projects: [], principals: [], trackers: [], categories: [], statuses: [] })
  await jsonRoute(page, '**/api/project/get', task)
  await mount(page, 'app/project/components/TaskDialog.vue', {
    props: { taskId: task.id }, privileges: ['PROJECT_ACCESS'],
  })
  await page.getByRole('tab', { name: 'History' }).click()
  const edit = page.getByRole('row').filter({ hasText: 'Priority changed' })
  await expect(edit).toContainText('Parent task removed')
  await expect(edit).toContainText('Description changed')
  await expect(edit).not.toContainText('Title changed')
  await expect(edit).not.toContainText(snapshot.title)
})
