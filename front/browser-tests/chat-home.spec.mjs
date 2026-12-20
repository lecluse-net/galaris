import { test, expect, mount, jsonRoute } from './fixtures.mjs'

const agent = { agent_id: 7, connection_id: 1, code: 'alice', display_name: 'Alice', active: true, suggested_room_label: 'Alice (3)' }
const otherAgent = { agent_id: 8, connection_id: 2, code: 'alexandrine', display_name: 'Alexandrine Montclair', active: true, suggested_room_label: 'Alexandrine Montclair' }
const message = { id: 'message-a', room_id: 'room-a', text: 'Here is the outline for your next project.', files: [], sender: null, created_at: '2026-09-25T14:30:00Z', is_mine: false, status: 'sent' }
const room = { id: 'room-a', label: 'Project outline', agent_id: 7, agent_name: 'Alice', agent_active: false, source: null, writable: true, members: [], muted: false, archived: false, unread_count: 2, conversation_type: 'text', show_last_message: true, last_message: message }

async function home(page, options = {}) {
  await page.clock.install({ time: new Date('2026-10-02T12:00:00Z') })
  const rooms = options.rooms ?? [room, { ...room, id: 'private', label: 'Private exchange', show_last_message: false, unread_count: 0, last_message: { ...message, text: 'Hidden preview' } }, { ...room, id: 'empty', label: 'New ideas', unread_count: 0, last_message: null }]
  const requests = []
  const created = []
  const recipientRequests = []
  const agents = options.agents ?? [agent, otherAgent]
  const activity = { conversations: [], work_items: [] }
  await jsonRoute(page, '**/api/auth/me/help-dismissals', ['chat'])
  await jsonRoute(page, '**/api/chat/status', { enabled: true, chat_enabled: true, max_attachment_bytes: 1000000 })
  await page.route('**/api/chat/rooms/active-agents', route => route.fulfill({ json: activity.conversations }))
  await page.route('**/api/work/active-agents', route => route.fulfill({ json: activity.work_items }))
  await page.route('**/api/chat/rooms/participants?*', route => {
    const params = new URL(route.request().url()).searchParams
    const people = options.participants ?? agents.map(agent => ({ value: `agent:${agent.agent_id}`, label: agent.display_name }))
    return route.fulfill({ json: people.filter(option => option.label.toLowerCase().includes(params.get('search').toLowerCase())) })
  })
  let recipientAttempts = 0
  await page.route('**/api/chat/recipients?*', route => {
    recipientAttempts += 1
    const params = new URL(route.request().url()).searchParams
    recipientRequests.push(Object.fromEntries(params))
    const size = Number(params.get('page_size') ?? agents.length)
    const start = (Number(params.get('page') ?? 1) - 1) * size
    return options.failRecipients && recipientAttempts === 1
      ? route.fulfill({ status: 503, json: { detail: 'Temporarily unavailable' } })
      : route.fulfill({ json: { agents: agents.slice(start, start + size), total: agents.length } })
  })
  await jsonRoute(page, '**/api/agents/selection?scope=dialogue', agents.map(item => ({ id: item.agent_id, label: item.display_name, has_avatar: false })))
  await page.route('**/api/chat/agents/*/avatar', route => route.fulfill({ status: 404 }))
  await page.route('**/api/chat/rooms?*', route => {
    const params = new URL(route.request().url()).searchParams
    requests.push(Object.fromEntries(params))
    const cutoff = params.has('recent_days') ? Date.parse('2026-10-02T12:00:00Z') - Number(params.get('recent_days')) * 86400000 : null
    const items = rooms.filter(item => (!item.source || params.get('include_external') === 'true')
      && (!item.archived || params.get('include_archived') === 'true')
      && (params.get('unread_only') !== 'true' || item.unread_count > 0)
      && (!params.has('participant') || (item.participants ?? [`agent:${item.agent_id}`]).includes(params.get('participant')))
      && item.label.toLowerCase().includes((params.get('search') ?? '').toLowerCase())
      && (cutoff === null || (item.last_message && Date.parse(item.last_message.created_at) >= cutoff)))
    const currentPage = Number(params.get('page') ?? 1)
    const size = Number(params.get('page_size') ?? 50)
    return route.fulfill({ json: { items: items.slice((currentPage - 1) * size, currentPage * size), total: items.length, page: currentPage, page_size: size } })
  })
  await page.route('**/api/chat/rooms', route => {
    created.push(route.request().postDataJSON())
    return route.fulfill({ json: { ...room, label: created.at(-1).label } })
  })
  await jsonRoute(page, '**/api/chat/rooms/room-a', room)
  await jsonRoute(page, '**/api/chat/rooms/room-a/messages?*', { items: [message], total: 1 })
  await jsonRoute(page, '**/api/chat/rooms/room-a/activity?*', { items: [], total: 0 })
  await jsonRoute(page, '**/api/chat/rooms/room-a/commands', { commands: [] })
  await jsonRoute(page, '**/api/chat/rooms/room-a/read', {})
  await jsonRoute(page, '**/api/chat/rooms/room-a/speech/status*', { available_agent_ids: [] })
  await jsonRoute(page, '**/api/chat/inbox', { unread_count: 0 })
  await jsonRoute(page, '**/api/chat/emojis/frequent', { items: [] })
  await mount(page, 'app/chat/pages/index.vue', { route: '/chat', privileges: options.privileges ?? ['CHAT_MANAGE', 'CHAT_SEND'], dark: options.dark ?? false, connected: options.connected, shell: options.shell ?? false, browserHistory: options.shell ?? false })
  if (options.shell && page.viewportSize().width < 1024) {
    const backdrop = page.locator('.q-drawer__backdrop')
    await expect(backdrop).toBeVisible()
    await backdrop.click({ position: { x: page.viewportSize().width - 15, y: 120 } })
    await expect(backdrop).toBeHidden()
  }
  await expect(page.getByRole('textbox', { name: 'Search conversations…' })).toBeVisible()
  return { requests, created, recipientRequests, activity }
}

