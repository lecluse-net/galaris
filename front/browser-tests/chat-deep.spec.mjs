import { test, expect, jsonRoute, mount } from './fixtures.mjs'

test.use({ permissions: ['microphone'], launchOptions: { args: ['--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream'] } })

for (const { width, editorPanel } of [{ width: 1280 }, { width: 390 }, { width: 1280, editorPanel: true }]) {
test(`Deep follows and restores the direct stream in ${editorPanel ? 'the editor panel' : `Chat at ${width}px`}`, async ({ page }, testInfo) => {
  await page.setViewportSize({ width, height: 844 })
  const room = { id: 'room-deep', label: 'Synthetic Deep conversation', kind: 'direct',
    agent_id: 7, agent_name: 'Alice', agent_active: false, source: null, writable: true,
    members: [], muted: false, archived: false, unread_count: 0, conversation_type: 'text' }
  const branch = { ...room, id: 'room-branch', label: 'Synthetic Deep branch' }
  const exerciseBranching = !editorPanel && width >= 1024
  const messages = []
  const postedBodies = []
  const streamReads = []
  const fragments = [
    { sequence: 1, kind: 'text', payload: { content: 'Synthetic ' } },
    { sequence: 2, kind: 'activity', payload: {
      activity_ref: 'agent:review', tool_name: 'Review', activity_state: 'running', content: 'Inspect sample checkout',
    } },
    { sequence: 3, kind: 'activity', payload: {
      activity_ref: 'command:test', parent_activity_ref: 'agent:review', tool_name: 'make tests', activity_state: 'completed',
      content: 'Synthetic tests passed',
    } },
    { sequence: 4, kind: 'text', payload: { content: 'response.' } },
  ]
  let enabled = false
  let staleMode = null
  let submission = null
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
    ['**/api/chat/rooms/room-branch', branch],
    ['**/api/chat/rooms/room-branch/deep', { enabled: true, submissions: [] }],
    ['**/api/chat/rooms/room-branch/messages?*', { items: [], total: 0, page: 1 }],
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
    return route.fulfill({ json: { enabled: staleMode ?? enabled, submissions: includeSubmission && submission ? [submission] : [] } })
  })
  await page.route('**/api/chat/rooms/room-deep/deep/submission-one/fork', route => {
    expect(route.request().method()).toBe('POST')
    return route.fulfill({ status: 201, json: branch })
  })
  await page.route('**/api/chat/rooms/room-deep/deep/*/events?*', route => {
    const after = Number(new URL(route.request().url()).searchParams.get('after'))
    streamReads.push(after)
    return route.fulfill({ json: fragments.filter(event => event.sequence > after && event.sequence <= submission.sequence) })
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
      submission = { id: 'submission-one', session_id: 'session-one', message_id: message.id,
        response_message_id: null, state: 'running', sequence: 0, stop_requested: false,
        has_activity: false, approvals: [], can_steer: exerciseBranching }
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
      privileges: ['CHAT_SEND', 'TOPIC_ACCESS', ...(exerciseBranching ? ['CHAT_MANAGE'] : [])],
      shell: true, dark: width < 1024, connected: exerciseBranching,
    })
    if (width < 1024) {
      const backdrop = page.locator('.q-drawer__backdrop')
      await expect(backdrop).toBeVisible()
      await backdrop.click({ position: { x: width - 15, y: 120 } })
      await expect(backdrop).toBeHidden()
    }
  }
  const socket = (name, data) => page.evaluate(({ name, data }) => window.testApp.emitSocket(name, { data }), { name, data })
  if (exerciseBranching) {
    await page.clock.install()
    await jsonRoute(page, '**/api/auth/me', { id: 1, email: 'test@example.invalid', display_name: 'Test User', language: 'en' })
    enabled = true
  }
  await open()
  if (exerciseBranching) {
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
  if (exerciseBranching) {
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
  expect(postedBodies.at(-1).text).toBe(literal)
  expect(postedBodies.at(-1).expected_deep).toBe(!editorPanel)
  expect(postedBodies.at(-1).text_format).toBe(editorPanel ? 'composer' : 'composer_with_topic')
  expect(postedBodies.at(-1).work_requested ?? false).toBe(false)
  const reply = page.locator('.message-row').filter({ has: page.getByText('Details', { exact: true }) })
  const details = reply.getByRole('button', { name: 'Details', exact: true })
  await expect(reply.getByRole('button', { name: 'Stop this execution' })).toBeVisible()
  await expect(reply.getByText('Deep', { exact: true })).toBeVisible()
  await expect(details).toHaveCount(0)
  submission.sequence = 1
  // Recover a missed stream notification while an execution is running.
  if (exerciseBranching) await page.clock.runFor(5500)
  else await socket('chat.deep', { room_id: room.id })
  await expect(reply.getByText('Synthetic', { exact: true })).toBeVisible()
  await expect(reply.getByRole('img', { name: 'Alice' })).toHaveJSProperty('naturalWidth', 32)
  await expect(reply.getByRole('button', { name: 'Stop this execution' })).toBeVisible()
  await expect(details).toHaveCount(0)
  if (exerciseBranching) {
    await composer.fill('Change the synthetic direction')
    await page.getByRole('button', { name: 'Show @ commands' }).click()
    await page.getByText('@steer', { exact: true }).click()
    await expect(composer).toHaveValue('@steer Change the synthetic direction')
    await composer.fill('')
  }
  await reply.screenshot({ path: testInfo.outputPath(`deep-stream-${width}.png`), animations: 'disabled' })

  submission.sequence = fragments.length
  submission.has_activity = true
  await socket('chat.deep', { room_id: room.id })
  await expect(reply.getByText('Synthetic response.', { exact: true })).toBeVisible()
  await expect(details).toHaveAttribute('aria-expanded', 'false')
  await details.click()
  await reply.getByText('Review', { exact: true }).last().click()
  await reply.getByText('make tests', { exact: true }).click()
  await expect(reply.getByText('Synthetic tests passed', { exact: true })).toBeVisible()

  await open()
  await expect(header.getByText('Deep', { exact: true })).toBeVisible()
  await expect(page.getByText('Synthetic response.', { exact: true })).toHaveCount(1)
  expect(streamReads.filter(after => after === 0).length).toBeGreaterThanOrEqual(2)

  // A Messenger response may be visible before the updated submission status.
  messages.push({ id: 'final-deep', external_id: 'final-deep', room_id: room.id,
    direction: 'outbound', text: 'Synthetic response.', created_at: new Date().toISOString(),
    sender: { display_name: 'Alice', agent_id: 7, is_ai: true }, deep_submission_id: submission.id,
    deep_can_fork: exerciseBranching, files: [], is_mine: false, status: 'accepted' })
  await socket('chat.personal_message', { room_id: room.id, is_new: true })
  await expect(reply).toHaveAttribute('data-message-id', 'final-deep')
  await expect(page.getByText('Synthetic response.', { exact: true })).toHaveCount(1)
  submission.state = 'completed'
  submission.response_message_id = 'final-deep'
  submission.can_steer = false
  submission.can_fork = exerciseBranching
  await socket('chat.deep', { room_id: room.id })
  await expect(reply.getByRole('button', { name: 'Stop this execution' })).toHaveCount(0)

  const readsBeforeReopen = streamReads.length
  await open()
  await expect(details).toHaveAttribute('aria-expanded', 'false')
  expect(streamReads).toHaveLength(readsBeforeReopen)
  await details.click()
  await reply.getByText('Review', { exact: true }).last().click()
  await reply.getByText('make tests', { exact: true }).click()
  await expect(reply.getByText('Synthetic tests passed', { exact: true })).toBeVisible()

  await composer.fill('@deep')
  await send()
  await expect(deepIndicator).toHaveCount(0)
  await expect(reply.getByText('Deep', { exact: true })).toBeVisible()

  includeSubmission = false
  await open()
  const historicalReply = page.locator('[data-message-id="final-deep"]')
  await expect(historicalReply.getByText('Synthetic response.', { exact: true })).toBeVisible()
  await expect(historicalReply.getByText('Deep', { exact: true })).toBeVisible()
  await expect(deepIndicator).toHaveCount(0)
  await historicalReply.screenshot({ path: testInfo.outputPath(`deep-history-${width}.png`), animations: 'disabled' })
  if (exerciseBranching) {
    await historicalReply.getByRole('button', { name: 'Branch from this response' }).click()
    await expect(page).toHaveURL(/[?&]room=room-branch(?:&|$)/)
    await expect(header.getByText(branch.label)).toBeVisible()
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

test('Deep failures explain the cause without offering empty Details', async ({ page }) => {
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
})
