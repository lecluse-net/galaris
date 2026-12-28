import { test, expect, mount, jsonRoute } from './fixtures.mjs'
import { document as documentFixture, call } from './data.mjs'

async function conversation(page, privileges = ['CHAT_SEND'], commandsHandler = null, activityHandler = null, options = {}) {
  const rooms = ['a', 'b'].map(code => ({ id: `room-${code}`, label: `Conversation ${code}`,
    agent_id: 7, agent_name: 'Alice', agent_active: Boolean(options.call), kind: 'direct', source: null, writable: true,
    members: [], muted: false, archived: false, unread_count: 0, conversation_type: 'text' }))
  const messages = Object.fromEntries(rooms.map(room => [room.id, {
    id: `message-${room.id}`, external_id: `external-${room.id}`, room_id: room.id,
    text: `Content ${room.id}`, files: [], sender: null, direction: 'inbound',
    created_at: '2026-09-01T12:00:00Z', is_mine: true, status: 'sent',
  }]))
  await jsonRoute(page, '**/api/chat/status', { enabled: true, chat_enabled: true, max_attachment_bytes: 1000000 })
  await page.route('**/api/chat/rooms?*', async route => {
    await options.roomsReady
    await route.fulfill({ json: { items: rooms, total: rooms.length } })
  })
  for (const room of rooms) {
    await jsonRoute(page, `**/api/chat/rooms/${room.id}`, room)
    await jsonRoute(page, `**/api/chat/rooms/${room.id}/activity?*`, { items: [], total: 0 })
    if (activityHandler) await page.route(`**/api/chat/rooms/${room.id}/activity?*`, activityHandler)
    await page.route(`**/api/chat/rooms/${room.id}/messages?*`, route => route.fulfill({
      json: { items: options.empty ? [] : [messages[room.id], ...(options.reply?.room_id === room.id ? [options.reply] : [])],
        total: options.empty ? 0 : options.reply?.room_id === room.id ? 2 : 1, page: 1 },
    }))
    await jsonRoute(page, `**/api/chat/rooms/${room.id}/read`, {})
    await jsonRoute(page, `**/api/chat/rooms/${room.id}/commands`, { commands: [] })
    if (commandsHandler) await page.route(`**/api/chat/rooms/${room.id}/commands`, commandsHandler)
    await jsonRoute(page, `**/api/chat/rooms/${room.id}/speech/status*`, { available_agent_ids: [] })
  }
  await jsonRoute(page, '**/api/chat/inbox', { unread_count: 0 })
  await jsonRoute(page, '**/api/chat/recipients?*', { agents: [], total: 0 })
  if (privileges.includes('CHAT_MANAGE')) await jsonRoute(page, '**/api/chat/rooms/active-agents', [])
  await jsonRoute(page, '**/api/chat/emojis/frequent', { items: [] })
  await jsonRoute(page, '**/api/chat/agents/7/avatar', {})
  await mount(page, 'app/chat/pages/index.vue', { route: options.route ?? '/chat?room=room-a', browserHistory: true, privileges })
  if (options.empty) await expect(page.locator('.conversation-empty-state')).toBeVisible()
  else if (options.route !== '/chat' && options.waitForConversation !== false) await expect(page.locator('.conversation-pane')).toContainText('Content room-a')
  return { rooms, messages }
}

for (const width of [390, 1440]) test(`incoming voice invitation waits for an answer at ${width}px`, async ({ page }) => {
  await page.setViewportSize({ width, height: 840 })
  await jsonRoute(page, '**/api/chat/rooms/room-a/calls/status', { available: true, ice_servers: [] })
  await page.route('**/api/chat/rooms/room-a/calls/active', route => route.fulfill({ contentType: 'application/json', body: 'null' }))
  await conversation(page, ['CHAT_ACCESS', 'CHAT_CALL', 'CHAT_SEND'], null, null, { call: true })
  await expect(page.getByRole('button', { name: 'Call', exact: true })).toBeVisible()
  await page.evaluate(() => {
    window.micRequests = 0
    navigator.mediaDevices.getUserMedia = () => {
      window.micRequests++
      return new Promise(() => {})
    }
  })
  const ring = id => page.evaluate(id => window.testApp.emitSocket('chat.call', {
    data: { room_id: 'room-a', call_id: id, status: 'ringing', expires_at: Date.now() + 45000 },
  }), id)
  await ring('first')
  const dialog = page.getByRole('dialog')
  await expect(dialog).toContainText('Alice is calling')
  await expect(dialog.getByRole('button', { name: 'Answer' })).toBeVisible()
  await page.screenshot({ animations: 'disabled', path: `/artifacts/voice-invite-${width}.png` })
  await dialog.getByRole('button', { name: 'Decline' }).click()
  await expect(dialog).toHaveCount(0)
  expect(await page.evaluate(() => window.micRequests)).toBe(0)
  await ring('next')
  await dialog.getByRole('button', { name: 'Answer' }).click()
  await expect.poll(() => page.evaluate(() => window.micRequests)).toBe(1)
})

for (const width of [1440, 390]) test(`an agent file link opens its single Chat preview at ${width}px`, async ({ page, context }) => {
  await page.setViewportSize({ width, height: 900 })
  const uri = 'file://00000000-0000-4000-8000-000000000001'
  const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR4nGP8/x8AAwMCAHwG0LwAAAAASUVORK5CYII=', 'base64')
  let release
  const ready = new Promise(resolve => { release = resolve })
  const reads = { metadata: 0, content: 0 }
  await page.route('**/api/chat/rooms/room-a/messages/chart/previews', async route => {
    reads.metadata++
    if (width < 1024) await ready
    await route.fulfill({ json: [
      { uri, kind: 'file', title: 'Graph.png', media_type: 'image/png', content_format: 'none',
        image_available: false, download_available: true, open_mode: 'inline', metadata: {} },
    ] })
  })
  await page.route('**/api/chat/rooms/room-a/messages/chart/previews/content?*', route => {
    reads.content++
    expect(new URL(route.request().url()).searchParams.get('uri')).toBe(uri)
    return route.fulfill({ contentType: 'image/png', body: png })
  })
  await conversation(page, ['CHAT_SEND', 'FILE_ACCESS'], null, null, {
    reply: { id: 'chart', external_id: 'chart', room_id: 'room-a', direction: 'outbound',
      text: `![Chart](${uri})\n\n**[View graph](${uri})**`, resource_uris: [], files: [],
      sender: null, status: 'sent', is_mine: false, created_at: '2026-10-01T12:00:00Z' },
  })
  const image = page.getByRole('img', { name: 'Graph.png', exact: true })
  if (width >= 1024) await expect(image).toHaveJSProperty('naturalWidth', 1)
  await expect(page.getByRole('img', { name: 'Chart', exact: true })).toHaveCount(0)
  const link = page.getByRole('link', { name: 'View graph' })
  const location = page.url()
  const pages = context.pages().length
  try {
    if (width < 1024) await link.click()
    else await link.press('Enter')
  } finally { release() }
  await expect(page.getByRole('dialog').getByRole('img')).toHaveJSProperty('naturalWidth', 1)
  expect(context.pages()).toHaveLength(pages)
  expect(page.url()).toBe(location)
  await page.keyboard.press('Escape')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(image).toHaveJSProperty('naturalWidth', 1)
  await link.click()
  await expect(page.getByRole('dialog').getByRole('img')).toHaveJSProperty('naturalWidth', 1)
  expect(reads).toEqual({ metadata: 1, content: 1 })
})