for (const width of [390, 1440]) {
  test(`chat home resumes private and dated conversations and creates with the chosen agent at ${width}px`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width, height: 900 })
    const state = await home(page, { shell: true, agents: [
      { ...agent, job_title: 'Project analyst', personality_preview: 'Curious and methodical. Explains decisions in plain language…' },
      otherAgent,
    ] })
    const contactsHeading = page.getByRole('heading', { name: 'Who would you like to talk to?' })
    if (width < 1024) await expect(contactsHeading).toBeHidden()
    else await expect(contactsHeading).toBeVisible()
    await expect(page.getByRole('button', { name: 'New conversation', exact: true })).toHaveCount(0)
    await expect(page.getByText('Hidden preview')).toHaveCount(0)
    const recent = page.getByRole('button', { name: /Project outline Alice/ })
    await expect(recent.locator('time')).toHaveAttribute('datetime', message.created_at)
    await expect(recent.locator('time')).toContainText('2026')
    await expect(recent.getByLabel('2 unread messages')).toBeVisible()
    await page.screenshot({ path: testInfo.outputPath('chat-home-light.png'), fullPage: true, animations: 'disabled' })
    await page.evaluate(() => window.testApp.dark(true))
    await page.screenshot({ path: testInfo.outputPath('chat-home-dark.png'), fullPage: true, animations: 'disabled' })
    if (width >= 1024) await page.evaluate(() => window.testApp.dark(false))
    await recent.click()
    await expect(page.locator('.conversation-pane')).toContainText(message.text)
    await expect(page.getByRole('heading', { name: 'Who would you like to talk to?' })).toHaveCount(0)

    await expect(page).toHaveURL('/chat?room=room-a')
    if (width < 1024) await page.getByRole('button', { name: 'Details', exact: true }).click()
    const chatHome = page.getByRole('link', { name: 'Chat home' })
    await expect(chatHome).toBeVisible()
    await page.screenshot({ path: testInfo.outputPath('chat-return.png'), animations: 'disabled' })
    if (width < 1024) await chatHome.press('Enter')
    else await chatHome.click()
    await expect(page).toHaveURL('/chat')
    await expect(recent).toBeVisible()
    if (width < 1024) {
      await page.getByRole('tab', { name: 'Contacts' }).press('Enter')
      await expect(contactsHeading).toBeVisible()
      await page.screenshot({ path: testInfo.outputPath('chat-home-contacts-dark.png'), fullPage: true, animations: 'disabled' })
      await page.evaluate(() => window.testApp.dark(false))
      await page.screenshot({ path: testInfo.outputPath('chat-home-contacts-light.png'), fullPage: true, animations: 'disabled' })
    }
    const alice = page.getByRole('button', { name: 'New conversation with Alice', exact: true })
    await expect(alice).toHaveAccessibleDescription('Project analyst')
    await expect(alice).toContainText('Curious and methodical.')
    await alice.click()
    await expect(page.getByRole('textbox', { name: 'Conversation name', exact: true })).toHaveValue('Alice (3)')
    await page.getByRole('button', { name: 'Cancel', exact: true }).click()
    await page.getByRole('button', { name: 'New conversation with Alice', exact: true }).click()
    await expect(page.getByRole('textbox', { name: 'Conversation name', exact: true })).toHaveValue('Alice (3)')
    await page.getByRole('textbox', { name: 'Conversation name', exact: true }).fill('A fresh project')
    await page.getByRole('button', { name: 'Chat', exact: true }).click()
    await expect(page.locator('.conversation-pane')).toContainText(message.text)
    expect(state.created).toEqual([{ agent_id: 7, label: 'A fresh project', topic_id: null, show_last_message: true }])
  })
}

