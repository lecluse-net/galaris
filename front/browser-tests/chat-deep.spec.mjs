import { test, expect, jsonRoute, mount } from './fixtures.mjs'

test.use({ permissions: ['microphone'], launchOptions: { args: ['--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream'] } })

for (const { width, editorPanel } of [{ width: 1280 }, { width: 390 }, { width: 1280, editorPanel: true }]) {
test(`Deep follows and restores the direct stream in ${editorPanel ? 'the editor panel' : `Chat at ${width}px`}`, async ({ page }, testInfo) => {
  await page.setViewportSize({ width, height: 844 })
  const room = { id: 'room-deep', label: 'Synthetic Deep conversation', kind: 'direct',
    agent_id: 7, agent_name: 'Alice', agent_active: false, source: null, writable: true,
    members: [], muted: false, archived: false, unread_count: 0, conversation_type: 'text' }
  const desktopChat = !editorPanel && width >= 1024
  const messages = []
  const postedBodies = []
  const streamReads = []
  let delayedStream
  const drawing = '\n\n<svg width="64" height="32"><title>Sample drawing</title><desc>'
    + 'description '.repeat(400) + '</desc>\n\n<circle cx="16" cy="16" r="15"/></svg>'
  const fragments = [
    { sequence: 1, kind: 'text', payload: { content: 'Synthetic ' } },
    { sequence: 2, kind: 'activity', payload: {
      type: 'thinking', activity_ref: 'thought-1', activity_state: 'running', content: 'Checking',
    } },
    { sequence: 3, kind: 'activity', payload: {
      type: 'thinking', activity_ref: 'thought-1', activity_state: 'completed', content: ' the sample.',
    } },
    { sequence: 4, kind: 'activity', payload: {
      activity_ref: 'agent:review', tool_name: 'Review', activity_state: 'running', content: 'Inspect sample checkout',
    } },
    { sequence: 5, kind: 'activity', payload: {
      activity_ref: 'command:test', parent_activity_ref: 'agent:review', tool_name: 'make tests', activity_state: 'completed',
      content: 'Synthetic tests passed',
    } },
    { sequence: 6, kind: 'text', payload: { content: 'response.' + drawing } },
    { sequence: 7, kind: 'activity', payload: {
      type: 'tool', activity_ref: 'read-1', tool_name: 'team_list', activity_state: 'running',
    } },
    { sequence: 8, kind: 'activity', payload: {
      type: 'tool', activity_ref: 'read-1', tool_name: 'team_list', activity_state: 'completed', success: true,
    } },
  ]
  let enabled = false
  let staleMode = null
  let submission = null
  let interrupted = null
  let includeSubmission = true
  for (const [url, value] of [
    ['**/api/chat/status', { enabled: true, chat_enabled: true, max_attachment_bytes: 1000000 }],
    ['**/api/chat/inbox', { unread_count: 0 }],
    ['**/api/chat/rooms?*', { items: [room], total: 1 }],
    ['**/api/chat/rooms/room-deep', room],
    ['**/api/chat/rooms/room-*/activity?*', { items: [], total: 0 }],
    ['**/api/chat/rooms/room-*/read', {}],
    ['**/api/chat/rooms/room-*/commands', { commands: ['work', 'deep'] }],
    ['**/api/chat/rooms/room-*/speech/status*', { available_agent_ids: [] }],
    ['**/api/chat/rooms/room-deep/messages/*/previews*', []],
    ['**/api/chat/emojis/frequent', { items: [] }],
  ]) await jsonRoute(page, url, value)
  await page.route('**/api/chat/agents/7/avatar', route => route.fulfill({
    contentType: 'image/svg+xml',
    body: '<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="#16425b"/><text x="16" y="22" text-anchor="middle" fill="white" font-size="16">A</text></svg>',
  }))
  let roomReads = 0
  await page.route('**/api/chat/rooms/room-deep/deep', route => {
    roomReads++
    return route.fulfill({ json: { enabled: staleMode ?? enabled, submissions: includeSubmission ? [interrupted, submission].filter(Boolean) : [] } })
  })
  await page.route('**/api/chat/rooms/room-deep/deep/*/events?*', async route => {
    const after = Number(new URL(route.request().url()).searchParams.get('after'))
    streamReads.push(after)
    const batch = fragments.filter(event => event.sequence > after && event.sequence <= submission.sequence)
    if (route.request().headers().accept === 'application/x-ndjson') {
      if (delayedStream) await delayedStream
      return route.fulfill({ contentType: 'application/x-ndjson', body: batch.map(item => JSON.stringify([item]) + '\n').join('') })
    }
    // Simulate a multi-page replay even with a small synthetic response.
    return route.fulfill({ json: batch.slice(0, 2) })
  })
  await page.route('**/api/chat/rooms/room-deep/messages?*', route =>
    route.fulfill({ json: { items: messages, total: messages.length, page: 1 } }))
  await page.route('**/api/chat/rooms/room-deep/messages', route => {
    const body = route.request().postDataJSON()
    postedBodies.push(body)
    const text = body.text.trim()
    const explicitDeep = /^@deep\s/i.test(text)
    if (!explicitDeep && body.expected_deep !== enabled) {
      staleMode = null
      return route.fulfill({ status: 409, json: { detail: { code: 'chat_mode_changed', deep_enabled: enabled } } })
    }
    const message = { id: body.client_message_id, external_id: body.client_message_id, room_id: room.id,
      direction: 'inbound', text: body.text, created_at: new Date().toISOString(),
      sender: null, files: [], is_mine: true, status: 'admitted' }
    messages.push(message)
    if (text === '@deep') enabled = !enabled
    else if (enabled || explicitDeep) {
      if (explicitDeep) enabled = true
      if (submission?.state === 'running') interrupted = { ...submission, state: 'interrupted', stop_requested: true }
      submission = { id: submission ? message.id : 'submission-one', session_id: 'session-one', message_id: message.id,
        response_message_id: null, state: 'running', sequence: 0, stop_requested: false,
        has_activity: false, approvals: [], can_steer: desktopChat }
    }
    return route.fulfill({ status: 201, json: message })
  })

  const open = async () => {
    if (editorPanel) {
      await mount(page, 'app/chat/components/EmbeddedConversationPanel.vue', {
        privileges: ['CHAT_SEND'], containerStyle: { height: '740px' },
      })
      await page.getByRole('combobox', { name: 'Open a conversation' }).click()
      await page.getByRole('option', { name: room.label }).click()
      return
    }
    await mount(page, 'app/chat/pages/index.vue', {
      route: '/chat?room=room-deep', browserHistory: true,
      privileges: ['CHAT_SEND', 'TOPIC_ACCESS', ...(desktopChat ? ['CHAT_MANAGE'] : [])],
      shell: true, dark: width < 1024, connected: desktopChat,
    })
    if (width < 1024) {
      const backdrop = page.locator('.q-drawer__backdrop')
      await expect(backdrop).toBeVisible()
      await backdrop.click({ position: { x: width - 15, y: 120 } })
      await expect(backdrop).toBeHidden()
    }
  }
  const socket = (name, data) => page.evaluate(({ name, data }) => window.testApp.emitSocket(name, { data }), { name, data })
  if (desktopChat) {
    await page.clock.install()
    await jsonRoute(page, '**/api/auth/me', { id: 1, email: 'test@example.invalid', display_name: 'Test User', language: 'en' })
    enabled = true
  }
  await open()
  if (desktopChat) {
    const indicator = page.locator('.conversation-toolbar').getByText('Deep', { exact: true })
    await expect(indicator).toBeVisible()
    await page.clock.runFor(500)
    const idle = roomReads
    await page.clock.runFor(16_000)
    expect(roomReads - idle).toBe(0)
    await page.clock.fastForward(20_000)
    await page.clock.runFor(500)
    expect(roomReads - idle).toBe(0)
    await socket('disconnect')
    enabled = false
    await page.clock.fastForward(30_000)
    await expect(indicator).toBeHidden()
    enabled = true
    await socket('connect')
    await expect(indicator).toBeVisible()
    enabled = false
    await socket('chat.personal_message', { room_id: room.id, is_new: true })
    await expect(indicator).toBeHidden()
  }
  const header = page.locator(editorPanel ? '.document-conversation-header' : '.conversation-toolbar')
  const deepIndicator = header.getByText(/^Deep(?: off)?$/)
  await expect(deepIndicator).toHaveCount(0)
  const composer = page.getByPlaceholder('Write a message…')
  if (editorPanel) {
    await expect(composer).toBeFocused()
    await page.evaluate(() => window.testApp.setProps({ visible: false }))
    await header.getByRole('button', { name: 'Hide conversation' }).focus()
    await page.evaluate(() => window.testApp.setProps({ visible: true }))
    await expect(composer).toBeFocused()
  }
  const transcript = 'Transcribed synthetic request @work.'
  await page.route('**/api/chat/rooms/room-deep/dictation', route => {
    expect(route.request().headers()['content-type']).toContain('multipart/form-data')
    return route.fulfill({ json: { text: transcript } })
  })
  const send = () => width >= 1024 ? composer.press('Enter') : page.getByRole('button', { name: 'Post', exact: true }).click()
  if (desktopChat) {
    await page.getByRole('button', { name: 'Show @ commands' }).click()
    await page.getByText('@work', { exact: true }).click()
    await expect(composer).toHaveValue(/^@work\s*$/)
    await composer.fill('@work Summarize the synthetic report')
    await send()
    await expect(composer).toHaveValue('')
    expect(postedBodies.at(-1)).toMatchObject({
      text: '@work Summarize the synthetic report', work_requested: true, expected_deep: false,
    })
    expect(postedBodies.at(-1).reasoning_effort_override ?? null).toBeNull()
    await expect(deepIndicator).toHaveCount(0)
  }
  const conflictNotice = page.getByText('The conversation mode changed. Check the displayed mode, then send your message again.')
  const expectBlocked = async (previousMode, literal) => {
    const acceptedBefore = messages.length
    const postedBefore = postedBodies.length
    await send()
    await expect(conflictNotice).toBeVisible()
    await expect(composer).toHaveValue(literal)
    await expect(deepIndicator).toHaveCount(previousMode ? 0 : 1)
    expect(postedBodies).toHaveLength(postedBefore + 1)
    expect(postedBodies.at(-1).expected_deep).toBe(previousMode)
    expect(postedBodies.at(-1).text).toBe(literal)
    expect(messages).toHaveLength(acceptedBefore)
  }
  if (editorPanel) {
    await composer.fill('@deep')
  } else {
    await page.getByRole('button', { name: 'Show @ commands' }).click()
    await page.getByText('@deep', { exact: true }).click()
  }
  await expect(composer).toHaveValue('@deep')
  let literal
  if (width >= 1024) {
    if (!editorPanel) {
      // An enable from another tab must not turn this standalone command into a disable.
      enabled = true
      staleMode = false
      await expectBlocked(false, '@deep')
      await send()
      await expect(deepIndicator).toHaveCount(0)
      await expect(composer).toHaveValue('')
      expect(postedBodies.at(-1).expected_deep).toBe(true)
      await composer.fill('@deep')
    }
    await send()
    await expect(header.getByText('Deep', { exact: true })).toBeVisible()
    await page.getByRole('button', { name: 'Start voice dictation' }).click()
    await page.getByRole('button', { name: 'Stop voice dictation' }).click()
    await expect(composer).toHaveValue(transcript)
    // A provisional transcript can arrive before the last audio segment settles.
    await expect(page.getByRole('button', { name: 'Post', exact: true })).toBeEnabled()
    literal = transcript
    if (editorPanel) {
      enabled = false
      staleMode = true
      await expectBlocked(true, literal)
      literal = `@deep ${literal}`
      await composer.fill(literal)
    }
  } else {
    // Deep was enabled elsewhere and this tab still shows standard Chat.
    enabled = true
    staleMode = false
    literal = '  @topic   Run the synthetic checks\n    preserve indentation  '
    await composer.fill(literal)
    await expect(composer).toHaveValue(literal)
    await expect(deepIndicator).toHaveCount(0)
    await expectBlocked(false, literal)
  }
  await send()
  await expect(header.getByText('Deep', { exact: true })).toBeVisible()
  await expect.poll(() => postedBodies.at(-1)?.text).toBe(literal)
  expect(postedBodies.at(-1).expected_deep).toBe(!editorPanel)
  expect(postedBodies.at(-1).text_format).toBe(editorPanel ? 'composer' : 'composer_with_topic')
  expect(postedBodies.at(-1).work_requested ?? false).toBe(false)
  const reply = page.locator('.message-row').filter({ has: page.getByText('Details', { exact: true }) })
  const details = reply.getByRole('button', { name: 'Details', exact: true })
  await expect(reply.getByRole('button', { name: 'Stop this execution' })).toBeVisible()
  await expect(reply.getByText('Deep', { exact: true })).toBeVisible()
  await expect(details).toHaveCount(0)
  const reflection = reply.getByRole('region', { name: 'Thinking' })
  await expect(reflection).toHaveCount(0)
  submission.sequence = 1
  // Recover a missed stream notification while an execution is running.
  if (desktopChat) await page.clock.runFor(5500)
  else await socket('chat.deep', { room_id: room.id })
  await expect(reply.getByText('Synthetic', { exact: true })).toBeVisible()
  await expect(reply.getByRole('img', { name: 'Alice' })).toHaveJSProperty('naturalWidth', 32)
  await expect(reply.getByRole('button', { name: 'Stop this execution' })).toBeVisible()
  await expect(details).toHaveCount(0)
  if (desktopChat) {
    await composer.fill('Change the synthetic direction')
    await page.getByRole('button', { name: 'Show @ commands' }).click()
    await page.getByText('@steer', { exact: true }).click()
    await expect(composer).toHaveValue('@steer Change the synthetic direction')
    await composer.fill('')
    await composer.press('Escape')
  }
  await expect(reflection).toHaveCount(0)
  await reply.screenshot({ path: testInfo.outputPath(`deep-stream-${width}.png`), animations: 'disabled' })

  submission.sequence = 2
  submission.has_activity = true
  submission.usage = { calls: 2, seconds: 75.4, tokens: 321, input_tokens: 300, output_tokens: 21,
    estimated: true, inference_cost: 0.123456, subscription: true, cost: 0 }
  await socket('chat.deep', { room_id: room.id })
  await expect(details).toHaveAttribute('aria-expanded', 'false')
  await expect(details).toContainText('75.4 s')
  await expect(details).toContainText('0.1235')
  await expect(reply.getByText('321 tokens')).not.toBeVisible()
  await details.click()
  await expect(reflection).toBeVisible()
  await expect(reply.getByText(/321 tokens|Estimated|Billed|2 calls|Subscription/)).toHaveCount(0)
  if (desktopChat) {
    const handle = reply.getByRole('separator', { name: /Resize thinking area/ })
    await handle.scrollIntoViewIfNeeded()
    const box = await reflection.boundingBox()
    await handle.hover()
    const grip = await handle.boundingBox()
    await page.mouse.down()
    await page.mouse.move(grip.x + grip.width / 2, grip.y + grip.height / 2 + 46, { steps: 5 })
    await page.mouse.up()
    await expect.poll(async () => (await reflection.boundingBox()).height).toBeGreaterThan(box.height)
    await handle.press('ArrowDown')
    await expect.poll(async () => (await reflection.boundingBox()).height).toBeGreaterThan(box.height + 50)
    await handle.dblclick()
    await expect.poll(async () => (await reflection.boundingBox()).height).toBe(box.height)
  }
  await expect(reply.getByText('Checking', { exact: true })).toBeVisible()
  submission.sequence = 7
  await socket('chat.deep', { room_id: room.id })
  const tool = reply.locator('strong').filter({ hasText: 'team_list' }).locator('..')
  await expect(tool).toContainText('Running')
  submission.sequence = fragments.length
  await socket('chat.deep', { room_id: room.id })
  await expect(tool).toContainText('Completed')
  await expect(reply.getByText('Checking the sample.', { exact: true })).toBeVisible()
  await expect(reply.getByText('Synthetic response.', { exact: true })).toBeVisible()
  await expect(reply.getByRole('img', { name: 'Sample drawing' })).toHaveJSProperty('naturalWidth', 64)
  await reply.screenshot({ path: testInfo.outputPath(`deep-thinking-${width}.png`), animations: 'disabled' })
  await reply.getByText('Review', { exact: true }).last().click()
  await reply.getByRole('button', { name: /Expand "make tests"/ }).click()
  await expect(reply.getByText('Synthetic tests passed', { exact: true })).toBeVisible()

  const beforeReplay = streamReads.length
  let resume
  delayedStream = new Promise(resolve => { resume = resolve })
  await open()
  await expect(header.getByText('Deep', { exact: true })).toBeVisible()
  await expect(page.getByText('Synthetic response.', { exact: true })).toHaveCount(1)
  await details.click()
  await expect(tool).toContainText('Completed')
  await expect(reply.getByText('Checking the sample.', { exact: true })).toBeVisible()
  await expect(reply.getByRole('img', { name: 'Sample drawing' })).toBeVisible()
  await expect.poll(() => streamReads.slice(beforeReplay)).toEqual(expect.arrayContaining([0, 2, 4, 6]))
  resume()
  delayedStream = undefined
  expect(streamReads.filter(after => after === 0).length).toBeGreaterThanOrEqual(2)

  // A Messenger response may be visible before the updated submission status.
  messages.push({ id: 'final-deep', external_id: 'final-deep', room_id: room.id,
    direction: 'outbound', text: 'Synthetic response.' + drawing, created_at: new Date().toISOString(),
    sender: { display_name: 'Alice', agent_id: 7, is_ai: true }, deep_submission_id: submission.id,
    files: [], is_mine: false, status: 'accepted' })
  await socket('chat.personal_message', { room_id: room.id, is_new: true })
  await expect(reply).toHaveAttribute('data-message-id', 'final-deep')
  await expect(details).toContainText('0.1235')
  await expect(reply.getByRole('img', { name: 'Sample drawing' })).toBeVisible()
  await expect(page.getByText('Synthetic response.', { exact: true })).toHaveCount(1)
  submission.state = 'completed'
  submission.response_message_id = 'final-deep'
  submission.can_steer = false
  await socket('chat.deep', { room_id: room.id })
  await expect(reply.getByRole('button', { name: 'Stop this execution' })).toHaveCount(0)

  const readsBeforeReopen = streamReads.length
  await open()
  await expect(details).toHaveAttribute('aria-expanded', 'false')
  await reply.screenshot({ path: testInfo.outputPath(`deep-compact-${width}.png`), animations: 'disabled' })
  await details.click()
  await expect.poll(() => streamReads.length).toBeGreaterThan(readsBeforeReopen)
  await expect(reply.getByText('Checking the sample.', { exact: true })).toBeVisible()
  await reply.getByText('Review', { exact: true }).last().click()
  await reply.getByRole('button', { name: /Expand "make tests"/ }).click()
  await expect(reply.getByText('Synthetic tests passed', { exact: true })).toBeVisible()

  const previous = submission
  interrupted = previous
  submission = { ...previous, id: 'next-turn', state: 'running', sequence: 0, has_activity: false, response_message_id: null }
  await socket('chat.deep', { room_id: room.id })
  await expect(page.getByText('Checking the sample.', { exact: true })).toHaveCount(0)
  await expect(reflection).toHaveCount(0)
  await expect(page.getByText('Synthetic response.', { exact: true })).toHaveCount(1)
  interrupted = null
  submission = previous
  await socket('chat.deep', { room_id: room.id })

  await composer.fill('@deep')
  await send()
  await expect(deepIndicator).toHaveCount(0)
  await expect(reply.getByText('Deep', { exact: true })).toBeVisible()

  includeSubmission = false
  const saved = messages.find(message => message.id === 'final-deep')
  saved.text += '\n\n```html\n<div>' + 'Preview row<br>'.repeat(18)
    + '<details><summary>More rows</summary>' + 'Additional row<br>'.repeat(60) + '</details></div>\n```'
  await open()
  const historicalReply = page.locator('[data-message-id="final-deep"]')
  await expect(historicalReply.getByText('Synthetic response.', { exact: true })).toBeVisible()
  await expect(historicalReply.getByText('Deep', { exact: true })).toBeVisible()
  const preview = historicalReply.frameLocator('iframe').locator('body')
  await expect(preview).toContainText('Preview row')
  const overflow = () => preview.evaluate(() => document.documentElement.scrollHeight - innerHeight)
  await expect.poll(overflow).toBe(0)
  const more = preview.getByText('More rows')
  await more.click()
  await expect.poll(overflow).toBeGreaterThan(0)
  await expect.poll(() => historicalReply.locator('iframe').evaluate(element =>
    Math.abs(element.clientHeight - element.closest('.message-scroll').clientHeight))).toBeLessThanOrEqual(1)
  await more.click()
  await expect.poll(overflow).toBe(0)
  await expect(deepIndicator).toHaveCount(0)
  await historicalReply.screenshot({ path: testInfo.outputPath(`deep-history-${width}.png`), animations: 'disabled' })
  if (width < 1024) {
    includeSubmission = true
    await composer.fill('@deep Start a slow request')
    await send()
    const stop = page.getByRole('button', { name: 'Stop this execution' })
    await expect(stop).toBeVisible()
    await composer.fill('Use the updated request instead')
    await send()
    await expect(page.getByRole('region', { name: 'Message history' }).getByText('Execution interrupted', { exact: true })).toBeVisible()
    await expect(page.locator('.execution-trace--error')).toHaveCount(0)
    await expect(stop).toHaveCount(1)
    // Completion can arrive without a personal_message notification.
    submission.state = 'completed'
    submission.response_message_id = 'final-replacement'
    messages.push({ ...messages.find(item => item.id === 'final-deep'), id: 'final-replacement',
      external_id: 'final-replacement', text: 'Updated direct answer.', created_at: new Date().toISOString(),
      deep_submission_id: submission.id })
    await socket('chat.deep', { room_id: room.id })
    const final = page.locator('[data-message-id="final-replacement"]')
    await expect(final.getByText('Updated direct answer.', { exact: true })).toBeVisible()
    await expect(final.getByText('Deep', { exact: true })).toBeVisible()
    await page.screenshot({ path: testInfo.outputPath('deep-replacement.png'), animations: 'disabled' })
    await socket('chat.personal_message', { room_id: room.id, is_new: true })
    await expect(page.getByText('Updated direct answer.', { exact: true })).toHaveCount(1)
  }
})
}