for (const privileges of [['CHAT_SEND'], ['CHAT_SEND', 'CHAT_MANAGE']]) {
test(`a direct link opens once without waiting for the list or fetching home catalogues (${privileges.join(', ')})`, async ({ page }) => {
  const reads = []
  let details = 0
  page.on('request', request => {
    const url = new URL(request.url())
    if (url.pathname === '/api/chat/rooms/room-a') details++
    if (['/api/chat/rooms', '/api/chat/recipients', '/api/chat/rooms/active-agents'].includes(url.pathname)) reads.push(url.pathname)
  })
  let release
  const roomsReady = new Promise(resolve => { release = resolve })
  try {
    await conversation(page, privileges, null, null, { roomsReady })
    expect(details).toBe(1)
  } finally { release() }
  console.log('Conversation startup catalogue reads:', JSON.stringify(reads))
  expect(reads).toEqual(['/api/chat/rooms'])
  await page.evaluate(() => window.testApp.router.push('/chat'))
  await expect(page.locator('.room-item').filter({ hasText: 'Conversation a' })).toBeVisible()
  if (privileges.includes('CHAT_MANAGE')) await expect.poll(() => reads.includes('/api/chat/recipients')).toBe(true)
})
}

test('a failed conversation link leaves the home catalogues available', async ({ page }) => {
  await page.route('**/api/chat/rooms/missing', route => route.fulfill({ status: 404, json: { detail: 'Conversation unavailable' } }))
  await conversation(page, ['CHAT_SEND', 'CHAT_MANAGE'], null, null, { route: '/chat?room=missing', waitForConversation: false })
  await expect(page.getByRole('alert')).toContainText('Conversation unavailable')
  await expect(page.locator('.chat-home .room-item').filter({ hasText: 'Conversation a' })).toBeVisible()
})

for (const status of [200, 503]) {
  test(`conversation opens while the viewer catalogue is pending (${status})`, async ({ page }) => {
    let release
    const pending = new Promise(resolve => { release = resolve })
    await page.route('**/api/chat/viewer-agents', async route => {
      await pending
      await route.fulfill({ status, json: status === 200
        ? [{ agent_id: 7, display_name: 'Alice', has_avatar: false }]
        : { detail: 'Temporarily unavailable' } })
    })
    try {
      await conversation(page, ['CHAT_SEND', 'CHAT_IMPERSONATE'])
      const composer = page.getByPlaceholder('Write a message…')
      await composer.fill('Draft while the viewer catalogue is pending')
      release()
      if (status === 503) await expect(page.getByRole('alert')).toContainText('Temporarily unavailable')
      await expect(composer).toHaveValue('Draft while the viewer catalogue is pending')
      await page.locator('.room-item').filter({ hasText: 'Conversation b' }).click()
      await expect(page.locator('.conversation-pane')).toContainText('Content room-b')
      if (status === 200) {
        await jsonRoute(page, '**/api/agents/selection?scope=dialogue', [{ id: 7, label: 'Alice', has_avatar: false }])
        await page.getByRole('button', { name: 'Conversation display options', exact: true }).click()
        await page.locator('.viewer-select').click()
        await page.getByRole('option', { name: /Alice/ }).click()
        await expect(page.locator('.chat-home .room-item').filter({ hasText: 'Conversation a' })).toBeVisible()
      }
    } finally { release() }
  })
}

test('a first message keeps temporary identifiers local and loads its resources after the canonical receipt', async ({ page }) => {
  let accepted, release, submitted = false
  const reads = new Set(), invalid = []
  function readStatus(kind, anchor) {
    // Work can open its room catalogue before the first message exists.
    if (!accepted && kind === 'work' && anchor === null) return 200
    if (!accepted || anchor !== accepted.id) {
      invalid.push({ kind, anchor, expected: accepted?.id })
      return 422
    }
    reads.add(kind)
    return 200
  }
  for (const kind of ['documents', 'processes', 'work']) await page.route(`**/api/chat/rooms/room-a/${kind}?*`, route => {
    const anchor = new URL(route.request().url()).searchParams.get('from_message_id')
    return route.fulfill({ status: readStatus(kind, anchor), json: { items: [], total: 0 } })
  })
  await page.route('**/api/chat/rooms/room-a/messages/*/previews*', route => {
    const anchor = new URL(route.request().url()).pathname.split('/').at(-2)
    return route.fulfill({ status: readStatus('previews', anchor), json: [] })
  })
  const { messages } = await conversation(page, ['CHAT_SEND', 'DOCUMENT_ACCESS', 'WORK_ACCESS', 'PROCESS_READ'], null, null, { empty: true })
  const pending = new Promise(resolve => { release = resolve })
  const canonical = '00000000-0000-4000-8000-000000000399'
  const text = 'Synthetic first request document://00000000-0000-4000-8000-000000000398'
  await page.route('**/api/chat/rooms/room-a/messages', async route => {
    submitted = true
    const input = route.request().postDataJSON()
    await pending
    accepted = { ...messages['room-a'], id: canonical, external_id: input.client_message_id, text }
    return route.fulfill({ status: 201, json: accepted })
  })
  await page.route('**/api/chat/rooms/room-a/messages?*', route => route.fulfill({ json: { items: accepted ? [accepted] : [], total: accepted ? 1 : 0 } }))
  try {
    await page.getByPlaceholder('Write a message…').fill(text)
    await page.getByRole('button', { name: 'Post', exact: true }).click()
    await expect.poll(() => submitted).toBe(true)
    await expect(page.locator('.message-row')).toContainText('Synthetic first request')
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
    expect(invalid).toEqual([])
    release()
    await expect.poll(() => [...reads].sort())
      .toEqual(['documents', 'previews', 'processes', 'work'])
    await expect(page.locator('.message-row')).toHaveCount(1)
    await expect(page.getByPlaceholder('Write a message…')).toHaveValue('')
    expect(invalid).toEqual([])
  } finally { release() }
})

for (const width of [1440, 390]) {
  test(`a delayed conversation download keeps the new room and its draft at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 })
    let release
    const pending = new Promise(resolve => { release = resolve })
    let downloads = 0
    await page.route('**/app/chat/components/ConversationMessages.vue', async route => {
      downloads++
      await pending
      await route.continue()
    })
    const composer = page.getByPlaceholder('Write a message…')
    try {
      await conversation(page, ['CHAT_SEND'], null, null, { route: '/chat' })
      const first = page.locator('.room-item').filter({ hasText: 'Conversation a' })
      await expect(first).toBeVisible()
      expect(downloads).toBe(0)
      await first.click()
      await expect(page.locator('.conversation-pane').getByRole('status').filter({ hasText: 'Loading' })).toBeVisible()
      await composer.fill('Draft in A')
      if (width < 1024) await page.getByRole('button', { name: 'Details', exact: true }).click()
      await page.locator('.room-item').filter({ hasText: 'Conversation b' }).click()
      await expect(page.locator('.conversation-title')).toHaveText('Conversation b')
      await expect(composer).toHaveValue('')
      await composer.fill('Draft in B')
      await composer.press('F2')
      await expect(page.getByRole('button', { name: 'Add 😀', exact: true })).toBeFocused()
    } finally { release() }
    await expect(page.locator('.conversation-pane')).toContainText('Content room-b')
    await expect(page.locator('.conversation-pane')).not.toContainText('Content room-a')
    await expect(page.getByRole('button', { name: 'Add 😀', exact: true })).toBeInViewport()
    await page.keyboard.press('Escape')
    await expect(composer).toBeFocused()
    await expect(composer).toHaveValue('Draft in B')
    expect(downloads).toBe(1)
  })

  test(`browser history returns to visited conversations and the Chat home at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 })
    await conversation(page, ['CHAT_SEND'], null, null, { route: '/chat' })
    const open = async label => {
      if (width < 1024 && await page.locator('.conversation-pane').isVisible()) {
        await page.getByRole('button', { name: 'Details', exact: true }).click()
      }
      await page.locator('.room-item').filter({ hasText: label }).click()
    }
    await open('Conversation a')
    await expect(page.locator('.conversation-pane')).toContainText('Content room-a')
    await expect(page).toHaveURL(/\/chat\?room=room-a$/)
    await open('Conversation b')
    await expect(page.locator('.conversation-pane')).toContainText('Content room-b')
    await expect(page).toHaveURL(/\/chat\?room=room-b$/)
    await page.evaluate(() => window.history.back())
    await expect(page.locator('.conversation-pane')).toContainText('Content room-a')
    await expect(page.locator('.conversation-pane')).not.toContainText('Content room-b')
    await page.evaluate(() => window.history.forward())
    await expect(page.locator('.conversation-pane')).toContainText('Content room-b')
    // Selecting the current conversation must not insert a duplicate browser visit.
    await open('Conversation b')
    await page.evaluate(() => window.history.back())
    await expect(page.locator('.conversation-pane')).toContainText('Content room-a')
    await page.evaluate(() => window.history.back())
    await expect(page).toHaveURL(/\/chat$/)
    await expect(page.getByRole('textbox', { name: 'Search conversations…', exact: true })).toBeVisible()
    await expect(page.locator('.conversation-pane')).toHaveCount(0)
    await page.evaluate(() => window.history.forward())
    await expect(page.locator('.conversation-pane')).toContainText('Content room-a')
  })
}