for (const width of [390, 1280]) {
  test(`composer selects and dismisses emojis with the keyboard at ${width}px`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width, height: 800 })
    const used = []
    await page.route('**/api/chat/emojis/usage', route => {
      used.push(route.request().postDataJSON().emoji)
      return route.fulfill({ json: { items: used } })
    })
    await home(page, { shell: true, dark: width === 390 })
    await page.getByRole('button', { name: /Project outline Alice/ }).click()
    const input = page.locator('textarea')
    const picker = page.getByRole('dialog', { name: 'Choose an emoji' })
    const firstEmoji = picker.getByRole('button', { name: 'Add 😀', exact: true })
    const secondEmoji = picker.getByRole('button', { name: 'Add 😃', exact: true })
    await input.fill('Hello there friend')
    await input.evaluate(element => element.setSelectionRange(6, 11))
    // A quick arrow press can arrive before the popup's opening timer fires.
    const openingTime = await page.evaluate(() => Date.now() + 1_000)
    await page.clock.pauseAt(openingTime)
    await page.keyboard.press('F2')
    // Give Vue a distinct event timestamp without running the paused timers.
    await page.clock.setSystemTime(openingTime + 1)
    await page.keyboard.press('ArrowRight')
    await page.clock.resume()
    await expect(secondEmoji).toBeFocused()
    await expect(picker).toBeVisible()
    await expect.poll(() => picker.evaluate(element => Number(getComputedStyle(element).opacity))).toBeGreaterThan(0)
    await expect.poll(() => picker.evaluate(element => (
      element.getBoundingClientRect().left >= 0
      && element.getBoundingClientRect().right <= document.documentElement.clientWidth
    ))).toBe(true)
    await page.screenshot({ path: testInfo.outputPath('chat-emoji-keyboard.png'), animations: 'disabled' })
    const firstRow = await secondEmoji.boundingBox()
    await page.keyboard.press('ArrowDown')
    const nextRow = await picker.locator('button:focus').boundingBox()
    expect(nextRow.y).toBeGreaterThan(firstRow.y)
    expect(nextRow.x).toBeCloseTo(firstRow.x)
    await page.keyboard.press('ArrowUp')
    await expect(secondEmoji).toBeFocused()
    await page.keyboard.press('ArrowLeft')
    await expect(firstEmoji).toBeFocused()
    await page.keyboard.press('Escape')
    await expect(picker).toBeHidden()
    await expect(input).toBeFocused()
    await expect(input).toHaveValue('Hello there friend')
    expect(used).toEqual([])

    await page.keyboard.press('F2')
    await expect(firstEmoji).toBeFocused()
    await page.keyboard.press('ArrowUp')
    await expect(picker.getByRole('tab', { name: 'Smileys and emotion' })).toBeFocused()
    await page.keyboard.press('ArrowRight')
    await expect(picker.getByRole('tab', { name: 'People and gestures' })).toBeFocused()
    await page.keyboard.press('ArrowDown')
    await expect(picker.getByRole('button', { name: 'Add 👋', exact: true })).toBeFocused()
    await page.keyboard.press('Enter')
    await expect(picker).toBeHidden()
    await expect(input).toBeFocused()
    await expect(input).toHaveValue('Hello 👋 friend')
    await expect.poll(() => used).toEqual(['👋'])
  })
}