test('Deep sends multiline text with an attachment through the browser unchanged', async ({ page }) => {
  const literal = '  @topic   Run the sample.\n    Keep indentation.  '
  let posted
  await jsonRoute(page, '**/api/chat/emojis/frequent', { items: [] })
  await page.route('**/api/chat/rooms/room-deep/attachments', async route => {
    const request = route.request()
    const form = await new Request(request.url(), {
      method: 'POST', headers: { 'content-type': request.headers()['content-type'] }, body: request.postDataBuffer(),
    }).formData()
    const encoded = form.get('composer_text')
    posted = encoded === null ? form.get('text') : JSON.parse(encoded)
    expect(form.get('files').name).toBe('sample.txt')
    expect(form.get('expected_deep')).toBe('true')
    return route.fulfill({ status: 201, json: {} })
  })
  await mount(page, 'app/chat/components/Composer.vue', { props: { roomId: 'room-deep', sending: false } })
  await page.evaluate(async text => {
    const { chatService } = await import('/app/chat/services/chatService.ts')
    await chatService.upload('room-deep', [new File(['Synthetic attachment.'], 'sample.txt')], text,
      null, null, 'client-a', null, false, null, 'en', null, null, [], undefined, null, 'composer_with_topic', true)
  }, literal)
  expect(posted).toBe(literal)
})