for (const status of [200, 403]) {
  test(`a late off-list room response cannot replace a browser return (${status})`, async ({ page }) => {
    await conversation(page)
    let release, started = false
    const gate = new Promise(resolve => { release = resolve })
    await page.route('**/api/chat/rooms/off-list', async route => {
      started = true
      await gate
      await route.fulfill({ status, json: status === 200
        ? { id: 'off-list', label: 'Late conversation', agent_id: 7, agent_name: 'Alice', writable: true }
        : { detail: 'Access denied' } })
    })
    await page.evaluate(() => window.testApp.navigate('/chat?room=off-list'))
    const response = page.waitForResponse(response => new URL(response.url()).pathname === '/api/chat/rooms/off-list')
    try {
      await expect.poll(() => started).toBe(true)
      await page.evaluate(() => window.history.back())
      await expect(page).toHaveURL(/\/chat\?room=room-a$/)
    } finally { release() }
    await response
    await page.evaluate(() => new Promise(requestAnimationFrame))
    await expect(page.locator('.conversation-pane')).toContainText('Content room-a')
    await expect(page.getByRole('alert')).toHaveCount(0)
  })
}

test('messages and composer remain usable while optional commands are slow or unavailable', async ({ page }) => {
  const releases = []
  const state = await conversation(page, ['CHAT_SEND'], async route => {
    await new Promise(resolve => releases.push(resolve))
    await route.fulfill({ status: 503, json: { detail: 'Temporarily unavailable' } })
  })
  await expect.poll(() => releases.length).toBeGreaterThan(0)
  const composer = page.locator('.composer-shell textarea')
  await composer.fill('A draft while commands are loading')
  state.messages['room-a'].text = 'Content room-a updated while commands are pending'
  for (let index = 0; index < 5; index++) {
    await refresh(page, `optional-${index}`)
    await settled(page, `optional-${index}`)
  }
  await expect(page.locator('.conversation-pane')).toContainText('Content room-a updated while commands are pending')
  expect(releases).toHaveLength(1)
  releases.forEach(release => release())
  await expect(page.locator('.conversation-pane')).toContainText('Content room-a')
  await expect(composer).toHaveValue('A draft while commands are loading')
})

async function refresh(page, key, method = 'refreshSelected') {
  await page.evaluate(async ({ key, method }) => {
    const { useChatStore } = await import('/app/chat/stores/chat.ts')
    window.refreshResults ??= {}
    void useChatStore(window.testApp.pinia)[method]().then(
      () => { window.refreshResults[key] = 'done' },
      () => { window.refreshResults[key] = 'error' },
    )
  }, { key, method })
}

async function settled(page, key) {
  await expect.poll(() => page.evaluate(key => window.refreshResults[key], key)).toBeTruthy()
}

for (const attachment of [false, true]) {
  test(`a failed message preserves its draft and attachments for an explicit retry (${attachment})`, async ({ page }) => {
    const { messages } = await conversation(page)
    const attempts = []
    // Publication can use JSON after the draft upload finishes or multipart
    // while it is still pending. Both transports retain the same message key.
    await page.route(/\/api\/chat\/rooms\/room-a\/(?:attachments|messages)$/, async route => {
      const multipart = new URL(route.request().url()).pathname.endsWith('/attachments')
      const body = route.request().postData()
      const clientId = multipart
        ? body.match(/name="client_message_id"\r\n\r\n([^\r]+)/)[1]
        : JSON.parse(body).client_message_id
      if (attachment) {
        if (multipart) expect([...body.matchAll(/name="(?:files|draft_file_keys)"/g)]).toHaveLength(2)
        else expect(JSON.parse(body).draft_file_keys).toHaveLength(2)
      }
      attempts.push(clientId)
      if (attempts.length === 1) return route.abort('connectionreset')
      return route.fulfill({ status: 201, json: { ...messages['room-a'], id: 'saved-message',
        external_id: clientId, text: 'Synthetic recoverable message' } })
    })
    const draft = page.getByPlaceholder('Write a message…')
    await draft.fill('Synthetic recoverable message')
    const notes = page.getByRole('button', { name: 'Remove synthetic-notes.txt', exact: true })
    const capture = page.getByRole('button', { name: /^Remove .+\.png$/ })
    if (attachment) {
      await page.context().grantPermissions(['clipboard-read', 'clipboard-write'])
      await page.evaluate(async () => {
        const canvas = document.createElement('canvas')
        canvas.width = canvas.height = 1
        const png = await new Promise(resolve => canvas.toBlob(resolve, 'image/png'))
        await navigator.clipboard.write([new ClipboardItem({ 'image/png': png })])
      })
      await page.getByRole('button', { name: 'Edit conversation', exact: true }).click()
      const settings = page.getByRole('dialog')
      await settings.getByRole('textbox', { name: 'Conversation name' }).press('Control+v')
      await settings.getByRole('button', { name: 'Cancel', exact: true }).click()
      await expect(capture).toHaveCount(0)

      await page.getByText('Content room-a', { exact: true }).click()
      await expect(draft).not.toBeFocused()
      await page.keyboard.press('Control+v')
      await expect(capture).toBeVisible()

      const handled = await page.evaluate(() => {
        const clipboardData = new DataTransfer()
        clipboardData.items.add(new File(['Synthetic attachment'], 'synthetic-notes.txt', { type: 'text/plain' }))
        return !document.activeElement.dispatchEvent(new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData }))
      })
      expect(handled).toBe(true)
      await expect(notes).toBeVisible()
      expect(attempts).toEqual([])
    }
    const post = page.getByRole('button', { name: 'Post', exact: true })
    await post.click()
    await expect(page.locator('.q-notification')).toBeVisible()
    await expect(draft).toHaveValue('Synthetic recoverable message')
    await expect(post).toBeEnabled()
    if (attachment) {
      await expect(notes).toBeVisible()
      await expect(capture).toBeVisible()
    }
    await expect(page.locator('input[type=file]')).toBeEnabled()
    await post.click()
    await expect(draft).toHaveValue('')
    await expect.poll(() => attempts.length).toBe(2)
    expect(attempts[1]).toBe(attempts[0])
    await expect(notes).toHaveCount(0)
    await expect(capture).toHaveCount(0)
  })
}

