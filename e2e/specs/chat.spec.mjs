import { test, expect, chatRounds } from '../progressive-chat.mjs'
import { collectPageErrors } from '../page-errors.mjs'
import { fixtureClient, loginAccount, loginViaPage } from '../account.mjs'
import { notificationPrompt } from '../notification-prompt.mjs'

const joinedRooms = new WeakMap()
const socketEvents = new WeakMap()
const embeddedWorkHarnessModes = ['internal', 'claude_embedded']
test.beforeEach(async ({ page }) => {
  await page.addLocatorHandler(notificationPrompt(page), prompt => prompt.getByRole('button', { name: /^(Plus tard|Later)$/, exact: true }).click())
  const events = []
  socketEvents.set(page, events)
  page.on('websocket', socket => {
    const rooms = new Set()
    joinedRooms.set(page, rooms)
    events.push('websocket opened')
    socket.on('framesent', ({ payload }) => {
      const frame = String(payload)
      if (!frame.startsWith('42[')) return
      const [event, data] = JSON.parse(frame.slice(2))
      if (event !== 'room.join' && event !== 'room.leave') return
      events.push(frame)
      const id = data.room.replace(/^ChatRoom:/, '')
      if (event === 'room.join') rooms.add(id)
      else rooms.delete(id)
    })
    socket.on('framereceived', ({ payload }) => {
      const frame = String(payload)
      if (frame.startsWith('40') || frame.startsWith('44')) events.push(frame)
    })
    socket.on('close', () => events.push('websocket closed'))
  })
})

test.afterEach(async ({ page }, info) => {
  if (info.status === info.expectedStatus) return
  const room = new URL(page.url()).searchParams.get('room')
  const diagnostics = {
    socketEvents: socketEvents.get(page),
    rounds: room ? await chatRounds(room) : [],
    subscription: [...(joinedRooms.get(page) ?? [])],
  }
  await info.attach('runtime-state', { body: JSON.stringify(diagnostics, null, 2), contentType: 'application/json' })
  console.error('Runtime state on failure:', JSON.stringify(diagnostics))
})


async function openChat(page, fixture, errors) {
  await loginViaPage(page, fixture)
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  await errors?.settle()
  const restoredSession = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
  await page.goto(`/chat?room=${fixture.rooms[0]}`)
  const session = await restoredSession
  expect(session.status()).toBe(200)
  const { access_token: token } = await session.json()
  await expect(page.locator('.room-id-copy')).toHaveAttribute('title', fixture.rooms[0])
  await expect(page.locator('.conversation-empty-state')).toBeVisible()
  await expect(page.locator('.composer-fields textarea')).toBeVisible()
  await expect.poll(() => joinedRooms.get(page)?.has(fixture.rooms[0])).toBe(true)
  return { ...fixture, token }
}

async function readConversationCalls(request, headers, round) {
  const journal = await request.get('/api/llm-calls', { headers, params: { conversation_round_id: round } })
  expect(journal.ok(), await journal.text()).toBeTruthy()
  return (await journal.json()).filter(call => call.purpose === 'conversation.text')
}

async function send(page, text = 'Vérifie le scénario de streaming') {
  const input = page.locator('.composer-fields textarea')
  await input.fill(text)
  await expect(input).toHaveValue(text)
  expect(await page.evaluate(() => window.isSecureContext)).toBe(true)
  const submitted = performance.now()
  await input.press('Enter')
  // Admission can recover from a concurrent room lock through the real
  // scheduler; its recovery cadence is shortened by the isolated E2E root.
  await expect(page.locator('.message-timeline')).toContainText('Réponse progressive', { timeout: 40_000 })
  await expect(page.locator('.message-timeline')).not.toContainText('terminée.')
  return { submit_to_visible_ms: performance.now() - submitted }
}


async function final(page) {
  const response = page.locator('.message-row').filter({ hasText: 'Réponse progressive terminée.' })
  await expect(response).toHaveCount(1)
  await expect(response).toHaveAttribute('data-message-id', /.+/)
}

for (const mixed of [false, true]) test(`internal image attachments ${mixed ? 'with a local upload ' : ''}retain their canonical URI and cards after sending and reload`, async ({ page, request, progressiveChat }, testInfo) => {
  const errors = collectPageErrors(page)
  const fixture = await openChat(page, await progressiveChat.seed(), errors)
  const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR4nGP8/x8AAwMCAHwG0LwAAAAASUVORK5CYII=', 'base64')
  const headers = { Authorization: `Bearer ${fixture.token}` }
  const upload = await request.post(`/api/file-share/files?agent_id=${fixture.agent_id}`, {
    headers, multipart: { upload: { name: 'Synthetic attachment.png', mimeType: 'image/png', buffer: png } },
  })
  expect(upload.ok(), await upload.text()).toBeTruthy()
  const resource = await upload.json()
  expect(resource.uri).toMatch(/^file:\/\//)
  let releaseThumbnail
  if (!mixed) await page.route('**/api/file-share/browser/thumbnail?*', async route => {
    const response = await route.fetch()
    await new Promise(resolve => { releaseThumbnail = resolve })
    await route.fulfill({ response })
  })
  await page.getByRole('button', { name: /^(Ajouter une PJ interne|Add an internal attachment)$/ }).click()
  await page.locator('.file-scheme-uri').filter({ hasText: /^file:\/\/$/ }).click()
  const tile = page.getByRole('button', { name: /^(Select|Sélectionner) Synthetic attachment.png$/ })
  if (!mixed) {
    await expect.poll(() => Boolean(releaseThumbnail)).toBe(true)
    const box = await tile.boundingBox()
    expect(box).not.toBeNull()
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2)
    await page.mouse.down()
    releaseThumbnail()
    await expect.poll(() => tile.locator('img').evaluate(image => image.naturalWidth)).toBeGreaterThan(0)
    await page.mouse.up()
  } else await tile.click()
  await expect(tile).toHaveAttribute('aria-pressed', 'true')
  await page.getByRole('dialog').getByRole('button', { name: /^(Select|Sélectionner)$/ }).click()
  if (mixed) {
    await page.locator('input[type=file]').setInputFiles({
      name: 'Synthetic local image.png', mimeType: 'image/png', buffer: png,
    })
  }
  const input = page.locator('.composer-fields textarea')
  await expect(input).toHaveValue('')
  await expect(page.getByRole('button', { name: /^(Delete|Supprimer) Synthetic attachment\.png$/ })).toBeVisible()
  const publication = page.waitForResponse(response => response.request().method() === 'POST'
    && [`/api/chat/rooms/${fixture.rooms[0]}/messages`, `/api/chat/rooms/${fixture.rooms[0]}/attachments`]
      .includes(new URL(response.url()).pathname))
  await input.press('Enter')
  const response = await publication
  expect(response.ok(), await response.text()).toBeTruthy()
  const message = await response.json()
  expect(message.text).toBe('')
  expect(message.resource_uris).toEqual([resource.uri])
  expect(message.files.map(file => file.name)).toEqual(mixed ? ['Synthetic local image.png'] : [])
  const row = page.locator(`[data-message-id="${message.id}"]`)
  const image = row.getByRole('img', { name: 'Synthetic attachment.png', exact: true })
  await expect(image).toBeVisible()
  await expect(image).toHaveJSProperty('naturalWidth', 1)
  const localImage = row.getByRole('img', { name: 'Synthetic local image.png', exact: true })
  if (mixed) {
    await expect(localImage).toBeVisible()
    await expect(localImage).toHaveJSProperty('naturalWidth', 1)
  }
  progressiveChat.release()
  await final(page)
  await errors.settle()
  await page.reload()
  await expect(image).toBeVisible()
  await expect(image).toHaveJSProperty('naturalWidth', 1)
  if (mixed) {
    await expect(localImage).toBeVisible()
    await expect(localImage).toHaveJSProperty('naturalWidth', 1)
  }
  await page.screenshot({ path: testInfo.outputPath('internal-image-attachment.png') })
  await errors.settle()
  expect(errors()).toEqual([])
})