test('chat reuses one room page, refreshes on return and discards it after scope or clock changes', async ({ page }) => {
  const rooms = [{ ...room }]
  const { requests } = await home(page, { shell: true, connected: true, privileges: [], rooms })
  const original = page.getByText('Project outline', { exact: true })
  await expect(original).toBeVisible()
  expect(requests).toHaveLength(1)
  await page.evaluate(() => {
    window.testApp.router.addRoute({ path: '/away', component: { render: () => null } })
  })
  for (const scenario of ['recent', 'revoked', 'clock reset']) {
    await page.evaluate(() => window.testApp.navigate('/away'))
    const row = page.getByText(rooms[0].label, { exact: true })
    await expect(row).toHaveCount(0)
    if (scenario === 'revoked') await page.evaluate(() => window.testApp.emitSocket('chat.scope_changed', {}))
    if (scenario === 'clock reset') await page.clock.setSystemTime(new Date('2026-10-01T12:00:00Z'))
    const pending = page.waitForRequest('**/api/chat/rooms?*')
    let resume
    const gate = new Promise(resolve => { resume = resolve })
    await page.route('**/api/chat/rooms?*', async route => { await gate; await route.fallback() }, { times: 1 })
    rooms[0].label = `Project after ${scenario} return`
    await page.evaluate(() => window.testApp.navigate('/chat'))
    await pending
    try {
      if (scenario === 'recent') await expect(row).toBeVisible()
      else await expect(row).toHaveCount(0)
    } finally { resume() }
    await expect(page.getByText(rooms[0].label, { exact: true })).toBeVisible()
  }
})