for (const refresh of ['blocked', 'failed']) {
  test(`an accepted message releases the composer when refresh is ${refresh}`, async ({ page }) => {
    const { messages } = await conversation(page)
    let posted = false, refreshStarted = false, release
    const pending = new Promise(resolve => { release = resolve })
    await page.route('**/api/chat/rooms/room-a/messages', route => {
      posted = true
      const { client_message_id, text } = route.request().postDataJSON()
      return route.fulfill({ status: 201, json: { ...messages['room-a'], id: 'saved-message', external_id: client_message_id, text } })
    })
    await page.route('**/api/chat/rooms/room-a/messages?*', async route => {
      if (!posted) return route.fallback()
      refreshStarted = true
      if (refresh === 'blocked') await pending
      return route.abort('connectionreset')
    })
    try {
      const draft = page.getByPlaceholder('Write a message…')
      await draft.fill('Synthetic accepted message')
      await page.getByRole('button', { name: 'Post', exact: true }).click()
      await expect.poll(() => refreshStarted).toBe(true)
      await expect.poll(() => page.evaluate(async () => {
        const { useChatStore } = await import('/app/chat/stores/chat.ts')
        return useChatStore(window.testApp.pinia).sending
      })).toBe(false)
      await expect(draft).toHaveValue('')
      await expect(page.locator('input[type=file]')).toBeEnabled()
      await draft.fill('Synthetic next message')
      await expect(page.getByRole('button', { name: 'Post', exact: true })).toBeEnabled()
      await expect(page.locator('.q-notification')).toHaveCount(0)
    } finally { release() }
  })
}

for (const { receipt, nextDraft } of [
  { receipt: 'socket', nextDraft: 'Synthetic next draft' },
  { receipt: 'history', nextDraft: '' },
  { receipt: 'history', nextDraft: 'Synthetic next draft' },
]) {
test(`a canonical receipt recovers a lost POST response (${receipt}, ${nextDraft ? 'new draft' : 'unchanged draft'})`, async ({ page }) => {
  const { messages } = await conversation(page)
  let submitted, release
  let posts = 0
  const pending = new Promise(resolve => { release = resolve })
  await page.route('**/api/chat/rooms/room-a/messages', async route => {
    posts++
    submitted = route.request().postDataJSON()
    await pending
    return route.abort('connectionreset')
  })
  const draft = page.getByPlaceholder('Write a message…')
  await draft.fill('Synthetic first message')
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  await expect.poll(() => submitted).toBeTruthy()
  if (nextDraft) await draft.fill(nextDraft)
  await page.route('**/api/chat/rooms/room-a/messages?*', route => route.fulfill({ json: {
    items: [messages['room-a'], { ...messages['room-a'], id: 'saved-message',
      external_id: submitted.client_message_id, text: submitted.text }], total: 2,
  } }))
  try {
    if (receipt === 'socket') {
      await page.evaluate(() => window.testApp.emitSocket('chat.personal_message', { data: { room_id: 'room-a', message_id: 'saved-message', is_new: true } }))
      await expect.poll(() => page.evaluate(async () => {
        const { useChatStore } = await import('/app/chat/stores/chat.ts')
        return useChatStore(window.testApp.pinia).messages.some(message => message.id === 'saved-message')
      })).toBe(true)
    }
    release()
    await expect(page.getByText('Synthetic first message', { exact: true })).toBeVisible()
    await expect(draft).toHaveValue(nextDraft)
    await expect(page.locator('.q-notification')).toHaveCount(0)
    await expect(page.locator('input[type=file]')).toBeEnabled()
    expect(posts).toBe(1)
  } finally { release() }
})
}

test('a late POST receipt cannot clear another conversation draft', async ({ page }) => {
  const { rooms, messages } = await conversation(page)
  let submitted, release
  const pending = new Promise(resolve => { release = resolve })
  await page.route('**/api/chat/rooms/room-a/messages', async route => {
    submitted = route.request().postDataJSON()
    await pending
    return route.fulfill({ status: 201, json: { ...messages['room-a'], id: 'saved-message',
      external_id: submitted.client_message_id, text: submitted.text } })
  })
  const draft = page.getByPlaceholder('Write a message…')
  await draft.fill('Synthetic first message')
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  await expect.poll(() => submitted).toBeTruthy()
  try {
    await page.evaluate(async room => {
      const { useChatStore } = await import('/app/chat/stores/chat.ts')
      await useChatStore(window.testApp.pinia).selectRoom(room)
    }, rooms[1])
    await expect(page.locator('.conversation-pane')).toContainText('Content room-b')
    await draft.fill('Synthetic other conversation draft')
    release()
    await expect(page.getByRole('button', { name: 'Post', exact: true })).toBeEnabled()
    await expect(draft).toHaveValue('Synthetic other conversation draft')
    await expect(page.locator('.conversation-pane')).not.toContainText('Synthetic first message')
  } finally { release() }
})

test('conversation activity bursts retain new messages without concurrent history reloads', async ({ page }) => {
  const state = await conversation(page)
  let release, requests = 0, active = 0, peak = 0, roomLists = 0
  await page.route('**/api/chat/rooms?*', route => {
    roomLists++
    return route.fulfill({ json: { items: state.rooms, total: state.rooms.length } })
  })
  const blocked = new Promise(resolve => { release = resolve })
  await page.route('**/api/chat/rooms/room-a/messages?*', async route => {
    const items = [{ ...state.messages['room-a'] }]
    requests++; peak = Math.max(peak, ++active)
    try {
      if (requests === 1) await blocked
      await route.fulfill({ json: { items, total: items.length, page: 1 } })
    } finally { active-- }
  })
  const signal = () => page.evaluate(() => window.testApp.emitSocket('chat.activity', {
    data: { room_id: 'room-a' },
  }))
  await signal()
  await expect.poll(() => requests).toBe(1)
  state.messages['room-a'].text = 'Content received during activity burst'
  await page.evaluate(() => {
    for (let index = 0; index < 30; index++) window.testApp.emitSocket('chat.activity', {
      data: { room_id: 'room-a' },
    })
  })
  const composer = page.locator('.composer-shell textarea')
  await composer.fill('Draft preserved during refresh')
  release()
  await expect(page.locator('.conversation-pane')).toContainText('Content received during activity burst')
  await expect(composer).toHaveValue('Draft preserved during refresh')
  expect(peak).toBe(1)
  expect(requests).toBe(2)
  expect(roomLists).toBe(0)
})

for (const supervised of [true, false]) {
  test(`Chat shows the recorded failure without model steps (supervision ${supervised})`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width: supervised ? 1280 : 390, height: 900 })
    const reply = { id: 'notice', external_id: 'notice', room_id: 'room-a',
      text: 'Unable to reply.', files: [], sender: null, direction: 'outbound',
      created_at: '2026-09-01T12:00:02Z', is_mine: false, status: 'sent' }
    const activity = { id: 'failed-round', status: 'ERROR_RESOLVED', attempt: 2,
      response_message_id: reply.id, message_ids: ['message-room-a', reply.id],
      tools_used: [], execution_time: 2, cost: 0, created_at: '2026-09-01T12:00:00Z' }
    const failure = 'The model provider rejected the request. (HTTP 400)'
    if (supervised) {
      await jsonRoute(page, '**/api/conversations/rounds/failed-round', {
        ...activity, last_error: failure, execution_result: { ...activity, messages: [],
          result: '', success: false, prompt: '', system_prompt: '', metadata: { error: 'private' } },
      })
    } else {
      await jsonRoute(page, '**/api/chat/rooms/room-a/activity/failed-round', {
        ...activity, result: '', success: false, interactions: [{ kind: 'error', content: failure }],
      })
    }
    await conversation(page, supervised ? ['CHAT_SEND', 'CONVERSATION_ACCESS'] : ['CHAT_SEND'],
      null, route => route.fulfill({ json: { items: [activity], total: 1 } }), { reply })
    await page.locator('.trace-summary').press('Enter')
    const detail = page.locator('.trace-detail')
    await expect(detail.getByRole('alert')).toHaveText(failure)
    await expect(detail.locator('.timeline-item--pending')).toHaveCount(0)
    await expect(detail).not.toContainText('private')
    await page.screenshot({ path: testInfo.outputPath('chat-failure.png') })
  })
}