test('an internal work attachment opens its usual modal after sending and reload', async ({ page, request, progressiveChat }, testInfo) => {
  const errors = collectPageErrors(page)
  const fixture = await openChat(page, await progressiveChat.seed(), errors)
  const headers = { Authorization: `Bearer ${fixture.token}`,
    'X-Editorial-Profile-Version': '1' }
  const created = await request.post('/api/work', { headers, data: {
    label: 'Synthetic attached work', objective: '<p>Full objective from the attached work</p>',
    agent_id: fixture.agent_id, paused: true,
  } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const work = await created.json()
  const sent = await request.post(`/api/chat/rooms/${fixture.rooms[0]}/messages`, { headers, data: {
    client_message_id: crypto.randomUUID(), text: '', resource_uris: [`galaris://work/${work.id}`],
  } })
  expect(sent.ok(), await sent.text()).toBeTruthy()
  const message = await sent.json()
  expect(message.resource_uris).toEqual([`galaris://work/${work.id}`])
  const preview = page.locator(`[data-message-id="${message.id}"] .resource-preview-main`)
  for (const reload of [false, true]) {
    if (reload) { await errors.settle(); await page.reload() }
    await preview.click()
    await expect(page.getByRole('dialog').locator('.work-detail')).toContainText('Full objective from the attached work')
    await page.screenshot({ path: testInfo.outputPath(`attached-work-${reload ? 'reopened' : 'sent'}.png`), animations: 'disabled' })
    await page.getByRole('dialog').getByRole('button', { name: /^(Close|Fermer)$/, exact: true }).click()
    await expect(page.getByRole('dialog')).toHaveCount(0)
  }
  progressiveChat.release()
  await final(page)
  await errors.settle()
  expect(errors()).toEqual([])
})

test('autosave outages never hold local text and file publication', async ({ page, request, progressiveChat }, testInfo) => {
  const errors = collectPageErrors(page)
  const fixture = await openChat(page, await progressiveChat.seed(), errors)
  let attempts = 0
  await page.route('**/api/chat/rooms/*/draft', route => {
    if (route.request().method() === 'GET') return route.continue()
    attempts += 1
    return route.fulfill({ status: 503, json: { detail: 'Synthetic autosave outage' } })
  })
  await page.route('**/api/chat/rooms/*/draft/files/*', route => {
    attempts += 1
    return route.fulfill({ status: 503, json: { detail: 'Synthetic autosave outage' } })
  })
  await page.locator('.composer-fields textarea').fill('Synthetic locally preserved message')
  await page.locator('.composer-shell input[type=file]').setInputFiles({
    name: 'local-draft.txt', mimeType: 'text/plain', buffer: Buffer.from('Synthetic local attachment bytes'),
  })
  await expect.poll(() => attempts).toBeGreaterThan(0)
  const receipt = page.waitForResponse(response => response.url().endsWith(`/api/chat/rooms/${fixture.rooms[0]}/attachments`)
    && response.request().method() === 'POST')
  await send(page, 'Synthetic locally preserved message')
  const published = await receipt
  expect(published.status(), await published.text()).toBe(201)
  const message = await published.json()
  expect(message.text).toBe('Synthetic locally preserved message')
  expect(message.files).toHaveLength(1)
  expect(message.files[0].name).toBe('local-draft.txt')
  const headers = { Authorization: `Bearer ${fixture.token}` }
  const bytes = await request.get(`/api/chat/rooms/${fixture.rooms[0]}/files/${message.files[0].id}`, { headers })
  expect((await bytes.body()).toString()).toBe('Synthetic local attachment bytes')
  await expect(page.locator('.composer-fields textarea')).toHaveValue('')
  await expect(page.locator('.conversation-error')).toHaveCount(0)
  progressiveChat.release()
  await final(page)
  await errors.settle()
  expect(errors()).toEqual([])
  await page.screenshot({ path: testInfo.outputPath('local-send-during-autosave-outage.png'), fullPage: true })
})

test('progress is visible before completion and survives durable handoff and reload', async ({ page, progressiveChat }, testInfo) => {
  const started = performance.now()
  await openChat(page, await progressiveChat.seedWithContext())
  const prepareMs = performance.now() - started
  const stream = page.waitForResponse(response => /\/activity\/[^/]+\/stream$/.test(new URL(response.url()).pathname))
  const timing = await send(page)
  expect((await stream).headers()['content-type']).toBe('application/x-ndjson')
  // Hold back periodic HTTP reconciliation. The open stream alone must
  // advance the same row while the provider still withholds its last frame.
  const polling = Promise.withResolvers()
  await page.route(/\/activity\?/, async route => {
    await polling.promise
    await route.continue()
  })
  try {
    progressiveChat.continueReply()
    await expect(page.locator('.message-timeline')).toContainText('Réponse progressive terminée')
    await expect(page.locator('.message-timeline')).not.toContainText('terminée.')
  } finally {
    polling.resolve()
    await page.unrouteAll({ behavior: 'wait' })
  }
  await page.evaluate(() => {
    window.handoffViolations = []
    const timeline = document.querySelector('.message-timeline')
    window.handoffObserver = new MutationObserver(() => {
      const count = [...timeline.querySelectorAll('.message-row')]
        .filter(row => row.textContent.includes('Réponse progressive')).length
      if (count !== 1) window.handoffViolations.push(count)
    })
    window.handoffObserver.observe(timeline, { childList: true, subtree: true, characterData: true })
  })
  const released = performance.now()
  progressiveChat.release()
  await final(page)
  const completionMs = performance.now() - released
  const resources = await page.evaluate(() => {
    const totals = {}
    for (const entry of performance.getEntriesByType('resource')) {
      const path = new URL(entry.name).pathname
      const kind = path.startsWith('/api/') ? 'api' : /\.(?:woff2?|ttf|otf)$/.test(path) ? 'fonts'
        : path.endsWith('.js') ? 'js' : path.endsWith('.css') ? 'css' : 'other'
      const group = totals[kind] ??= { requests: 0, transfer_bytes: 0, decoded_bytes: 0 }
      group.requests++
      group.transfer_bytes += entry.transferSize
      group.decoded_bytes += entry.decodedBodySize
    }
    return totals
  })
  await testInfo.attach('chat-journey-performance', { body: JSON.stringify({
    prepare_ms: prepareMs, ...timing, release_to_durable_message_ms: completionMs, resources,
    note: 'Local synthetic runtime; preparation includes login; resources cover the current chat navigation. Service worker blocked, provider completion released explicitly. Not a remote model latency measurement.',
  }), contentType: 'application/json' })
  expect(await page.evaluate(() => {
    window.handoffObserver.disconnect()
    return window.handoffViolations
  })).toEqual([])
  await page.reload()
  await final(page)
})

for (const mode of embeddedWorkHarnessModes) test(
  `human controls pause and resume, then stopping allows a new request (${mode})`, async ({ page, request, progressiveChat }) => {
    test.setTimeout(90_000)
    const fixture = await openChat(page, await progressiveChat.seed(mode))
    const [room, otherRoom] = fixture.rooms
    const headers = { Authorization: `Bearer ${fixture.token}` }
    const readRounds = () => chatRounds(room)
    const readCalls = id => readConversationCalls(request, headers, id)
    await send(page)
    const [{ id: roundId }] = await readRounds()
    const controlPath = `/api/chat/rooms/${room}/activity/${roundId}/control`
    const stop = (path, expected_attempt, authorization) => request.post(path, {
      headers: authorization, data: { action: 'stop', expected_attempt },
    })
    expect((await stop(controlPath, 1)).status()).toBe(401)
    expect((await stop(`/api/chat/rooms/${otherRoom}/activity/${roundId}/control`, 1, headers)).status()).toBe(404)
    expect((await stop(controlPath, 0, headers)).status()).toBe(409)

    await page.getByRole('button', { name: 'Mettre en pause', exact: true }).click()
    await expect(page.getByText('Réponse en pause', { exact: true })).toBeVisible()
    await expect.poll(async () => (await readCalls(roundId)).map(call => call.status)).toEqual(['cancelled'])
    await page.reload()
    await expect(page.getByText('Réponse en pause', { exact: true })).toBeVisible()
    await page.getByRole('button', { name: 'Reprendre la réponse', exact: true }).click()
    await expect.poll(async () => (await readCalls(roundId)).map(call => call.status).sort()).toEqual(['cancelled', 'running'])
    await expect(page.locator('.message-timeline')).toContainText('Réponse progressive')
    await page.getByRole('button', { name: 'Arrêter la réponse', exact: true }).click()
    await expect(page.locator('.message-bubble--live')).toHaveCount(0)
    await expect.poll(async () => (await readRounds()).find(round => round.id === roundId)?.status).toBe('CANCELLED')
    await expect.poll(async () => (await readCalls(roundId)).map(call => call.status)).toEqual(['cancelled', 'cancelled'])
    const cancelled = await readCalls(roundId)
    expect(new Set(cancelled.map(call => call.id)).size).toBe(2)
    expect(cancelled.every(call => call.correlation_ref == null)).toBe(true)
    await expect(page.locator('.message-row')).toHaveCount(1)
    await page.reload()
    await expect(page.locator('.composer-fields textarea')).toBeVisible()
    await expect(page.locator('.message-row')).toHaveCount(1)
    await expect(page.getByText('Réponse arrêtée', { exact: true })).toHaveCount(0)

    await send(page, 'Vérifie la nouvelle demande synthétique')
    progressiveChat.release(3)
    await final(page)
    await page.reload()
    await final(page)
    const rounds = await readRounds()
    expect(rounds.filter(round => round.status === 'CANCELLED')).toHaveLength(1)
    const successful = rounds.filter(round => round.status === 'SUCCEEDED')
    expect(successful).toHaveLength(1)
    const completed = await readCalls(successful[0].id)
    expect(completed).toHaveLength(1)
    expect(completed[0]).toMatchObject({ status: 'completed', conversation_round_id: successful[0].id,
      agent_run_id: successful[0].id, agent_id: fixture.agent_id, llm_id: fixture.model_id })
    expect(cancelled.map(call => call.id)).not.toContain(completed[0].id)
  })

test('revoking a shared skill withdraws the live draft and prevents delivery', async ({ page, request, progressiveChat }) => {
  const fixture = await openChat(page, await progressiveChat.seedWithContext())
  const room = fixture.rooms[0]
  const headers = { Authorization: 'Bearer ' + fixture.token }
  await send(page)
  const db = fixtureClient()
  await db.connect()
  try {
    await db.query(`INSERT INTO agent_skills(agent_id,skill_id,active)
      SELECT $1,id,false FROM skills WHERE owner_agent_id IS NULL AND deleted_at IS NULL
      ON CONFLICT(agent_id,skill_id) DO UPDATE SET active=false`, [fixture.agent_id])
  } finally {
    await db.end()
  }
  progressiveChat.continueReply()
  const activity = await request.get(`/api/chat/rooms/${room}/activity`, { headers })
  expect(activity.ok()).toBe(true)
  expect((await activity.json()).runtime.result.result).toBe('')
  await expect(page.locator('.message-timeline')).not.toContainText('Réponse progressive')
  progressiveChat.release()
  await expect.poll(async () => (await chatRounds(room))[0]?.status).toBe('ERROR_RESOLVED')
  const history = await request.get(`/api/chat/rooms/${room}/messages`, { headers })
  expect(history.ok()).toBe(true)
  expect(await history.text()).not.toContain('Réponse progressive')
})

test('a second tab opened during execution catches up without duplicate messages', async ({ page, context, progressiveChat }) => {
  const fixture = await openChat(page, await progressiveChat.seedWithContext())
  await send(page)
  const second = await context.newPage()
  await second.goto(`/chat?room=${fixture.rooms[0]}`)
  await expect(second.locator('.composer-fields textarea')).toBeVisible()
  await expect(second.locator('.message-timeline')).toContainText('Réponse progressive')
  await expect(second.locator('.message-timeline')).not.toContainText('terminée.')
  await second.reload()
  await expect(second.locator('.message-timeline')).toContainText('Réponse progressive')
  await expect(second.locator('.message-timeline')).not.toContainText('terminée.')
  progressiveChat.continueReply()
  await expect(second.locator('.message-timeline')).toContainText('Réponse progressive terminée')
  progressiveChat.release()
  await final(page)
  await final(second)
  await second.close()
})

test('mobile viewport preserves the response through reload', async ({ page, progressiveChat }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await openChat(page, await progressiveChat.seed())
  await send(page)
  progressiveChat.release()
  await final(page)
  await page.reload()
  await final(page)
})

function captureTemporaryReads(page) {
  const temporaryReads = []
  page.on('request', request => {
    const url = new URL(request.url())
    if ((url.searchParams.get('from_message_id') ?? '').startsWith('pending:')
      || decodeURIComponent(url.pathname).includes('/messages/pending:')) temporaryReads.push(url.pathname)
  })
  return temporaryReads
}

test('conversation admission runs a real durable Work and delivers its result once', async ({ page, progressiveChat }, testInfo) => {
  test.setTimeout(90_000)
  const errors = collectPageErrors(page)
  const fixture = await openChat(page, await progressiveChat.seedWithTool('work_run'), errors)
  const temporaryReads = captureTemporaryReads(page)
  await send(page, 'Prépare un travail de synthèse du rapport.')
  progressiveChat.release(4)
  const result = page.locator('.message-row').filter({ hasText: 'Résultat durable du travail.' })
  await expect(result).toHaveCount(1, { timeout: 40_000 })
  await expect(result).toHaveAttribute('data-message-id', /.+/)
  const { work_id: workId } = await progressiveChat.executedWork(fixture.agent_id)
  expect(workId).toBeTruthy()
  const response = page.locator('.message-row').filter({ hasText: 'Réponse progressive terminée.' })
  const inspectReceipt = async (container) => {
    await expect(container.getByRole('cell', { name: 'Synthetic browser Work', exact: true })).toBeVisible()
    const output = container.getByRole('region', { name: 'Contenu retourné', exact: true })
    await expect(output).toContainText('CREATE_NEW')
    await expect(output).toContainText('galaris://work/' + workId)
  }
  for (const stage of ['delivered', 'reopened']) {
    if (stage === 'reopened') await page.reload()
    await expect(result).toHaveCount(1)
    await expect(response).toHaveCount(1)
    const summary = response.locator('.trace-summary')
    await expect(summary.getByText('work_run', { exact: true })).toBeVisible()
    await summary.press('Enter')
    const steps = response.locator('.timeline-item')
    const tool = steps.filter({ has: page.getByRole('button', { name: /work_run/ }) })
    await expect(tool).toHaveCount(1)
    const header = tool.getByRole('button', { name: /work_run/ })
    if (await header.getAttribute('aria-expanded') === 'false') await header.press('Enter')
    await inspectReceipt(tool)
    await expect(steps.filter({ hasText: 'Réponse progressive terminée.' })).toHaveCount(1)
    await response.getByRole('tab', { name: /Appels LLM/i }).click()
    const physical = response.locator('.llm-call-work-detail')
    await expect(physical).toHaveCount(2)
    await physical.first().locator('.q-expansion-item__toggle-icon').click()
    await inspectReceipt(physical.first())
    await page.screenshot({ animations: 'disabled', path: testInfo.outputPath('chat-tool-' + stage + '.png') })
    await summary.click()
  }
  const work = page.locator('.agent-work-row').filter({ hasText: 'Synthetic browser Work' })
  await work.getByRole('button', { name: 'Détails', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByRole('tab', { name: /Appels LLM/i }).click()
  const workCalls = dialog.locator('.llm-call-work-detail')
  await expect(workCalls).toHaveCount(2)
  const decision = workCalls.filter({ hasText: 'Agent · Dispatcher' })
  await expect(decision).toHaveCount(1)
  await expect(workCalls.filter({ hasText: 'Travail · Exécution' })).toHaveCount(1)
  await decision.locator('.q-expansion-item__toggle-icon').click()
  await decision.getByRole('tab', { name: 'Réponse', exact: true }).click()
  const decisionOutput = decision.getByRole('textbox', { name: 'JSON', exact: true })
  await expect(decisionOutput).toBeVisible()
  await expect(decisionOutput).toHaveValue(/"response".*direct/)
  const recorded = JSON.parse(await decisionOutput.inputValue())
  expect(JSON.parse(recorded.response)).toMatchObject({ route: 'EXEC', organization: 'direct' })
  await page.screenshot({ animations: 'disabled', path: testInfo.outputPath('work-dispatch.png') })
  await errors.settle()
  expect(errors()).toEqual([])
  expect(temporaryReads).toEqual([])
})

for (const [option, allow, always] of [
  ['Toujours interdire', false, true], ['Autoriser une fois', true, false],
  ['Toujours autoriser', true, true], ['Refuser une fois', false, false],
]) {
  test(`image approval stays in the source Chat and resumes after ${option}`, async ({ page, progressiveChat }, testInfo) => {
    test.setTimeout(90_000)
    const errors = collectPageErrors(page)
    const png = allow ? await page.evaluate(() => {
      const canvas = document.createElement('canvas')
      canvas.width = canvas.height = 1024
      const context = canvas.getContext('2d')
      context.fillStyle = 'green'
      context.fillRect(0, 0, canvas.width, canvas.height)
      return canvas.toDataURL('image/png').split(',')[1]
    }) : undefined
    const fixture = await openChat(page,
      await progressiveChat.seedWithTool('work_run', { image: { allow, always, png } }), errors)
    await send(page, 'Prépare une illustration verte.')
    progressiveChat.release(5)
    const approval = page.getByRole('region', { name: 'Demande d’autorisation' })
    const decision = approval.getByRole('button', { name: option, exact: true })
    const checkPrompt = async () => {
      await expect(approval).toContainText('image_generate', { timeout: 40_000 })
      await expect(approval).toContainText('A green tile.')
      await expect(page.locator('.room-id-copy')).toHaveAttribute('title', fixture.rooms[0])
      for (const name of ['Autoriser une fois', 'Refuser une fois', 'Toujours autoriser', 'Toujours interdire']) {
        const button = approval.getByRole('button', { name, exact: true })
        await expect(button).toBeVisible()
        await expect(button).toBeEnabled()
      }
    }
    await checkPrompt()
    const activity = page.locator('.agent-work-row').filter({ hasText: 'Synthetic browser Work' }).getByRole('status')
    await expect(activity).toContainText('Autorisation attendue')
    if (allow && !always) {
      await page.clock.install()
      await page.clock.setSystemTime(new Date(Date.now() + 420_000))
      await page.clock.fastForward(1_000)
      await expect(activity).toContainText('En attente')
      await expect(page.getByRole('alert').filter({ hasText: 'Aucune activité reçue' })).toHaveCount(0)
      await page.screenshot({ animations: 'disabled', path: testInfo.outputPath('approval-wait.png') })
      await page.clock.setSystemTime(new Date())
    }
    await errors.settle()
    await page.setViewportSize({ width: 390, height: 844 })
    await page.reload()
    await checkPrompt()
    const backdrop = page.locator('.q-drawer__backdrop')
    if (await backdrop.isVisible()) await backdrop.click({ position: { x: 380, y: 150 } })
    await decision.click({ trial: true })
    await decision.focus()
    await page.screenshot({ animations: 'disabled', path: testInfo.outputPath('image-approval.png') })
    if (allow && always) {
      // Reproduce a worker inspecting the same proposal while the user
      // confirms. It must still be able to read the agent and its manager.
      const worker = fixtureClient()
      await worker.connect()
      try {
        await worker.query('BEGIN')
        const work = await worker.query('SELECT id FROM work WHERE agent_id=$1 FOR NO KEY UPDATE', [fixture.agent_id])
        expect(work.rowCount).toBe(1)
        await decision.press('Enter')
        await expect(decision).toBeDisabled()
        await expect.poll(async () => (await worker.query(`
          SELECT EXISTS (SELECT FROM pg_locks WHERE relation='messenger_interactions'::regclass
            AND pg_backend_pid()=ANY(pg_blocking_pids(pid))) AS waiting`)).rows[0].waiting).toBe(true)
        const owner = await worker.query(`SELECT a.user_id FROM agents a JOIN users u ON u.id=a.user_id
          WHERE a.id=$1 FOR SHARE OF a,u SKIP LOCKED`, [fixture.agent_id])
        expect(owner.rowCount).toBe(1)
      } finally {
        await worker.query('ROLLBACK')
        await worker.end()
      }
    } else {
      await decision.press('Enter')
      await expect(decision).toBeDisabled()
    }
    await expect(page.locator('.message-row').filter({ hasText: allow ? 'Illustration enregistrée.' : 'Génération refusée.' })).toHaveCount(1, { timeout: 40_000 })
    await errors.settle()
    await page.reload()
    await expect(decision).toHaveAttribute('aria-pressed', 'true')
    await expect(decision).toBeDisabled()
    await expect(approval.getByRole('button')).toHaveCount(1)
    expect(await progressiveChat.executedWork(fixture.agent_id)).toMatchObject({ status: 'SUCCESS', calls: 2 })
    await errors.settle()
    expect(errors()).toEqual([])
  })
}

test('an image approval cannot authorize a different change to the live Work catalogue', async ({ page, progressiveChat }) => {
  test.setTimeout(75_000)
  const errors = collectPageErrors(page)
  const fixture = await openChat(page, await progressiveChat.seedWithTool('work_run', {
    image: { allow: true, always: true, revokeRead: true },
  }), errors)
  await send(page, 'Crée une illustration pour le rapport.')
  progressiveChat.release(4)
  const approval = page.getByRole('region', { name: 'Demande d’autorisation' })
  await expect(approval).toContainText('image_generate', { timeout: 40_000 })
  await progressiveChat.revokeWorkRead(fixture.agent_id)
  const allow = approval.getByRole('button', { name: 'Toujours autoriser', exact: true })
  await allow.click()
  await expect(allow).toHaveAttribute('aria-pressed', 'true')
  await expect.poll(() => progressiveChat.executedWork(fixture.agent_id), { timeout: 25_000 })
    .toMatchObject({ status: 'ERROR', calls: 1 })
  await errors.settle()
  expect(errors()).toEqual([])
})

test('ordinary replies resume the same Work through successive questions after reload', async ({ page, progressiveChat }, testInfo) => {
  test.setTimeout(90_000)
  const errors = collectPageErrors(page)
  const clarify = [
    { question: 'Quelle période du rapport faut-il couvrir ?', answer: 'Le deuxième trimestre.' },
    { question: 'Quel service doit figurer dans la synthèse ?', answer: 'Le service des archives.' },
  ]
  const fixture = await openChat(page, await progressiveChat.seedWithTool('work_run', { clarify }), errors)
  const room = '/api/chat/rooms/' + fixture.rooms[0]
  const input = page.locator('.composer-fields textarea')
  const rows = page.locator('.message-row')
  await send(page, 'Prépare un travail de synthèse du rapport.')
  progressiveChat.release(6)
  for (const [index, { question, answer }] of clarify.entries()) {
    const prompt = rows.filter({ hasText: question })
    await expect(prompt).toHaveCount(1, { timeout: 30_000 })
    if (index === 1) {
      const saved = page.waitForResponse(response => response.url().endsWith(room + '/draft')
        && response.request().method() === 'PUT' && response.request().postDataJSON().content?.text === answer)
      await input.fill(answer)
      expect((await saved).ok()).toBeTruthy()
      await page.reload()
      await expect(prompt).toHaveCount(1)
      await expect(input).toHaveValue(answer)
    } else await input.fill(answer)
    const posted = page.waitForResponse(response => response.url().endsWith(room + '/messages')
      && response.request().method() === 'POST')
    await input.press('Enter')
    const response = await posted
    expect(response.status(), await response.text()).toBe(201)
    expect(response.request().postDataJSON().reply_to_message_id).toBeNull()
    await expect(input).toHaveValue('')
    await expect(rows.filter({ hasText: answer })).toHaveCount(1)
  }
  const result = rows.filter({ hasText: 'Résultat durable du travail.' })
  await expect(result).toHaveCount(1, { timeout: 30_000 })
  expect(await progressiveChat.executedWork(fixture.agent_id)).toMatchObject({
    work_id: progressiveChat.submittedWork, status: 'SUCCESS', calls: 1,
  })
  await page.reload()
  await expect(result).toHaveCount(1)
  await expect(input).toHaveValue('')
  await page.screenshot({ animations: 'disabled', path: testInfo.outputPath('resumed-work.png') })
  await errors.settle()
  expect(errors()).toEqual([])
})

test('a silent Claude Agent step warns without offering a local interruption and finishes once', async ({ page, progressiveChat }) => {
  test.setTimeout(90_000)
  const fixture = await openChat(page, await progressiveChat.seedWithTool('work_run', { recover: true }))
  await send(page)
  progressiveChat.release(5)
  const state = () => progressiveChat.executedWork(fixture.agent_id)
  await expect.poll(async () => (await state()).calls, { timeout: 40_000 }).toBe(1)
  const initial = await state()
  const workId = initial.work_id
  await expect(page.locator('.agent-work-row').filter({ hasText: 'Synthetic recovery step' })).toContainText('En cours')
  await page.clock.install()
  await page.clock.setSystemTime(new Date(Date.now() + 130_000))
  await page.clock.fastForward(1_000)
  const warning = page.getByRole('alert').filter({ hasText: /Aucune activité reçue|No activity received/ })
  await expect(warning).toBeVisible()
  await page.screenshot({ path: '/artifacts/call-recovery-warning.png' })
  await expect(warning.getByRole('button', { name: /Interrompre l’appel et reprendre|Interrupt call and resume/ })).toHaveCount(0)
  progressiveChat.finishWork()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect.poll(async () => {
    const current = await state()
    return current.status === 'SUCCESS' ? 'SUCCESS' : current
  }, { timeout: 35_000 }).toBe('SUCCESS')
  await expect(warning).toHaveCount(0)
  expect(await state()).toMatchObject({ calls: 1, work_id: workId,
    status: 'SUCCESS', attempts: initial.attempts, cancel_requested: false })
  await page.reload()
  // The child finishes before the parent posts its result. That last
  // transition collapses the parent row above the button we want to use.
  await expect(page.locator('.message-timeline')).toContainText('Synthetic delayed response completed.')
  const row = page.locator('.agent-work-row').filter({ hasText: 'Synthetic recovery step' })
  await row.locator('.agent-work-expansion-toggle').click()
  await expect(row).toContainText('Terminée')
  await row.getByRole('button', { name: 'Détails' }).click()
  await expect(page.getByRole('dialog')).toContainText('Synthetic delayed response completed.')
  await expect(page.locator('.message-timeline')).toContainText('Synthetic delayed response completed.')
  await page.screenshot({ path: '/artifacts/call-recovery-completed.png' })
})

test('tool progress and final text survive persistence', async ({ page, request, progressiveChat }) => {
  const fixture = await openChat(page, await progressiveChat.seedWithTool('work_list'))
  const temporaryReads = captureTemporaryReads(page)
  await send(page, 'Vérifie le scénario de streaming document://00000000-0000-4000-8000-000000000399')
  progressiveChat.release(2)
  await expect(page.locator('.message-timeline')).toContainText('Réponse progressive terminée')
  await expect(page.locator('.message-timeline')).not.toContainText('terminée.')
  progressiveChat.continueReply()
  await final(page)
  await page.reload()
  await final(page)
  // The durable activity API must retain the tool, not just the final text.
  const response = await request.get(`/api/chat/rooms/${fixture.rooms[0]}/activity`, {
    headers: { Authorization: `Bearer ${fixture.token}` },
  })
  expect(response.ok(), await response.text()).toBe(true)
  expect(JSON.stringify(await response.json())).toContain('work_list')
  expect(temporaryReads).toEqual([])
})

test('Work tool details remain inspectable live, after reload and after completion', async ({ page, request, progressiveChat }, testInfo) => {
  test.setTimeout(120_000)
  const errors = collectPageErrors(page)
  const fixture = await openChat(page, await progressiveChat.seedWithTool('work_run', { inspect: true }), errors)
  await send(page)
  progressiveChat.release(5)
  await expect.poll(() => progressiveChat.receiptReady, { timeout: 40_000 }).toBe(true)
  const { work_id } = await progressiveChat.executedWork(fixture.agent_id)
  const headers = { Authorization: 'Bearer ' + fixture.token }
  const privateData = /synthetic-work-secret|00000000-0000-4000-8000-000000000398|Invalid Document request/
  const row = page.locator('.agent-work-row')
  const inspect = async stage => {
    // Historical checkpoints expose a redacted argument table. Native receipts
    // seal the entire payload, including ordinary arguments and raw errors.
    const response = stage === 'completed'
      ? await request.get('/api/work/' + work_id, { headers })
      : await request.post('/api/work/activity', { headers, data: { work_ids: [work_id] } })
    expect(response.ok()).toBe(true)
    const body = await response.text()
    expect(body).not.toMatch(privateData)
    expect(body).toContain('Tool call rejected.')
    await expect(row).toHaveCount(1, { timeout: 40_000 })
    await row.locator('.agent-work-status-dot').click()
    const dialog = page.getByRole('dialog')
    const tool = dialog.getByRole('button', { name: /file_read/ })
    await expect(tool, stage).toHaveCount(1)
    if (await tool.getAttribute('aria-expanded') !== 'true') await tool.click()
    const detail = dialog.locator('.timeline-item').filter({ has: page.getByRole('button', { name: /file_read/ }) })
    await expect(tool).toContainText('Échec')
    await expect(detail.getByRole('region', { name: 'Contenu retourné', exact: true })).toContainText('Tool call rejected.')
    await expect(dialog).not.toContainText(privateData)
  }
  try {
    await inspect('live')
    await errors.settle()
    await page.reload()
    await inspect('reloaded')
    progressiveChat.finishWork()
    await expect(page.getByRole('dialog')).toContainText('Résultat durable du travail.', { timeout: 40_000 })
    await page.reload()
    await inspect('completed')
    await page.screenshot({ path: testInfo.outputPath('work-tool-details.png') })
    const dialog = page.getByRole('dialog')
    await dialog.getByRole('tab', { name: /Appels LLM/i }).click()
    const execution = dialog.locator('.llm-call-work-detail').filter({ hasText: 'Travail · Exécution' })
    await expect(execution).toHaveCount(2)
    const rejected = execution.first()
    await rejected.locator('.q-expansion-item__toggle-icon').click()
    const failure = rejected.getByRole('button', { name: /file_read/ })
    await expect(failure).toBeVisible()
    if (await failure.getAttribute('aria-expanded') !== 'true') await failure.press('Enter')
    await expect(rejected.getByRole('region', { name: 'Contenu retourné', exact: true })).toContainText('Tool call rejected.')
    await expect(dialog).not.toContainText(privateData)
    const calls = await request.get('/api/llm-calls?work_id=' + work_id, { headers })
    expect(calls.ok()).toBe(true)
    const payload = await calls.json()
    const rejectedTools = payload.flatMap(call => call.tool_calls).filter(tool => tool?.name === 'file_read')
    expect(rejectedTools).toHaveLength(1)
    expect(JSON.stringify(payload)).not.toMatch(privateData)
  } finally {
    progressiveChat.finishWork()
  }
  expect(errors()).toEqual([])
})

for (const mode of embeddedWorkHarnessModes) {
  test(`reconnection catches up when completion happened offline (${mode})`, async ({ page, context, request, progressiveChat }) => {
    test.setTimeout(90_000)
    const errors = collectPageErrors(page)
    const fixture = await openChat(page, await progressiveChat.seed(mode), errors)
    const room = fixture.rooms[0]
    const headers = { Authorization: `Bearer ${fixture.token}` }
    let offline = false
    try {
      await send(page)
      await context.setOffline(true)
      offline = true
      progressiveChat.release()
      let round
      await expect.poll(async () => {
        round = (await chatRounds(room))[0]
        return round?.status
      }).toBe('SUCCEEDED')
      await context.setOffline(false)
      offline = false
      await final(page)
      await page.reload()
      await final(page)
      const response = await request.get(`/api/conversations/rounds/${round.id}`, { headers })
      expect(response.ok(), await response.text()).toBeTruthy()
      const detail = await response.json()
      expect(detail.execution_result.metadata.producer).toMatchObject({ level: 'agent_call', call_id: round.id })
      expect(detail.execution_result.metadata.dispatch_result.driver_code).toBe('internal')

      const journal = page.waitForResponse(response => {
        const url = new URL(response.url())
        return url.pathname === '/api/llm-calls' && url.searchParams.get('conversation_round_id') === round.id
      }, { timeout: 15_000 })
      const trace = page.locator('.execution-trace').filter({ has: page.getByRole('button', { name: 'Détails', exact: true }) })
      await trace.getByRole('button', { name: 'Détails', exact: true }).click()
      const callResponse = await journal
      expect(callResponse.ok(), await callResponse.text()).toBeTruthy()
      const [primary, ...extra] = (await callResponse.json()).filter(call => call.purpose === 'conversation.text')
      expect(extra).toHaveLength(0)
      expect(primary).toMatchObject({ conversation_round_id: round.id, agent_run_id: round.id,
        agent_id: fixture.agent_id, llm_id: fixture.model_id, total_tokens: 16,
        upstream_request_id: 'chatcmpl-browser-1' })
      expect(detail.execution_result.metadata.llm_call_ids).toEqual([primary.id])
      expect(primary.cost).toBeGreaterThan(0)
      expect(detail.execution_result.cost).toBeCloseTo(primary.cost, 8)
      await trace.getByRole('tab', { name: 'Détails', exact: true }).click()
      await expect(trace.getByRole('region', { name: 'Consommation enregistrée' })).toContainText('16 tokens')
    } finally {
      if (offline && !page.isClosed()) await context.setOffline(false)
    }
    await errors.settle()
    expect(errors()).toEqual([])
  })
}

test('delegated chat delivers another account’s messages only while its view is open', async ({ page, request, progressiveChat }) => {
  const other = await progressiveChat.seed()
  let delegatedSubscription = false
  page.on('websocket', socket => socket.on('framesent', ({ payload }) => {
    if (typeof payload !== 'string' || !payload.startsWith('42[')) return
    const [name, data] = JSON.parse(payload.slice(2))
    if (name === 'events.subscribe') delegatedSubscription = data.events.includes('chat.message')
  }))
  const received = new Map()
  page.on('websocket', socket => socket.on('framereceived', ({ payload }) => {
    const frame = String(payload)
    if (!frame.startsWith('42[')) return
    const [name, event] = JSON.parse(frame.slice(2))
    if (name === 'chat.message' || name === 'chat.personal_message') received.set(event.data.message_id, name)
  }))
  const own = await openChat(page, await progressiveChat.seed())
  const selfToken = own.token
  const agents = await (await request.get('/api/chat/viewer-agents', { headers: { Authorization: 'Bearer ' + selfToken } })).json()
  const label = agents.find(agent => agent.agent_id === other.agent_id).display_name
  const { access_token: otherToken } = await (await loginAccount(request, other)).json()
  async function post(room, token) {
    const response = await request.post('/api/chat/rooms/' + room + '/messages', {
      headers: { Authorization: 'Bearer ' + token },
      data: { client_message_id: crypto.randomUUID(), text: 'Message synthétique de vérification.' },
    })
    expect(response.ok()).toBe(true)
    return (await response.json()).id
  }
  async function view(person) {
    const viewer = page.locator('.viewer-select')
    if (!await viewer.isVisible()) await page.getByRole('button', { name: 'Options d’affichage des conversations', exact: true }).click()
    await viewer.getByRole('combobox').click()
    await page.getByRole('option').filter({ has: page.getByText(person, { exact: true }) }).click()
    await expect(viewer).toContainText(person)
    await expect.poll(() => delegatedSubscription).toBe(person !== 'Moi')
  }
  await view(label)
  const delegated = await post(other.rooms[0], otherToken)
  await expect.poll(() => received.get(delegated)).toBe('chat.message')
  progressiveChat.release(3)
  await expect.poll(async () => (await chatRounds(other.rooms[0]))[0]?.status).toBe('SUCCEEDED')
  await view('Moi')
  const unrelated = await post(other.rooms[0], otherToken)
  const personal = await post(own.rooms[0], selfToken)
  await expect.poll(() => received.get(personal)).toBe('chat.personal_message')
  await expect.poll(async () => (await chatRounds(own.rooms[0]))[0]?.status).toBe('SUCCEEDED')
  await expect.poll(async () => (await chatRounds(other.rooms[0])).map(row => row.status)).toEqual(['SUCCEEDED', 'SUCCEEDED'])
  expect(received.has(unrelated)).toBe(false)
})

test('chat home shows an agent working on a room it has not joined', async ({ page, request, progressiveChat }) => {
  const errors = collectPageErrors(page)
  let subscribed = false
  const received = []
  page.on('websocket', socket => {
    socket.on('framesent', ({ payload }) => {
      const frame = String(payload)
      if (!frame.startsWith('42[')) return
      const [name, data] = JSON.parse(frame.slice(2))
      if (name === 'events.subscribe') subscribed = data.events.includes('chat.personal_activity')
    })
    socket.on('framereceived', ({ payload }) => {
      const frame = String(payload)
      if (!frame.startsWith('42[')) return
      const [name, event] = JSON.parse(frame.slice(2))
      if (name === 'chat.personal_activity') received.push(event.data)
    })
  })
  const other = await progressiveChat.seed()
  const fixture = await openChat(page, await progressiveChat.seed(), errors)
  const headers = { Authorization: `Bearer ${fixture.token}` }
  const recipients = await (await request.get('/api/chat/recipients', { headers })).json()
  const recipient = recipients.agents.find(agent => agent.agent_id === fixture.agent_id)
  await page.goto('/chat')
  const contact = page.getByRole('button', { name: `Nouvelle conversation avec ${recipient.display_name}`, exact: true })
  await expect(contact).toBeVisible()
  await expect(contact).not.toHaveAccessibleDescription('Agent au travail')
  await expect.poll(() => subscribed).toBe(true)
  expect(joinedRooms.get(page).has(fixture.rooms[0])).toBe(false)

  try {
    // This manager can view the other agent, but never receives its personal activity.
    const { access_token } = await (await loginAccount(request, other)).json()
    const unrelated = await request.post(`/api/chat/rooms/${other.rooms[0]}/messages`, {
      headers: { Authorization: `Bearer ${access_token}` },
      data: { client_message_id: crypto.randomUUID(), text: 'Autre conversation.' },
    })
    expect(unrelated.ok(), await unrelated.text()).toBe(true)
    const sent = await request.post(`/api/chat/rooms/${fixture.rooms[0]}/messages`, {
      headers, data: { client_message_id: crypto.randomUUID(), text: 'Vérifie le témoin d’activité.' },
    })
    expect(sent.ok(), await sent.text()).toBe(true)
    await expect(contact).toHaveAccessibleDescription('Agent au travail', { timeout: 40_000 })
    expect(received).toContainEqual({ room_id: fixture.rooms[0] })
  } finally {
    progressiveChat.release(2)
  }
  await expect.poll(async () => (await chatRounds(other.rooms[0]))[0]?.status).toBe('SUCCEEDED')
  await expect(contact).not.toHaveAccessibleDescription('Agent au travail')
  expect(received.every(event => event.room_id === fixture.rooms[0])).toBe(true)
  await errors.settle()
  expect(errors()).toEqual([])
})

test('leaving chat stops live stream packets but retains the final message notification', async ({ page, progressiveChat }) => {
  let subscriptions = []
  const received = []
  page.on('websocket', socket => {
    socket.on('framesent', ({ payload }) => {
      const frame = String(payload)
      if (!frame.startsWith('42')) return
      const [event, data] = JSON.parse(frame.slice(2))
      if (event === 'events.subscribe') subscriptions = data.events.filter(name => name.startsWith('chat.')).sort()
    })
    socket.on('framereceived', ({ payload }) => {
      const frame = String(payload)
      if (frame.startsWith('42')) received.push(JSON.parse(frame.slice(2))[0])
    })
  })
  const fixture = await openChat(page, await progressiveChat.seed())
  await send(page)
  await page.locator('a[href="/params"]').first().click()
  await expect.poll(() => subscriptions).toEqual(['chat.personal_message', 'chat.scope_changed'])
  received.length = 0
  progressiveChat.release()
  await expect.poll(() => received).toContain('chat.personal_message')
  expect(received).not.toContain('chat.runtime')
  expect(received).not.toContain('chat.activity')
  await page.goto(`/chat?room=${fixture.rooms[0]}`)
  await final(page)
})

// Socket.IO notifications only identify the changed record. Once the final
// message is published, block later notifications that might mask a lost retry.
async function interceptTerminalMessage(page, room, deliver) {
  let finishing = false
  let intercepted = false
  await page.routeWebSocket('**/socket.io/**', socket => {
    const server = socket.connectToServer()
    server.onMessage(frame => {
      if (finishing && typeof frame === 'string' && frame.startsWith('42[')) {
        if (intercepted) return
        const [name, event] = JSON.parse(frame.slice(2))
        if (name === 'chat.personal_message' && event.data.room_id === room && event.data.is_new) {
          intercepted = true
          if (!deliver) return
        }
      }
      socket.send(frame)
    })
  })
  return async progressiveChat => {
    finishing = true
    progressiveChat.release()
    await expect.poll(() => intercepted).toBe(true)
  }
}

test('a lost terminal event converges through the durable HTTP projection', async ({ page, progressiveChat }) => {
  const fixture = await progressiveChat.seed()
  const finish = await interceptTerminalMessage(page, fixture.rooms[0], false)
  await openChat(page, fixture)
  await send(page)
  await finish(progressiveChat)
  await final(page)
  await page.reload()
  await final(page)
})

test('failed HTTP projections are retried after the final socket event, without another event', async ({ page, progressiveChat }) => {
  const fixture = await progressiveChat.seed()
  const finish = await interceptTerminalMessage(page, fixture.rooms[0], true)
  await openChat(page, fixture)
  await send(page)
  const projection = `**/api/chat/rooms/${fixture.rooms[0]}/**`
  let blocked = 0
  await page.route(projection, route => {
    blocked++
    return route.abort('internetdisconnected')
  })
  await finish(progressiveChat)
  await expect.poll(async () => (await chatRounds(fixture.rooms[0]))[0]?.status).toBe('SUCCEEDED')
  await expect.poll(() => blocked).toBeGreaterThan(0)
  // The Rust socket carries identifiers. Content comes from the HTTP projection.
  await expect(page.locator('.message-timeline')).toContainText('Réponse progressive')
  await page.unroute(projection)
  await final(page)
  await page.reload()
  await final(page)
})

test('switching rooms isolates live content and preserves the finished response', async ({ page, progressiveChat }) => {
  const errors = collectPageErrors(page)
  const fixture = await openChat(page, await progressiveChat.seed(), errors)
  await send(page)
  const otherRoom = page.locator('.conversation-list .room-item:not([aria-current="true"])')
  await expect(otherRoom).toHaveCount(1)
  await otherRoom.click()
  await expect(page).toHaveURL(new RegExp(`/chat\\?room=${fixture.rooms[1]}$`))
  await expect(page.locator('.composer-fields textarea')).toBeVisible()
  progressiveChat.release()
  await expect.poll(async () => (await chatRounds(fixture.rooms[0]))[0]?.status).toBe('SUCCEEDED')
  await expect(page.locator('.message-timeline')).not.toContainText('Réponse progressive')
  await page.goBack()
  await expect(page.locator('.room-id-copy')).toHaveAttribute('title', fixture.rooms[0])
  await final(page)
  await page.goForward()
  await expect(page.locator('.room-id-copy')).toHaveAttribute('title', fixture.rooms[1])
  await expect(page.locator('.message-timeline')).not.toContainText('Réponse progressive')
  await page.locator('.conversation-list .room-item[aria-current="true"]').click()
  await page.goBack()
  await expect(page.locator('.room-id-copy')).toHaveAttribute('title', fixture.rooms[0])
  await final(page)
  expect(errors()).toEqual([])
})

test('partial provider failure reaches a durable error and leaves the composer usable', async ({ page, progressiveChat }) => {
  const errors = collectPageErrors(page)
  const fixture = await openChat(page, await progressiveChat.seed(), errors)
  await send(page)
  progressiveChat.interrupt()
  await expect.poll(async () => (await chatRounds(fixture.rooms[0]))[0]?.status).toBe('ERROR_RESOLVED')
  await expect(page.locator('.message-timeline')).toContainText('L’exécution a rencontré un problème')
  await expect(page.locator('.message-timeline')).not.toContainText('fixture provider interrupted')
  await expect(page.locator('.composer-fields textarea')).toBeEnabled()
  const [failed] = await chatRounds(fixture.rooms[0])
  expect(failed.attempt_count).toBe(2)
  const notice = page.locator('.message-row').filter({ hasText: 'Une erreur m’a empêché de répondre' })
  await expect(notice).toHaveCount(1)
  await errors.settle()
  await page.reload()
  await expect(notice).toHaveCount(1)
  progressiveChat.release(3)
  await page.locator('.composer-fields textarea').fill('Reprends avec cette nouvelle demande')
  await page.locator('.composer-fields textarea').press('Enter')
  await final(page)
  await errors.settle()
  await page.reload()
  await final(page)
  await expect(notice).toHaveCount(1)
  await expect(page.locator('.message-timeline')).not.toContainText('fixture provider interrupted')
  expect(await chatRounds(fixture.rooms[0])).toEqual([
    { id: expect.any(String), status: 'SUCCEEDED', attempt_count: 1 }, failed,
  ])
  expect(errors()).toEqual([])
})

for (const mode of embeddedWorkHarnessModes) {
  for (const previousState of ['active', 'paused']) {
    test(`a correction replaces the ${previousState} round and delivers one reply (${mode})`, async ({ page, context, request, progressiveChat }) => {
      test.setTimeout(90_000)
      const fixture = await openChat(page, await progressiveChat.seed(mode))
      const [room] = fixture.rooms
      const headers = { Authorization: `Bearer ${fixture.token}` }
      const readRounds = () => chatRounds(room)
      let offline = false
      try {
        await send(page)
        const [{ id: originalRound }] = await readRounds()
        if (previousState === 'paused') {
          await page.getByRole('button', { name: 'Mettre en pause', exact: true }).click()
          await expect(page.getByText('Réponse en pause', { exact: true })).toBeVisible()
          await page.reload()
          await expect(page.getByText('Réponse en pause', { exact: true })).toBeVisible()
        }

        const correction = 'Complète la demande avec cette précision'
        const composer = page.locator('.composer-fields textarea')
        await composer.fill(correction)
        if (previousState === 'active') {
          // A running turn must first be paused. A rejected send must preserve
          // the draft so the same correction can be submitted without retyping.
          const rejected = page.waitForResponse(response => response.request().method() === 'POST'
            && response.url().endsWith(`/api/chat/rooms/${room}/messages`))
          await composer.press('Enter')
          expect((await rejected).status()).toBe(409)
          await expect(composer).toHaveValue(correction)
          expect(await readRounds()).toHaveLength(1)
          await page.getByRole('button', { name: 'Mettre en pause', exact: true }).click()
          await expect(page.getByText('Réponse en pause', { exact: true })).toBeVisible()
          await expect(composer).toHaveValue(correction)
        }
        await composer.press('Enter')
        await expect.poll(async () => {
          const rounds = await readRounds()
          return rounds.map(round => round.status).sort()
        }).toEqual(['CLAIMED', 'SUPERSEDED'])
        const replacement = (await readRounds()).find(round => round.id !== originalRound)
        await expect.poll(async () => (await readConversationCalls(request, headers, replacement.id)).map(call => call.status))
          .toEqual(['running'])
        await expect.poll(async () => (await readConversationCalls(request, headers, originalRound)).map(call => call.status))
          .toEqual(['cancelled'])
        await expect(page.locator('.message-row').filter({ hasText: 'Réponse progressive' })).toHaveCount(1)

        await context.setOffline(true)
        offline = true
        progressiveChat.release(2)
        await expect.poll(async () => {
          const rounds = await readRounds()
          return rounds.map(round => round.status).sort()
        }).toEqual(['SUCCEEDED', 'SUPERSEDED'])
        await context.setOffline(false)
        offline = false
        await final(page)
        await page.reload()
        await final(page)
        await expect(page.locator('.message-row').filter({ hasText: 'Vérifie le scénario de streaming' })).toHaveCount(1)
        await expect(page.locator('.message-row').filter({ hasText: correction })).toHaveCount(1)

        const originalCalls = await readConversationCalls(request, headers, originalRound)
        const replacementCalls = await readConversationCalls(request, headers, replacement.id)
        expect(originalCalls).toHaveLength(1)
        expect(replacementCalls).toHaveLength(1)
        expect(originalCalls[0]).toMatchObject({ status: 'cancelled', agent_run_id: originalRound, conversation_round_id: originalRound })
        expect(replacementCalls[0]).toMatchObject({ status: 'completed', agent_run_id: replacement.id, conversation_round_id: replacement.id })
        expect(replacementCalls[0].id).not.toBe(originalCalls[0].id)
      } finally {
        if (offline && !page.isClosed()) await context.setOffline(false)
      }
    })
  }
}