test('returning to Chat reads only the requested history and resumes it without a link', async ({ page }) => {
  await home(page, { shell: true, privileges: ['CHAT_SEND'] })
  await page.evaluate(() => window.testApp.router.addRoute({ path: '/away', component: { render: () => null } }))
  const other = { ...room, id: 'outside', label: 'Older conversation', unread_count: 0 }
  const reply = { ...message, id: 'older', room_id: other.id, text: 'Earlier discussion' }
  await jsonRoute(page, '**/api/chat/rooms/outside', other)
  await jsonRoute(page, '**/api/chat/rooms/outside/messages?*', { items: [reply], total: 1 })
  await jsonRoute(page, '**/api/chat/rooms/outside/activity?*', { items: [], total: 0 })
  await jsonRoute(page, '**/api/chat/rooms/outside/commands', { commands: [] })
  await jsonRoute(page, '**/api/chat/rooms/outside/read', {})
  await jsonRoute(page, '**/api/chat/rooms/outside/speech/status*', { available_agent_ids: [] })
  const pane = page.locator('.conversation-pane')
  await page.getByRole('button', { name: /Project outline Alice/ }).click()
  await expect(pane).toContainText(message.text)
  const histories = []
  page.on('request', request => {
    const path = new URL(request.url()).pathname
    if (path.endsWith('/messages')) histories.push(path)
  })
  for (const url of ['/chat?room=outside', '/chat?room=outside', '/chat']) {
    await page.evaluate(() => window.testApp.navigate('/away'))
    await expect(pane).toHaveCount(0)
    histories.length = 0
    await page.evaluate(url => window.testApp.navigate(url), url)
    await expect(pane).toContainText(reply.text)
    await expect(page).toHaveURL('/chat?room=outside')
    expect(histories).toEqual(['/api/chat/rooms/outside/messages'])
  }
})

test('chat home keeps search and filters visible without creation privileges', async ({ page }) => {
  const { requests } = await home(page, { privileges: [] })
  await expect(page.getByRole('button', { name: /New conversation/ })).toHaveCount(0)
  await page.getByRole('textbox', { name: 'Search conversations…' }).fill('missing')
  await expect(page.getByText('No conversations to display.')).toBeVisible()
  await page.getByRole('textbox', { name: 'Search conversations…' }).fill('Project')
  await expect(page.getByText('Project outline', { exact: true })).toBeVisible()
  await page.getByRole('checkbox', { name: 'Show archived conversations' }).click()
  await expect(page.getByRole('checkbox', { name: 'Show archived conversations' })).toBeChecked()
  await expect.poll(() => requests.at(-1)?.include_archived).toBe('true')
  await expect.poll(() => requests.at(-1)?.search).toBe('Project')
})

test('filtering by an agent or a person stays in the current conversation view', async ({ page }) => {
  const contacts = [{ value: 'agent:7', label: 'Alice' }, { value: 'user:32', label: 'Morgan Example' }]
  const rooms = [
    { ...room, participants: ['agent:7'] },
    { ...room, id: 'group', label: 'Shared project', agent_id: 8, agent_name: 'Alexandrine', participants: ['agent:8', 'user:32'] },
  ]
  const state = await home(page, { rooms, participants: contacts, privileges: [] })
  const picker = page.getByRole('combobox', { name: 'With whom?' })
  await picker.fill('Alice')
  await page.getByRole('option', { name: 'Alice', exact: true }).click()
  await expect(page.getByText('Project outline', { exact: true })).toBeVisible()
  await expect(page.getByText('Shared project', { exact: true })).toBeHidden()
  expect(state.requests.at(-1)).toMatchObject({ participant: 'agent:7', page: '1' })
  expect(state.requests.at(-1)).not.toHaveProperty('agent_id')

  await picker.fill('Morgan')
  await page.getByRole('option', { name: 'Morgan Example', exact: true }).click()
  await expect(page.getByText('Shared project', { exact: true })).toBeVisible()
  await expect(page.getByText('Project outline', { exact: true })).toBeHidden()
  expect(state.requests.at(-1)).toMatchObject({ participant: 'user:32', page: '1' })
  expect(state.requests.at(-1)).not.toHaveProperty('agent_id')
})