for (const width of [390, 1280]) {
  test(`Chat tool receipts remain visible in the header and the steps after delivery and reopening (${width})`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 })
    const reply = { id: 'shell-response', external_id: 'shell-response', room_id: 'room-a',
      text: 'The shell survey has been queued.', files: [], sender: null, direction: 'outbound',
      created_at: '2026-09-01T12:00:02Z', is_mine: false, status: 'sent' }
    const activity = { id: 'shell-round', status: 'SUCCEEDED', attempt: 1,
      response_message_id: reply.id, message_ids: ['message-room-a', reply.id],
      tools_used: ['work_run'], execution_time: 2, cost: 0.02, created_at: '2026-09-01T12:00:00Z' }
    const text = { type: 'text', content: reply.text, stream_id: 'conversation:shell-round:1',
      stream_mode: 'snapshot', stream_complete: true }
    const result = { prompt: '', system_prompt: '', result: reply.text, messages: [text],
      success: true, cost: 0, execution_time: 0, tools_used: [], metadata: {} }
    // A compact terminal event can trail the full activity list. The saved
    // provider text and the public reply do not share a stream identity.
    let runtime = { kind: 'finished', sequence: 3, attempt: 1, round_id: activity.id, result, success: true }
    const tool = { type: 'tool', tool_name: 'work_run', content: '', success: true,
      tool_call_external_id: 'operation-a', stream_id: 'tool:operation-a', stream_complete: true }
    await jsonRoute(page, '**/api/conversations/rounds/shell-round', {
      id: activity.id, status: 'SUCCEEDED', attempt_count: 1,
      execution_result: { ...result, tools_used: activity.tools_used, execution_time: 2, cost: 0.02,
        messages: [tool, { ...text, stream_id: 'provider-reply' }] },
    })
    const operation = { id: tool.tool_call_external_id, name: 'work_run', type: 'function', status: 'completed',
      arguments: { label: 'Shell survey', objective: 'Catalogue a shell', mode: 'exec' },
      result: { action: 'CREATE_NEW', created: true, queued: true, resource_uri: 'galaris://work/shell' } }
    await jsonRoute(page, '**/api/llm-calls?*', [
      { ...call, purpose: 'conversation.text', conversation_round_id: activity.id,
        response_text: '', tool_calls: [operation], finish_reason: 'tool_calls' },
      { ...call, id: 'shell-followup', purpose: 'conversation.text', conversation_round_id: activity.id,
        response_text: reply.text, started_at: '2026-09-01T12:00:01Z' },
    ])
    await jsonRoute(page, '**/api/llm-providers/llms*', [])
    const privileges = ['CHAT_SEND', 'CONVERSATION_ACCESS', 'LLM_CALL_ACCESS']
    await conversation(page, privileges, null, route => route.fulfill({
      json: { items: [activity], total: 1, runtime },
    }), { reply })
    const summary = page.locator('.trace-summary')
    const steps = page.locator('.trace-detail .timeline-item')
    for (const phase of ['initial', 'history']) {
      if (phase === 'history') {
        runtime = null
        await mount(page, 'app/chat/pages/index.vue', { route: '/chat?room=room-a', privileges })
        await page.evaluate(() => window.testApp.dark(true))
      }
      await expect(summary.getByText('work_run', { exact: true })).toBeVisible()
      await expect(summary).toContainText('2.0 s')
      await summary.press('Enter')
      await expect(steps.first()).toContainText('work_run')
      await expect(steps.first()).toContainText('Success')
      await expect(steps.last()).toContainText(reply.text)
      await expect(steps).toHaveCount(2)
      await expect(steps.first().getByText('work_run', { exact: true })).toBeInViewport()
      const header = steps.first().getByRole('button', { name: /work_run/ })
      if (await header.getAttribute('aria-expanded') === 'false') await header.press('Enter')
      await expect(steps.first().getByRole('cell', { name: 'Catalogue a shell' })).toBeVisible()
      await expect(steps.first().getByRole('region', { name: 'Returned content' })).toContainText('CREATE_NEW')
      await expect(steps.first().getByRole('region', { name: 'Returned content' })).toBeInViewport()
      await page.screenshot({ animations: 'disabled', path: test.info().outputPath(`chat-tool-${phase}-${width}.png`) })
      await page.getByRole('tab', { name: /LLM calls/i }).click()
      const physical = page.locator('.llm-call-work-detail')
      await expect(physical).toHaveCount(2)
      await physical.first().locator('.q-expansion-item__toggle-icon').click()
      await expect(physical.first().getByRole('cell', { name: 'Catalogue a shell' })).toBeVisible()
      await expect(physical.first()).toContainText('CREATE_NEW')
      await expect(physical.first()).not.toContainText('pending')
      const toggle = physical.first().getByRole('button', { name: /work_run/ })
      await expect(toggle).toHaveAttribute('aria-expanded', 'true')
      await toggle.press('Space')
      await expect(physical.first().getByRole('region', { name: 'Returned content' })).toHaveCount(0)
      await toggle.press('Enter')
      await expect(physical.first().getByRole('region', { name: 'Returned content' })).toBeInViewport()
      await page.screenshot({ animations: 'disabled', path: test.info().outputPath(`chat-call-${phase}-${width}.png`) })
      await summary.click()
      await expect(summary.getByText('work_run', { exact: true })).toBeVisible()
      if (phase === 'history' && width === 1280) {
        // A supervisor can archive the call while the next opening is in flight.
        let release, reading = false
        const held = new Promise(resolve => { release = resolve })
        await page.route('**/api/llm-calls?*', async route => {
          reading = true
          await held
          await route.fallback()
        }, { times: 1 })
        await summary.click()
        try {
          await expect.poll(() => reading).toBe(true)
          await expect(physical).toHaveCount(0)
          await page.evaluate(id => window.testApp.emitSocket('llm_call.delete', { data: { id } }), call.id)
        } finally { release() }
        await expect(physical).toHaveCount(1)
        await expect(physical).toContainText(reply.text)
        await page.getByRole('tab', { name: /Reasoning steps/i }).click()
        await expect(steps.first()).toContainText('work_run')
        await expect(steps.first()).not.toContainText('Catalogue a shell')
      }
    }
  })
}

test('opening a conversation retains its running response when history refresh overlaps the initial activity', async ({ page }) => {
  let releaseActivity
  const opening = conversation(page, ['CHAT_SEND'], null, async route => {
    await new Promise(resolve => { releaseActivity = resolve })
    await route.fulfill({ json: {
      items: [{ id: 'synthetic-running-round', status: 'RUNNING', attempt: 1,
        created_at: '2026-09-01T12:01:00Z' }], total: 1,
      runtime: { round_id: 'synthetic-running-round', kind: 'snapshot', sequence: 1, attempt: 1,
        result: { prompt: '', system_prompt: '', messages: [{ type: 'text', content: 'Synthetic restored response' }],
          result: 'Synthetic restored response', success: true, execution_time: 0, cost: 0, tools_used: [], metadata: {} } },
    } })
  })
  await expect.poll(() => typeof releaseActivity).toBe('function')
  await refresh(page, 'overlapping-history', 'loadRecentMessages')
  await settled(page, 'overlapping-history')
  releaseActivity()
  await opening
  await expect(page.locator('.message-bubble--live')).toContainText('Synthetic restored response')
})