test('Deep failures explain the cause without offering empty Details', async ({ page }, testInfo) => {
  await jsonRoute(page, '**/api/chat/rooms/room/speech/status*', { available_agent_ids: [] })
  await page.route('**/api/chat/agents/7/avatar', route => route.fulfill({ status: 404 }))
  const input = {
    id: 'input-1', external_id: 'input-1', room_id: 'room', direction: 'inbound',
    text: 'Synthetic request', created_at: '2026-11-20T11:00:00Z', is_mine: true, files: [],
  }
  const failure = {
    id: 'deep-failure', session_id: 'deep-session', message_id: input.id,
    response_message_id: null, state: 'failed', sequence: 1, stop_requested: false,
    has_activity: false, approvals: [], failure: { code: 'http', http_status: 422 },
  }
  const props = { roomId: 'room', agentId: 7, agentName: 'Alice', messages: [input], activity: [], liveRound: null }
  const open = () => mount(page, 'app/chat/components/MessageTimeline.vue', {
    locale: 'fr', props: { ...props, deepSubmissions: [failure] },
  })
  await open()
  const details = page.getByRole('button', { name: 'Détails', exact: true })
  const reason = page.getByText('Le harnais a reçu une erreur HTTP 422.', { exact: true })
  await expect(reason).toBeVisible()
  await expect(page.getByText('Détails', { exact: true })).toBeVisible()
  await expect(page.getByText('Deep', { exact: true })).toBeVisible()
  await expect(details).toHaveCount(0)
  await open()
  await expect(reason).toBeVisible()
  const showFailure = code => page.evaluate(submission => window.testApp.setProps({ deepSubmissions: [submission] }),
    { ...failure, failure: { code, http_status: null } })
  await showFailure('provider')
  await expect(page.getByText(/L’appel au fournisseur du modèle a échoué/)).toBeVisible()
  // An open tab can receive a new server code before its catalog is refreshed.
  await showFailure('future_failure')
  await expect(page.getByText(/Le harnais a signalé une erreur/)).toBeVisible()
  await showFailure('tool_schema')
  await expect(page.getByText(/schéma des paramètres/)).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('deep-tool-schema.png') })
  await page.evaluate(submission => window.testApp.setProps({ deepSubmissions: [submission] }),
    { ...failure, state: 'interrupted', failure: null, stop_requested: false })
  await expect(page.locator('.execution-trace--error').getByText('Exécution interrompue')).toBeVisible()
})