test('a contact remains marked as working until both sources of activity finish', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 900 })
  const { activity } = await home(page, { privileges: ['CHAT_MANAGE', 'WORK_ACCESS'] })
  const socket = (subject, data) => page.evaluate(([name, data]) => window.testApp.emitSocket(name, { data }), [subject, data])
  await page.getByRole('tab', { name: 'Contacts' }).click()
  const contact = page.getByRole('button', { name: 'New conversation with Alice', exact: true })
  await expect(contact).toBeVisible()
  await expect(contact).not.toHaveAccessibleDescription('Agent working')
  activity.conversations = [7]
  await socket('chat.personal_activity', { room_id: 'room-a' })
  await expect(contact).toHaveAccessibleDescription('Agent working')

  activity.work_items = [7, 8]
  activity.conversations = []
  const refreshed = page.waitForResponse('**/api/chat/rooms/active-agents')
  await socket('work.update', { agent_id: 7 })
  await socket('chat.personal_activity', { room_id: 'room-a' })
  await refreshed
  await expect(page.getByRole('button', { name: 'New conversation with Alexandrine Montclair' })).toHaveAccessibleDescription('Agent working')
  await expect(contact).toHaveAccessibleDescription('Agent working')
  activity.work_items = []
  await socket('work.update', { agent_id: 7 })
  await expect(contact).not.toHaveAccessibleDescription('Agent working')
})

test('home finds unread internal conversations and excludes archives and external messaging', async ({ page }, testInfo) => {
  await page.setViewportSize({ width: 390, height: 900 })
  const rooms = [
    { ...room, unread_count: 1 },
    { ...room, id: 'external-unread', label: 'Synthetic external discussion', source: 'nextcloud_talk', unread_count: 1 },
    { ...room, id: 'archived', label: 'Synthetic archived discussion', archived: true, unread_count: 0 },
  ]
  const { requests } = await home(page, { rooms })
  await page.evaluate(() => window.testApp.patchStore('app/chat/stores/inbox.ts', 'useChatInboxStore', { unreadCount: 1 }))
  await expect(page.getByText('Synthetic external discussion', { exact: true })).toHaveCount(0)
  await expect(page.getByText('Synthetic archived discussion', { exact: true })).toHaveCount(0)
  await page.getByRole('checkbox', { name: 'Also show external messaging conversations' }).click()
  await expect(page.getByText('Synthetic external discussion', { exact: true })).toBeVisible()
  await page.getByRole('checkbox', { name: 'Show archived conversations' }).click()
  const archived = page.getByRole('button', { name: /Synthetic archived discussion/ })
  await expect(archived).toBeVisible()
  await expect(archived.getByLabel(/unread message|reply needed/i)).toHaveCount(0)
  await page.getByRole('textbox', { name: 'Search conversations…' }).fill('Project')
  const unread = page.getByRole('button', { name: /Unread conversations/ })
  await expect(unread).toContainText('1')
  await unread.click()
  await expect(page.getByRole('textbox', { name: 'Search conversations…' })).toHaveValue('')
  await expect(page.getByText('Synthetic external discussion', { exact: true })).toHaveCount(0)
  await expect(page.getByRole('button', { name: /Project outline Alice/ }).getByLabel('One unread message')).toBeVisible()
  await expect(archived).toHaveCount(0)
  await expect.poll(() => requests.at(-1)?.unread_only).toBe('true')
  expect(requests.at(-1)).toMatchObject({ include_external: 'false', include_archived: 'false', page: '1' })
  await page.screenshot({ path: testInfo.outputPath('unread-conversations-mobile.png'), fullPage: true })
  rooms[0].unread_count = 0
  await page.evaluate(() => window.testApp.emitSocket('chat.personal_message', { data: {} }))
  await expect(page.getByText('No conversations to display.')).toBeVisible()
  await unread.click()
  await expect(page.getByText('Project outline', { exact: true })).toBeVisible()
  await expect(page.getByText('Synthetic external discussion', { exact: true })).toBeVisible()
  await expect(archived).toBeVisible()
})