test('an admitted round is visible before streaming and keeps its response through startup', async ({ page }) => {
  await conversation(page)
  await jsonRoute(page, '**/api/chat/rooms/room-a/activity?*', {
    items: [{ id: 'admitted-round', status: 'FROZEN', created_at: '2026-09-01T12:01:00Z' }],
    total: 1,
  })
  await page.evaluate(() => window.testApp.emitSocket('chat.activity', {
    data: { room_id: 'room-a', round_id: 'admitted-round' },
  }))
  const response = page.locator('.message-bubble--live')
  await expect(response.getByRole('button', { name: /^Thinking/ })).toBeVisible()
  await expect(response).toHaveCount(1)

  await page.evaluate(() => {
    const emit = event => window.testApp.emitSocket('chat.runtime', {
      data: { room_id: 'room-a', round_id: 'admitted-round', ...event },
    })
    emit({ kind: 'started', sequence: 0 })
    emit({ kind: 'message', sequence: 1, message: { type: 'text', content: 'Synthetic ' } })
  })
  // A useful prefix must be visible while the round is still running.
  await expect(response).toContainText('Synthetic')
  await expect(response.getByRole('button', { name: /^Thinking/ })).toBeVisible()
  await page.evaluate(() => window.testApp.emitSocket('chat.runtime', { data: {
    room_id: 'room-a', round_id: 'admitted-round', kind: 'message', sequence: 2,
    message: { type: 'text', content: 'answer' },
  } }))
  await expect(response).toContainText('Synthetic answer')
  await page.evaluate(() => window.testApp.emitSocket('chat.runtime', { data: {
    room_id: 'room-a', round_id: 'admitted-round', kind: 'finished', sequence: 3, success: true,
  } }))
  await expect(response).toHaveCount(1)
  await expect(response).toContainText('Synthetic answer')
  await expect(page.locator('.conversation-pane')).toContainText('Content room-a')
})

test('stopping removes the agent response through late events and reopening, while a refused stop preserves it', async ({ page }, testInfo) => {
  await conversation(page)
  let activity = { id: 'stopped-round', status: 'RUNNING', attempt: 1,
    available_actions: ['pause', 'stop', 'respond'], control_action: null,
    response_message_id: null, message_ids: ['message-room-a'], tools_used: [],
    created_at: '2026-09-01T12:01:00Z' }
  await page.route('**/api/chat/rooms/room-a/activity?*', route => route.fulfill({
    json: { items: [activity], total: 1 },
  }))
  await refresh(page, 'running')
  await settled(page, 'running')
  const emit = event => page.evaluate(event => window.testApp.emitSocket('chat.runtime', {
    data: { room_id: 'room-a', round_id: 'stopped-round', attempt: 1, ...event },
  }), event)
  await emit({ kind: 'started', sequence: 0 })
  await emit({ kind: 'message', sequence: 1, message: { type: 'text', content: 'Unfinished answer' } })
  const response = page.locator('.message-bubble--live')
  await expect(response).toContainText('Unfinished answer')
  let commands = 0
  await page.route('**/api/chat/rooms/room-a/activity/stopped-round/control', route => {
    expect(route.request().postDataJSON()).toEqual({ action: 'stop', expected_attempt: 1 })
    commands += 1
    if (commands === 1) return route.fulfill({ status: 409, json: { detail: 'Synthetic stop refused' } })
    activity = { ...activity, control_action: 'stop', available_actions: [] }
    return route.fulfill({ json: { round_id: activity.id, status: activity.status, control_action: 'stop' } })
  })
  const stop = page.getByRole('button', { name: 'Stop response', exact: true })
  await stop.click()
  await expect(page.getByRole('alert')).toContainText('Synthetic stop refused')
  await expect(response).toContainText('Unfinished answer')
  await expect(stop).toBeEnabled()
  await stop.focus()
  await page.keyboard.press('Enter')
  await expect(response).toHaveCount(0)
  await expect(page.locator('.message-timeline')).toContainText('Content room-a')
  await emit({ kind: 'message', sequence: 2, message: { type: 'text', content: 'Late fragment' } })
  await expect(response).toHaveCount(0)
  activity = { ...activity, status: 'CANCELLED', control_action: null, available_actions: ['restart'] }
  await emit({ kind: 'finished', sequence: 3, success: false })
  await expect.poll(() => page.evaluate(async () => {
    const { useChatStore } = await import('/app/chat/stores/chat.ts')
    return useChatStore(window.testApp.pinia).activity[0]?.status
  })).toBe('CANCELLED')
  await mount(page, 'app/chat/pages/index.vue', { route: '/chat?room=room-a', privileges: ['CHAT_SEND'] })
  await expect(page.locator('.conversation-pane')).toContainText('Content room-a')
  await expect(page.locator('.message-row')).toHaveCount(1)
  await expect(page.getByText('Unfinished answer')).toHaveCount(0)
  await expect(page.getByText('Response stopped', { exact: true })).toHaveCount(0)
  await page.screenshot({ path: testInfo.outputPath('stopped-response-removed.png'), fullPage: true })
})

test('an intervention shows rewriting before HTTP catches up and the successor retains real errors', async ({ page }) => {
  const state = await conversation(page)
  const result = { prompt: '', system_prompt: '', messages: [], result: '', success: true,
    execution_time: 0, cost: 0, tools_used: [], metadata: {} }
  const emit = event => page.evaluate(event => window.testApp.emitSocket('chat.runtime', {
    data: { room_id: 'room-a', ...event },
  }), event)
  await emit({ round_id: 'draft-round', kind: 'started', sequence: 0 })
  await emit({ round_id: 'draft-round', kind: 'message', sequence: 1,
    message: { type: 'text', content: 'Provisional response' } })
  const response = page.locator('.message-bubble--live')
  await expect(response).toContainText('Provisional response')

  let release
  const pending = new Promise(resolve => { release = resolve })
  let submitted = false
  await page.route('**/api/chat/rooms/room-a/messages', route => {
    const { text } = route.request().postDataJSON()
    state.messages['room-a'] = { ...state.messages['room-a'], id: 'context-message',
      external_id: 'context-message', text }
    submitted = true
    return route.fulfill({ json: state.messages['room-a'] })
  })
  const successor = { round_id: 'successor-round', kind: 'snapshot', sequence: 1,
    result: { ...result, messages: [{ type: 'text', content: 'Updated response' }] } }
  await page.route('**/api/chat/rooms/room-a/activity?*', async route => {
    await pending
    await route.fulfill({ json: { items: [{ id: 'successor-round', status: 'RUNNING',
      tools_used: [], created_at: '2026-09-01T12:01:00Z' }], total: 1, runtime: successor } })
  })
  try {
    await page.locator('.composer-shell textarea').fill('Adapt to the new context')
    await page.getByRole('button', { name: 'Post', exact: true }).click()
    await expect.poll(() => submitted).toBe(true)
    await emit({ round_id: 'draft-round', kind: 'finished', sequence: 2, success: false,
      result: { ...result, success: false, metadata: { interrupted_by_new_input: true } } })
    await expect(response.getByRole('button', { name: /^Rewriting response/ })).toBeVisible()
    await expect(page.getByText('The execution encountered a problem')).toHaveCount(0)
    await page.screenshot({ path: test.info().outputPath('rewriting-in-chat.png') })
  } finally { release() }
  await expect(response).toContainText('Updated response')
  await expect(response.getByRole('button', { name: /^Thinking/ })).toBeVisible()
  await emit({ round_id: 'successor-round', kind: 'finished', sequence: 2, success: false,
    result: { ...result, success: false } })
  await expect(response.getByRole('button', { name: /^The execution encountered a problem/ })).toBeVisible()
  await expect(page.getByText('Rewriting response…')).toHaveCount(0)
})

for (const width of [1280, 390]) {
  test(`conversation header toggles all filters and creates a conversation at ${width}px`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width, height: 900 })
    const agents = [{ agent_id: 7, display_name: 'Alice', has_avatar: false }]
    await jsonRoute(page, '**/api/chat/viewer-agents', agents)
    await jsonRoute(page, '**/api/chat/recipients?*', { agents, total: agents.length })
    await conversation(page, ['CHAT_SEND', 'CHAT_MANAGE', 'CHAT_IMPERSONATE'])
    if (width < 1024) await page.getByRole('button', { name: 'Details', exact: true }).click()
    const header = page.locator('.sidebar-accordion-header').filter({ hasText: 'Conversations' })
    const toggle = header.getByRole('button', { name: 'Conversation display options', exact: true })
    const search = page.getByRole('textbox', { name: 'Search conversations…', exact: true })
    await expect(toggle).toHaveAttribute('aria-expanded', 'false')
    await expect(search).toBeHidden()
    await toggle.click()
    await expect(search).toBeVisible()
    await expect(page.locator('.viewer-select')).toBeVisible()
    await expect(page.getByRole('checkbox')).toHaveCount(2)
    await page.getByRole('checkbox', { name: 'Show archived conversations' }).click()
    await expect(page.getByRole('checkbox', { name: 'Show archived conversations' })).toBeChecked()
    await jsonRoute(page, '**/api/chat/rooms?*', { items: [], total: 0 })
    await search.fill('No matching conversation')
    await expect(page.locator('.room-item')).toHaveCount(0)
    await expect(search).toBeVisible()
    await toggle.click()
    await expect(search).toBeHidden()
    await toggle.click()
    await expect(search).toHaveValue('No matching conversation')
    await expect(page.getByRole('checkbox', { name: 'Show archived conversations' })).toBeChecked()
    await page.screenshot({ path: testInfo.outputPath('conversation-filters.png'), fullPage: true })
    await toggle.click()
    await header.getByRole('button', { name: 'New conversation with an agent', exact: true }).click()
    await expect(page.getByRole('dialog')).toBeVisible()
    await expect(page.getByRole('combobox', { name: 'Agent', exact: true })).toBeVisible()
    await page.getByRole('dialog').getByRole('button', { name: 'Close', exact: true }).click()
    await expect(page.getByRole('dialog')).toHaveCount(0)
  })
}

for (const section of [
  { path: 'documents', label: 'Documents', privilege: 'DOCUMENT_ACCESS', event: 'document.update',
    item: { id: 'doc-a', label: 'Available document', uri: 'document://doc-a', revision: 1 } },
  { path: 'work', label: 'Work', privilege: 'WORK_ACCESS', event: 'work.update',
    item: { id: 'work-a', label: 'Available work', status: 'SUCCESS', agent_id: null, data: {}, revision: 1,
      tree_parent_id: null, created_at: '2026-09-01T12:00:00Z' } },
  { path: 'processes', label: 'Processes', privilege: 'PROCESS_READ', event: 'process_run.update',
    item: { id: 'process-a', process_label: 'Available process', status: 'success', created_at: '2026-09-01T12:00:00Z' } },
]) {
  test(`${section.path} expand with content, preserve manual collapse and reset on room changes`, async ({ page }) => {
    let items = []
    let reads = 0
    await page.route(`**/api/chat/rooms/room-a/${section.path}?*`, route => {
      reads += 1
      return route.fulfill({ json: { items, total: items.length, page: 1, page_size: 50 } })
    })
    await jsonRoute(page, `**/api/chat/rooms/room-b/${section.path}?*`, { items: [], total: 0 })
    await jsonRoute(page, '**/api/chat/recipients?*', { agents: [], total: 0 })
    await jsonRoute(page, '**/api/work/activity', [])
    await jsonRoute(page, /\/api\/documents\/doc-a(?:\?.*)?$/, { item: documentFixture, agent_id: 7 })
    await conversation(page, ['CHAT_SEND', section.privilege])
    const header = page.locator('.sidebar-accordion-header').filter({ hasText: section.label })
    await expect.poll(() => reads).toBeGreaterThan(0)
    await expect(header).toHaveAttribute('aria-expanded', 'false')
    const refreshSection = async () => {
      const previous = reads
      await page.evaluate(event => window.testApp.emitSocket(event, { data: {} }), section.event)
      await expect.poll(() => reads).toBeGreaterThan(previous)
    }
    items = [section.item]
    await refreshSection()
    await expect(header).toHaveAttribute('aria-expanded', 'true')
    await header.click()
    await refreshSection()
    await expect(header).toHaveAttribute('aria-expanded', 'false')
    await header.click()
    items = []
    await refreshSection()
    await expect(header).toHaveAttribute('aria-expanded', 'false')
    items = [section.item]
    await refreshSection()
    await expect(header).toHaveAttribute('aria-expanded', 'true')
    await page.evaluate(() => window.testApp.navigate('/chat?room=room-b'))
    await expect(page.locator('.conversation-pane')).toContainText('Content room-b')
    await expect(header).toHaveAttribute('aria-expanded', 'false')
  })
}

test('work waits for the initial message boundary and requests agent names only for assigned work', async ({ page }) => {
  const boundaries = []
  let catalogues = 0
  let release
  const pending = new Promise(resolve => { release = resolve })
  const item = { id: 'work-a', label: 'Assigned work', status: 'SUCCESS', agent_id: 8, data: {}, revision: 1,
    tree_parent_id: null, created_at: '2026-09-01T12:00:00Z' }
  let items = []
  await page.route('**/api/chat/rooms/room-a/work?*', route => {
    boundaries.push(new URL(route.request().url()).searchParams.get('from_message_id'))
    return route.fulfill({ json: { items, total: items.length, page: 1, page_size: 10 } })
  })
  await jsonRoute(page, '**/api/work/activity', [])
  page.on('request', request => { if (new URL(request.url()).pathname === '/api/chat/recipients') catalogues++ })
  try {
    await conversation(page, ['CHAT_SEND', 'WORK_ACCESS'], null, async route => {
      await pending
      await route.fulfill({ json: { items: [], total: 0 } })
    }, { waitForConversation: false })
    await expect(page.locator('.agent-work_items-panel')).toBeAttached()
    release()
    await expect.poll(() => boundaries).toEqual(['message-room-a'])
    expect(catalogues).toBe(0)
    await jsonRoute(page, '**/api/chat/recipients?*', { agents: [{ agent_id: 8, display_name: 'Synthetic colleague' }] })
    items = [item]
    await page.evaluate(() => window.testApp.emitSocket('work.update', { data: {} }))
    await expect(page.locator('.agent-work-row')).toContainText('Synthetic colleague')
    expect(catalogues).toBe(1)
  } finally { release() }
})