for (const count of [50, 51, 1000]) {
  test(`home paginates ${count} agents and conversations independently`, async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 900 })
    const agents = Array.from({ length: count }, (_, index) => ({ ...agent, agent_id: index + 1, display_name: `Agent ${index + 1}`, suggested_room_label: `Agent ${index + 1} (2)` }))
    const rooms = Array.from({ length: count }, (_, index) => ({ ...room, id: `room-${index + 1}`, label: `Conversation ${index + 1}` }))
    const state = await home(page, { agents, rooms })
    const agentPages = page.getByRole('navigation', { name: 'Agent pages', exact: true })
    const roomPages = page.getByRole('navigation', { name: 'Conversation pages', exact: true })
    const conversationCards = page.locator('#chat-home-conversations .room-item--card')
    const agentsTab = page.getByRole('tab', { name: 'Contacts' })
    const roomsTab = page.getByRole('tab', { name: 'Conversations', exact: true })
    await agentsTab.click()
    await expect(page.getByRole('button', { name: /^New conversation with Agent / })).toHaveCount(50)
    await expect(conversationCards).toHaveCount(50)
    if (count === 50) {
      await expect(agentPages).toHaveCount(0)
      await expect(roomPages).toHaveCount(0)
      return
    }
    await agentPages.getByRole('button', { name: '2', exact: true }).click()
    await expect(page.getByRole('button', { name: 'New conversation with Agent 51', exact: true })).toBeVisible()
    await expect(conversationCards.first()).toContainText('Conversation 1')
    await page.getByRole('button', { name: 'New conversation with Agent 51', exact: true }).click()
    await expect(page.getByRole('textbox', { name: 'Conversation name', exact: true })).toHaveValue('Agent 51 (2)')
    await page.getByRole('button', { name: 'Cancel', exact: true }).click()
    await roomsTab.click()
    await roomPages.getByRole('button', { name: String(Math.ceil(count / 50)), exact: true }).click()
    await expect(conversationCards.last()).toContainText(`Conversation ${count}`)
    expect(state.recipientRequests.every(request => request.page_size === '50')).toBe(true)
    expect(state.requests.every(request => request.page_size === '50')).toBe(true)
    await page.getByRole('textbox', { name: 'Search conversations…' }).fill(`Conversation ${count}`)
    await expect(conversationCards).toHaveCount(1)
    await expect(roomPages).toHaveCount(0)
    await agentsTab.click()
    await expect(agentPages).toBeVisible()
    await expect.poll(() => state.requests.at(-1)?.page).toBe('1')
    if (count === 1000) {
      await agentPages.getByRole('combobox').click()
      await page.getByRole('option', { name: '500', exact: true }).click()
      await expect(page.getByRole('button', { name: /^New conversation with Agent / })).toHaveCount(500)
      await expect.poll(() => state.recipientRequests.at(-1)).toEqual({ page: '1', page_size: '500' })
      await agentPages.getByRole('combobox').click()
      await page.getByRole('option', { name: '10', exact: true }).click()
      await expect(page.getByRole('button', { name: /^New conversation with Agent / })).toHaveCount(10)
      await page.setViewportSize({ width: 1440, height: 900 })
      await agentPages.getByRole('button', { name: '100', exact: true }).click()
      await expect(page.getByRole('button', { name: 'New conversation with Agent 1000', exact: true })).toBeVisible()
    }
  })
}

test('chat home can retry loading agents while conversations remain available', async ({ page }) => {
  await home(page, { failRecipients: true })
  await expect(page.getByRole('alert')).toContainText('Unable to load agents.')
  await expect(page.getByRole('button', { name: /Project outline Alice/ })).toBeVisible()
  await page.getByRole('button', { name: 'Try again', exact: true }).click()
  await expect(page.getByRole('button', { name: 'New conversation with Alice', exact: true })).toBeVisible()
  await expect(page.getByRole('alert')).toHaveCount(0)
})