test('work update bursts keep one room work read in flight and reconcile after a failure', async ({ page }) => {
  const work = { id: 'work-a', label: 'Initial work', status: 'SUCCESS', agent_id: null, data: {}, revision: 1,
    tree_parent_id: null, created_at: '2026-09-01T12:00:00Z' }
  const workItemsUrl = '**/api/chat/rooms/room-a/work?*'
  await jsonRoute(page, workItemsUrl, { items: [work], total: 1, page: 1, page_size: 10 })
  await jsonRoute(page, '**/api/work/activity', [])
  await conversation(page, ['CHAT_SEND', 'WORK_ACCESS'])
  await expect(page.getByText(work.label, { exact: true })).toBeVisible()
  await page.clock.install()

  let release
  const blocked = new Promise(resolve => { release = resolve })
  let reads = 0, active = 0, peak = 0
  const updated = { ...work, label: 'Reconciled work', revision: 2 }
  await page.route(workItemsUrl, async route => {
    const first = ++reads === 1
    peak = Math.max(peak, ++active)
    try {
      if (first) {
        await blocked
        await route.abort('failed')
      } else {
        await route.fulfill({ json: { items: [updated], total: 1, page: 1, page_size: 10 } })
      }
    } finally { active-- }
  })
  const signal = () => page.evaluate(() => window.testApp.emitSocket('work.update', { data: {} }))
  try {
    await signal()
    await page.clock.runFor(300)
    await expect.poll(() => reads).toBe(1)
    for (let burst = 0; burst < 3; burst++) {
      await signal()
      await page.clock.runFor(300)
    }
    release()
    await expect(page.getByText(updated.label, { exact: true })).toBeVisible()
    expect(peak).toBe(1)
    expect(reads).toBe(2)
  } finally { release() }
})

for (const status of [403, 404]) {
  test(`a late ${status} from a previous room cannot clear the current conversation`, async ({ page }) => {
    await conversation(page)
    const currentRoom = page.locator('.conversation-list [aria-current="true"]')
    await expect(currentRoom).toHaveCount(1)
    await expect(currentRoom).toContainText('Conversation a')
    let release
    await page.route('**/api/chat/rooms/room-a', async route => {
      await new Promise(resolve => { release = resolve })
      await route.fulfill({ status, json: { detail: 'Access no longer available' } })
    })
    await refresh(page, 'old')
    await expect.poll(() => Boolean(release)).toBe(true)
    await page.evaluate(() => window.testApp.navigate('/chat?room=room-b'))
    await expect(page.locator('.conversation-pane')).toContainText('Content room-b')
    release()
    await settled(page, 'old')
    await expect(page.locator('.conversation-pane')).toContainText('Content room-b')
    await expect(currentRoom).toHaveCount(1)
    await expect(currentRoom).toContainText('Conversation b')
    await expect(page.locator('.composer-fields textarea')).toBeEditable()
  })
}

test('an older HTTP projection cannot overwrite a newer accepted message', async ({ page }) => {
  const state = await conversation(page)
  let release
  await page.route('**/api/chat/rooms/room-a/activity?*', async route => {
    await new Promise(resolve => { release = resolve })
    await route.fulfill({ json: { items: [], total: 0 } })
  }, { times: 1 })
  await refresh(page, 'old')
  await expect.poll(() => Boolean(release)).toBe(true)
  state.messages['room-a'].text = 'Current authoritative content'
  await refresh(page, 'new')
  await settled(page, 'new')
  await expect(page.locator('.conversation-pane')).toContainText('Current authoritative content')
  release()
  await settled(page, 'old')
  await expect(page.locator('.conversation-pane')).toContainText('Current authoritative content')
})

test('a current access denial still removes protected conversation content', async ({ page }) => {
  await conversation(page)
  await jsonRoute(page, '**/api/chat/rooms?*', { items: [], total: 0 })
  await page.route('**/api/chat/rooms/room-a', route => route.fulfill({ status: 403, json: { detail: 'Revoked' } }))
  await refresh(page, 'denied')
  await settled(page, 'denied')
  await expect(page.getByText('Content room-a', { exact: true })).toHaveCount(0)
})

test('a failed newer refresh does not discard an otherwise valid pending response', async ({ page }) => {
  const state = await conversation(page)
  state.messages['room-a'].text = 'Recovered authoritative content'
  let release
  await page.route('**/api/chat/rooms/room-a/activity?*', async route => {
    await new Promise(resolve => { release = resolve })
    await route.fulfill({ json: { items: [], total: 0 } })
  }, { times: 1 })
  await refresh(page, 'pending')
  await expect.poll(() => Boolean(release)).toBe(true)
  await page.route('**/api/chat/rooms/room-a/messages?*', route => route.fulfill({
    status: 503, json: { detail: 'Temporarily unavailable' },
  }), { times: 1 })
  await refresh(page, 'failed')
  await settled(page, 'failed')
  release()
  await settled(page, 'pending')
  await expect(page.locator('.conversation-pane')).toContainText('Recovered authoritative content')
})

test('a superseded room-list denial cannot clear an authorized conversation', async ({ page }) => {
  await conversation(page)
  let release
  await page.route('**/api/chat/rooms?*', async route => {
    await new Promise(resolve => { release = resolve })
    await route.fulfill({ status: 403, json: { detail: 'Old scope' } })
  }, { times: 1 })
  await refresh(page, 'old-list', 'loadRooms')
  await expect.poll(() => Boolean(release)).toBe(true)
  await refresh(page, 'new-list', 'loadRooms')
  await settled(page, 'new-list')
  release()
  await settled(page, 'old-list')
  await expect(page.locator('.conversation-pane')).toContainText('Content room-a')
})

test('a denied history page from the previous room cannot clear the new selection', async ({ page }) => {
  const state = await conversation(page)
  await jsonRoute(page, '**/api/chat/rooms/room-a/messages?*', {
    items: [state.messages['room-a']], total: 100, page: 1,
  })
  await refresh(page, 'history-ready')
  await settled(page, 'history-ready')
  let release
  await page.route('**/api/chat/rooms/room-a/messages?*', async route => {
    await new Promise(resolve => { release = resolve })
    await route.fulfill({ status: 403, json: { detail: 'Old scope' } })
  })
  await refresh(page, 'history', 'loadOlderMessages')
  await expect.poll(() => Boolean(release)).toBe(true)
  await page.evaluate(() => window.testApp.navigate('/chat?room=room-b'))
  await expect(page.locator('.conversation-pane')).toContainText('Content room-b')
  release()
  await settled(page, 'history')
  await expect(page.locator('.conversation-pane')).toContainText('Content room-b')
})

for (const switchRoom of [false, true]) {
  test(`a stream gap remains recoverable while another projection is pending (switch room: ${switchRoom})`, async ({ page }) => {
    await conversation(page)
    const target = switchRoom ? 'room-b' : 'room-a'
    const runtime = { room_id: target, round_id: 'new-round', kind: 'snapshot', sequence: 3,
      result: { prompt: '', messages: [{ type: 'text', content: 'Recovered live response' }],
        result: '', success: true, execution_time: 0, cost: 0, tools_used: [] } }
    const gap = room_id => page.evaluate(room_id => window.testApp.emitSocket('chat.runtime', {
      data: { room_id, round_id: 'new-round', kind: 'message', sequence: 3,
        message: { type: 'text', content: 'missing delta' } },
    }), room_id)
    let release
    await page.route('**/api/chat/rooms/room-a/activity?*', async route => {
      await new Promise(resolve => { release = resolve })
      await route.fulfill({ json: { items: [], total: 0 } })
    }, { times: 1 })
    await gap('room-a')
    await expect.poll(() => Boolean(release)).toBe(true)
    if (switchRoom) {
      await page.evaluate(() => window.testApp.navigate('/chat?room=room-b'))
      await expect(page.locator('.conversation-pane')).toContainText('Content room-b')
    }
    await jsonRoute(page, `**/api/chat/rooms/${target}/activity?*`, {
      items: [{ id: 'new-round', status: 'RUNNING', created_at: '2026-09-01T12:01:00Z' }], total: 1, runtime,
    })
    await gap(target)
    if (!switchRoom) release()
    try {
      await expect(page.locator('.conversation-pane')).toContainText('Recovered live response')
    } finally {
      release()
    }
  })
}