test('home and the conversation panel show outstanding questions even in a read room', async ({ page }, testInfo) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  const waitingRoom = { ...room, unread_count: 0, pending_question_until: '2026-10-02T12:10:00Z' }
  const state = await home(page, { rooms: [waitingRoom,
    { ...room, id: 'old', label: 'Older exchange', last_message: { ...message, created_at: '2026-09-24T12:00:00Z' } },
    { ...room, id: 'empty', label: 'No messages yet', last_message: null },
  ] })
  const homeConversation = page.getByRole('button', { name: /Project outline Alice/ })
  await expect(homeConversation).toHaveAccessibleDescription('Reply needed')
  await expect(page.getByText('Older exchange', { exact: true })).toBeVisible()
  await expect(page.getByText('No messages yet', { exact: true })).toBeVisible()
  expect(state.requests.every(request => !('recent_days' in request))).toBe(true)
  const cards = await page.locator('#chat-home-conversations .room-item--card .room-agent-name > span').allTextContents()
  await page.screenshot({ path: testInfo.outputPath('pending-question-home-light.png'), animations: 'disabled' })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.evaluate(() => window.testApp.dark(true))
  await expect(homeConversation.getByText('Reply needed', { exact: true })).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('pending-question-home-mobile-dark.png'), animations: 'disabled' })
  await page.setViewportSize({ width: 1440, height: 900 })
  await homeConversation.focus()
  await page.keyboard.press('Enter')
  await expect(page.locator('.conversation-pane')).toContainText(message.text)
  await expect(page.locator('.details-pane .room-agent-name > span')).toHaveText(cards)
  const sidebar = page.locator('.details-pane')
  await expect(sidebar.getByRole('button', { name: /Project outline/ })).toHaveAccessibleDescription('Reply needed')
  await page.screenshot({ path: testInfo.outputPath('pending-question-sidebar-dark.png'), animations: 'disabled' })

  waitingRoom.pending_question_until = null
  await page.evaluate(() => window.testApp.emitSocket('chat.personal_message', { data: { room_id: 'room-a', message_id: 'message-a', is_new: false } }))
  await expect(sidebar.getByText('Reply needed', { exact: true })).toHaveCount(0)

  waitingRoom.pending_question_until = '2026-10-02T12:10:00Z'
  await page.evaluate(() => window.testApp.emitSocket('chat.personal_message', { data: { room_id: 'room-a', message_id: 'message-a', is_new: false } }))
  await expect(sidebar.getByText('Reply needed', { exact: true })).toBeVisible()
  await page.clock.fastForward('10:00')
  await expect(sidebar.getByText('Reply needed', { exact: true })).toHaveCount(0)
})

test('conversation pagination recovers from errors and ignores a late page after filtering', async ({ page }) => {
  const rooms = Array.from({ length: 51 }, (_, index) => ({ ...room, id: `room-${index + 1}`, label: `Conversation ${index + 1}` }))
  await home(page, { rooms })
  const pagination = page.getByRole('navigation', { name: 'Conversation pages', exact: true })
  let deferredRoute
  let fail = true
  await page.route('**/api/chat/rooms?*', route => {
    if (new URL(route.request().url()).searchParams.get('page') !== '2') return route.fallback()
    if (fail) return route.fulfill({ status: 503, json: { detail: 'Temporarily unavailable' } })
    deferredRoute = route
  })
  await pagination.getByRole('button', { name: '2', exact: true }).click()
  await expect(page.getByRole('alert')).toBeVisible()
  await expect(page.getByText('No conversations to display.')).toHaveCount(0)
  fail = false
  await page.getByRole('button', { name: 'Try again', exact: true }).click()
  await expect.poll(() => Boolean(deferredRoute)).toBe(true)
  await page.getByRole('textbox', { name: 'Search conversations…' }).fill('missing')
  await expect(page.getByText('No conversations to display.')).toBeVisible()
  await deferredRoute.fulfill({ json: { items: rooms.slice(50), total: 51, page: 2, page_size: 50 } })
  await expect(pagination).toHaveCount(0)
  await expect(page.locator('#chat-home-conversations .room-item--card')).toHaveCount(0)
  await expect(page.getByRole('alert')).toHaveCount(0)
})
