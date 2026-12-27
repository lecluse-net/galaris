import { test, expect, mount, jsonRoute, editorHtml, setPrivileges, selectDocumentContext } from './fixtures.mjs'
import { goal as goalFixture, result } from './data.mjs'

const id = '00000000-0000-4000-8000-000000000251'
const at = '2026-09-01T12:00:00Z'
const work = { id, label: 'Synthetic work item', objective: '<p>FULL WORK OBJECTIVE</p>', status: 'SUCCESS', paused: false,
  agent_id: null, parent_id: null, topic_id: null, data: {}, execution_result: result, revision: 1,
  created_at: at, updated_at: null, effort: 'standard', ai: true, cost: 0, assignments: [] }
const round = { id, agent_id: 7, agent_name: 'Synthetic agent', channel_kind: 'chat', connection_id: 1,
  room_id: id, participant_key: 'synthetic', language: 'en', topic_id: null, status: 'COMPLETED',
  rendered_input: [{ text: 'FULL ROUND REQUEST' }], response_text: 'FULL ROUND RESPONSE', last_error: null,
  execution_result: result, delivery_state: 'DELIVERED', attempt_count: 1, created_at: at, finished_at: at, unknown_notifications: [] }
const turn = { id, session_id: id, sequence: 1, agent_id: 7, agent_name: 'Synthetic agent', status: 'COMPLETED',
  started_at: at, transcript: 'FULL VOICE TRANSCRIPT', assistant_response: 'FULL VOICE RESPONSE', topic_id: null,
  transport_kind: 'chat', room_id: id, llm_call_count: 0, execution_result: null }
const session = { id, agent_id: 7, agent_name: 'Synthetic agent', status: 'COMPLETED', transport_kind: 'chat',
  room_id: id, language: 'en', started_at: at, turn_count: 1, turns: [turn] }
const room = { id, agent_id: 7, agent_name: 'Synthetic agent', label: 'Synthetic discussion', external_id: 'synthetic',
  kind: 'chat', conversation_type: 'text', messenger_label: 'Chat', members: [], last_message: null }
const topic = { id, title: 'Synthetic dossier', description: 'A reusable dossier', keywords: ['Synthetic keyword'], created_at: at, revision: 1 }
const goal = { ...goalFixture, id, description: '<p>FULL GOAL DESCRIPTION</p>' }

async function fixtures(page) {
  await jsonRoute(page, `**/api/work/${id}`, work)
  await jsonRoute(page, `**/api/work/${id}/full`, work)
  await jsonRoute(page, `**/api/work/${id}/children?summary=true`, [])
  await jsonRoute(page, `**/api/work/${id}/budget`, { enabled: false })
  await jsonRoute(page, '**/api/work/activity', [])
  await jsonRoute(page, `**/api/conversations/rounds/${id}`, round)
  await jsonRoute(page, '**/api/llm-calls?*', [])
  await jsonRoute(page, `**/api/voice/conversations/turns/${id}`, turn)
  await page.route(`**/api/voice/conversations/turns/${id}/deletion`, route => route.fulfill({ status: 404, json: {} }))
  await jsonRoute(page, `**/api/voice/conversations/${id}`, session)
  await jsonRoute(page, `**/api/chat/rooms/${id}`, room)
  await jsonRoute(page, `**/api/chat/rooms/${id}/speech/status`, { available_agent_ids: [] })
  await jsonRoute(page, `**/api/chat/rooms/${id}/messages?*`, { items: [], total: 0, history_has_more: false, history_next_cursor: null })
  await jsonRoute(page, `**/api/topics/${id}`, topic)
  await jsonRoute(page, `**/api/topics/${id}/content?*`, { topic, summary: { work_items: 0, conversation_rounds: 0, voice_turns: 0, rooms: 0, memories: 0, documents: 0 },
    work_items: [], conversation_rounds: [], voice_turns: [], rooms: [], memories: [], documents: [] })
  await jsonRoute(page, '**/api/agents?*', [])
  await jsonRoute(page, '**/api/agents/titles?*', [])
  await jsonRoute(page, '**/api/goals/settings', { globally_paused: false, schedule_enabled: false, schedule: [], timezone: 'UTC', is_active: true })
  await jsonRoute(page, '**/api/goals/runtime-status', { globally_paused: false, schedule_enabled: false, timezone: 'UTC', is_active: true })
  await jsonRoute(page, '**/api/goals/tree', { items: [goal], total: 1 })
  await jsonRoute(page, `**/api/goals/${id}/cycles?*`, { items: [], total: 0, page: 1, page_size: 50 })
  await jsonRoute(page, `**/api/goals/${id}`, goal)
}
test('a direct Work dialog survives query normalization and follows navigation and dismissal', async ({ page }) => {
  await fixtures(page)
  await jsonRoute(page, '**/api/work/recent?*', { items: [], total: 0,
    summary: { completed: 0, paused: 0, running: 0, errors: 0 } })
  await mount(page, 'app/index/pages/work.vue', {
    route: `/work?tab=work&work_id=${id}`, privileges: ['WORK_ACCESS'],
  })
  const dialog = page.getByRole('dialog')
  await expect(dialog).toContainText('FULL WORK OBJECTIVE')
  // Rewriting the activity query must not dismiss an unchanged Work reference.
  await page.evaluate(value => window.testApp.navigate(value), `/work?work_id=${id}`)
  await dialog.evaluate(element => Promise.all(element.getAnimations({ subtree: true }).map(animation => animation.finished.catch(() => {}))))
  await expect(dialog).toBeVisible()
  await page.evaluate(() => window.testApp.navigate('/work?tab=work'))
  await expect(dialog).toHaveCount(0)
  await page.evaluate(value => window.testApp.navigate(value), `/work?tab=work&work_id=${id}`)
  await expect(dialog).toContainText('FULL WORK OBJECTIVE')
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)
  await page.evaluate(() => window.testApp.navigate('/work?tab=work'))
  await page.evaluate(value => window.testApp.navigate(value), `/work?tab=work&work_id=${id}`)
  await expect(dialog).toBeVisible()
  await page.locator('.q-dialog__backdrop').last().click({ position: { x: 4, y: 4 } })
  await expect(dialog).toHaveCount(0)
  await page.evaluate(() => window.testApp.navigate('/work?tab=work'))
  await page.evaluate(value => window.testApp.navigate(value), `/work?tab=work&work_id=${id}`)
  await expect(dialog).toBeVisible()
  await setPrivileges(page, [])
  await expect(dialog).toHaveCount(0)
})

test('a recent work opens over the home page and returns focus to its row', async ({ page }) => {
  await fixtures(page)
  await jsonRoute(page, '**/api/work/recent?*', { items: [work], total: 1 })
  await mount(page, 'app/index/components/HomeActionCenter.vue', {
    privileges: ['WORK_ACCESS'], shell: true, browserHistory: true,
  })
  const origin = page.url()
  const entry = page.getByRole('button', { name: new RegExp(work.label) })
  await entry.press('Enter')
  const dialog = page.getByRole('dialog')
  await expect(dialog).toContainText('FULL WORK OBJECTIVE')
  await expect(page).toHaveURL(origin)
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)
  await expect(entry).toBeFocused()
})

async function paste(page, text) {
  await page.locator('[data-editor-surface]').evaluate((root, value) => {
    const data = new DataTransfer(); data.setData('text/plain', value)
    root.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }))
  }, text)
}
const cases = [
  ['work', `/work?work_id=${id}`, work.label, 'FULL WORK OBJECTIVE'],
  ['goal', `/goal?goal_id=${id}`, goal.title, 'FULL GOAL DESCRIPTION'],
  ['topic', `/topic/${id}`, topic.title, 'A reusable dossier'],
  ['text', `/work?round_id=${id}`, 'Text conversation round', 'FULL ROUND RESPONSE'],
  ['voice', `/work?voice_turn_id=${id}`, 'Round #1', 'FULL VOICE RESPONSE'],
  ['voice_session', `/work?voice_session_id=${id}`, '1 conversation round', 'Synthetic agent'],
  ['room', `/chat?room=${id}`, room.label, 'No messages in this conversation yet.'],
]

for (const [kind, url, , detail] of cases.filter(([kind]) => ['work', 'text', 'voice'].includes(kind))) {
  test(`Markdown opens the ${kind} dialog over the current page`, async ({ page }) => {
    await fixtures(page)
    await mount(page, 'core/util/components/Markdown.vue', {
      props: { content: `[Reference](galaris://${kind}/${id}) · [Existing link](${url})` },
      privileges: ['WORK_ACCESS', 'CONVERSATION_ACCESS', 'VOICE_HISTORY_ACCESS'],
      route: '/source?filter=keep', browserHistory: true,
    })
    const origin = page.url()
    const dialog = page.getByRole('dialog')
    for (const name of ['Reference', 'Existing link']) {
      await page.getByRole('link', { name, exact: true }).press('Enter')
      await expect(dialog).toContainText(detail)
      await expect(page).toHaveURL(origin)
      expect(page.context().pages()).toHaveLength(1)
      await page.keyboard.press('Escape')
      await expect(dialog).toHaveCount(0)
    }
  })
}

for (const [kind, , title, detail] of cases) test(`message resource cards open the ${kind} modal`, async ({ page }, testInfo) => {
  await fixtures(page)
  const uri = `galaris://${kind}/${id}`
  await jsonRoute(page, '**/api/chat/rooms/source/messages/another-message/previews', [])
  await jsonRoute(page, '**/api/chat/rooms/source/messages/message/previews', [{
    uri, kind: ['work', 'goal', 'text', 'voice'].includes(kind) ? kind : 'resource', title,
    description: '', metadata: {}, media_type: 'application/json', content: '{"summary":"Preview only"}',
    content_format: 'json', download_available: true, image_available: false, open_mode: 'inline',
  }])
  await mount(page, 'app/chat/components/MessageResourcePreviews.vue', {
    props: { roomId: 'source', messageId: 'message' },
    privileges: ['WORK_ACCESS', 'GOAL_ACCESS', 'TOPIC_ACCESS', 'CONVERSATION_ACCESS', 'VOICE_HISTORY_ACCESS', 'CHAT_ACCESS'],
  })
  const open = page.locator('.resource-preview-main')
  await open.focus()
  await page.keyboard.press('Enter')
  const dialog = page.getByRole('dialog')
  const content = kind === 'room' ? 'No messages' : detail
  await expect(dialog).toContainText(content)
  await page.screenshot({ path: testInfo.outputPath(`${kind}-modal-light.png`), animations: 'disabled' })
  await page.locator('.q-dialog__backdrop').last().click({ position: { x: 4, y: 4 } })
  await expect(dialog).toHaveCount(0)
  await page.setViewportSize({ width: 390, height: 844 })
  await page.evaluate(() => window.testApp.dark(true))
  await open.click()
  await expect(dialog).toContainText(content)
  await dialog.screenshot({ path: testInfo.outputPath(`${kind}-modal-dark-mobile.png`), animations: 'disabled' })
  await page.evaluate(() => window.testApp.setProps({ messageId: 'another-message' }))
  await expect(dialog).toHaveCount(0)
})

for (const [kind, url, title, detail] of cases) for (const format of ['uri', 'url']) {
  test(`${kind} ${format} becomes a reversible compact card and reopens its modal`, async ({ page, context }, testInfo) => {
    await context.grantPermissions(['clipboard-read', 'clipboard-write'])
    await fixtures(page)
    const uri = `galaris://${kind}/${id}`
    const grants = { work: 'WORK_ACCESS', goal: 'GOAL_ACCESS', topic: 'TOPIC_ACCESS',
      text: 'CONVERSATION_ACCESS', voice: 'VOICE_HISTORY_ACCESS', voice_session: 'VOICE_HISTORY_ACCESS', room: 'CHAT_ACCESS' }
    await mount(page, 'core/util/components/RichTextEditor.vue', { props: { modelValue: '<p>Keep surrounding text</p>', profile: 'document' }, privileges: [grants[kind]] })
    const surface = page.locator('[data-editor-surface]')
    await surface.click(); await page.keyboard.press('End')
    if (format === 'uri') await paste(page, uri)
    else {
      await page.evaluate(value => navigator.clipboard.writeText(value), new URL(url, page.url()).href)
      await paste(page, await page.evaluate(() => navigator.clipboard.readText()))
    }
    const link = surface.locator('a')
    await expect(link).toContainText(title)
    await selectDocumentContext(page, link)
    await page.getByRole('button', { name: 'Show card', exact: true }).click()
    const card = surface.locator('blockquote.galaris-link-card')
    await expect(card).toContainText(title)
    if (['work', 'text', 'voice'].includes(kind)) await expect(card).not.toContainText(/FULL /)
    const stored = await editorHtml(page)
    expect(stored).toContain(uri)
    expect(stored).toContain('Keep surrounding text')
    expect(stored).not.toMatch(/<button|blob:/)
    await selectDocumentContext(page, card.locator('p').nth(1))
    await page.getByRole('button', { name: 'Show URL', exact: true }).click()
    await expect(card).toHaveCount(0)
    await selectDocumentContext(page, surface.locator('a'))
    await page.getByRole('button', { name: 'Show card', exact: true }).click()
    expect(await editorHtml(page)).toBe(stored)
    await card.click({ position: { x: 4, y: 4 }, modifiers: ['Control'] })
    const dialog = page.getByRole('dialog')
    await expect(dialog).toBeVisible()
    if (kind !== 'room') await expect(dialog).toContainText(detail)
    if (kind === 'room') {
      // Discussions expose reference copying on the card, without a modal copy button.
      await page.keyboard.press('Escape')
      await selectDocumentContext(page, card)
      await page.getByRole('toolbar', { name: 'Contextual actions', exact: true }).getByRole('button', { name: 'Copy reference', exact: true }).click()
    } else if (kind === 'work') {
      await dialog.locator('.work-detail').click({ button: 'right' })
      await page.getByRole('menuitem', { name: 'Copy reference', exact: true }).click()
    } else if (kind === 'goal') {
      const copy = dialog.getByRole('button', { name: id, exact: true })
      if (format === 'uri') await copy.click()
      else await copy.press('Enter')
    } else await dialog.getByRole('button', { name: 'Copy reference', exact: true }).first().click()
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(uri)
    if (await dialog.count()) await dialog.getByRole('button', { name: 'Close', exact: true }).first().click()
    await expect(dialog).toHaveCount(0)
    await card.locator('a').click({ modifiers: ['Control'] })
    await expect(dialog).toBeVisible()
    await page.locator('.q-dialog__backdrop').last().click({ position: { x: 4, y: 4 } })
    await expect(dialog).toHaveCount(0)
    await page.setViewportSize({ width: 390, height: 844 })
    await page.evaluate(() => window.testApp.dark(true))
    await card.screenshot({ path: testInfo.outputPath('compact-card-dark-mobile.png') })
    // A stored card works in the independent reader, with no navigation or editor mutation.
    await mount(page, 'core/util/components/RichText.vue', { props: { content: stored, profile: 'document' }, privileges: ['WORK_ACCESS', 'TOPIC_ACCESS'] })
    const before = page.url()
    await page.locator('.galaris-link-card').click({ button: 'right' })
    await expect(page.getByRole('menu')).toBeHidden()
    await page.locator('.galaris-link-card').click({ position: { x: 4, y: 4 } })
    await expect(page.getByRole('dialog')).toBeVisible()
    expect(page.url()).toBe(before)
  })
}

for (const mode of ['denied', 'late']) test(`business reference lookup handles ${mode} without changing another document`, async ({ page }) => {
  let release, started = false
  const gate = new Promise(resolve => { release = resolve })
  await page.route(`**/api/topics/${id}`, async route => {
    started = true; await gate
    await route.fulfill(mode === 'denied' ? { status: 403, json: { detail: 'Denied' } } : { json: topic })
  })
  await mount(page, 'core/util/components/RichTextEditor.vue', { props: { modelValue: '<p>Keep original</p>', profile: 'document' } })
  await page.locator('[data-editor-surface]').click()
  await paste(page, `galaris://topic/${id}`)
  await expect.poll(() => started).toBe(true)
  if (mode === 'late') await page.evaluate(() => window.testApp.setProps({ modelValue: '<p>Replacement document</p>' }))
  const response = page.waitForResponse(`**/api/topics/${id}`)
  release(); await response
  if (mode === 'late') await expect(page.locator('[data-editor-surface]')).toHaveText('Replacement document')
  else await expect(page.locator('[data-editor-surface] a')).toHaveText(`galaris://topic/${id}`)
})

async function searchFixtures(page, failure = false) {
  for (const [path, value] of [
    ['work/recent', { items: [work] }], ['goals', { items: [goal] }], ['topics', { items: [topic] }],
    ['conversations/messages', { items: [{ ...round, round_id: id }] }], ['voice/conversations', { items: [session] }],
    ['chat/rooms', { items: [room] }],
    ['calendars/resources', []],
  ]) await page.route(`**/api/${path}?*`, route => route.fulfill(failure ? { status: 503, json: { detail: 'Unavailable' } } : { json: value }))
}

test('the editor file picker inserts Galaris references, retries failures and preserves selected formatting', async ({ page }) => {
  await fixtures(page)
  let failure = true
  await jsonRoute(page, '**/api/file-share/browser/schemes?*', [{ scheme: 'galaris', label: 'Galaris', capabilities: ['list'], native: true }])
  await page.route('**/api/file-share/browser/entries?*', route => route.fulfill(failure ? { status: 503, json: { detail: 'Unavailable' } } : {
    json: { entries: [{ uri: `galaris://topic/${id}`, name: topic.title, is_collection: false, media_type: 'application/json', size: null, capabilities: ['read'] }], truncated: false, next_cursor: null },
  }))
  await page.route('**/api/file-share/browser/thumbnail?*', route => route.fulfill({ status: 404 }))
  await mount(page, 'core/util/components/RichTextEditor.vue', { props: { modelValue: '<p><strong>Selected phrase</strong></p>', profile: 'document', resourceAgentId: 7 } })
  await page.locator('[data-editor-surface]').click(); await page.keyboard.press('Control+a')
  await page.getByRole('button', { name: 'Galaris link', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByRole('main').getByRole('button', { name: 'Open Galaris', exact: true }).click()
  await expect(dialog.getByRole('alert')).toBeVisible()
  failure = false
  await dialog.getByRole('button', { name: 'Retry', exact: true }).click()
  await dialog.getByRole('checkbox', { name: `Select ${topic.title}`, exact: true }).check()
  await dialog.getByRole('button', { name: 'Select', exact: true }).click()
  await expect(dialog).toHaveCount(0)
  const html = await editorHtml(page)
  expect(html).toContain(`href="galaris://topic/${id}"`)
  expect(html).toContain('Selected phrase')
  expect(html).toContain('<strong>')
  await page.keyboard.press('Control+z')
  await expect(page.locator('[data-editor-surface] a')).toHaveCount(0)
})

test('the activity work menu copies a reference usable in a document', async ({ page, context }) => {
  await context.grantPermissions(['clipboard-read', 'clipboard-write'])
  await mount(page, 'app/work/components/ActiveWorkNode.vue', { props: { work } })
  await page.locator('.active-work-row').click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Copy reference', exact: true }).click()
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(`galaris://work/${id}`)
})

test('an object remains selectable while a debounced search starts during the click', async ({ page }) => {
  await searchFixtures(page)
  let release, started = false
  const gate = new Promise(resolve => { release = resolve })
  await page.route('**/api/topics?*', async route => {
    if (new URL(route.request().url()).searchParams.get('q') === 'another search') { started = true; await gate }
    await route.fulfill({ json: { items: [topic] } })
  })
  await mount(page, 'core/util/components/BusinessReferencePicker.vue', { containerStyle: { height: '100vh', display: 'flex', flexDirection: 'column' } })
  const item = page.getByRole('button').filter({ has: page.getByText(topic.title, { exact: true }) })
  await expect(item).toBeVisible()
  const bounds = await item.boundingBox()
  await page.getByRole('textbox', { name: 'Search Galaris objects', exact: true }).fill('another search')
  await page.mouse.move(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2)
  await page.mouse.down()
  await expect.poll(() => started).toBe(true)
  await page.mouse.up()
  await expect.poll(() => page.evaluate(() => window.testApp.events.filter(event => event.name === 'select').map(event => event.value.uri))).toEqual([`galaris://topic/${id}`])
  release()
})

test('project references discard pasted metadata and reauthorize the current document at export', async ({ page }) => {
  const uri = 'galaris://task/4517'
  const project = 'galaris://project/4517'
  const privileges = ['PROJECT_ACCESS']
  let denied = false
  await page.route('**/api/project/project', route => denied
    ? route.fulfill({ status: 404, json: { detail: 'Unavailable' } })
    : route.fulfill({ json: { id: 4517, label: 'Synthetic programme', description: 'Training plan' } }))
  await page.route('**/api/project/get', route => {
    expect(route.request().postDataJSON()).toEqual({ id: 4517 })
    return denied
      ? route.fulfill({ status: 404, json: { detail: 'Unavailable' } })
      : route.fulfill({ json: { id: 4517, title: 'Synthetic workshop', status: 'NEW', status_label: 'task_status.new' } })
  })
  await mount(page, 'core/util/components/RichTextEditor.vue', { privileges })
  await page.evaluate(async reference => {
    window.snapshots = []
    await window.testApp.mount({ component: 'core/util/components/RichTextEditor.vue', privileges: ['PROJECT_ACCESS'], props: {
      profile: 'document',
      modelValue: `<p>Keep this paragraph</p><blockquote class="galaris-link-card" data-resource-mode="card"><p><a href="${reference}">Previous title</a></p><p>Previous status</p></blockquote><blockquote class="galaris-link-card"><p><a href="/project?project_id=4517">Old project name</a></p></blockquote>`,
      exportPdf: async html => {
        window.snapshots.push(html)
        return new Blob(['%PDF-1.7 synthetic'], { type: 'application/pdf' })
      },
    } })
  }, uri)
  const editor = page.locator('[data-editor-surface]')
  await expect(editor).toContainText('Synthetic workshop · New')
  const stored = await editorHtml(page)
  await expect(editor).toContainText('Synthetic programme')
  expect(stored).toContain(project)
  expect(stored).not.toMatch(/Synthetic programme|Old project name/)
  expect(stored).toContain(uri)
  expect(stored).toContain('Keep this paragraph')
  expect(stored).not.toMatch(/Previous title|Previous status|Synthetic workshop/)
  const button = page.getByRole('button', { name: 'Export as PDF', exact: true })
  await button.click()
  await expect.poll(() => page.evaluate(() => window.snapshots[0])).toContain('Synthetic workshop')
  denied = true
  await button.click()
  await expect.poll(() => page.evaluate(() => window.snapshots[1])).toContain('Task unavailable')
  expect(await page.evaluate(() => window.snapshots[1])).toContain('Project unavailable')
  expect(await page.evaluate(() => window.snapshots[1])).not.toMatch(/Synthetic workshop|Previous title|Synthetic programme/)
  await setPrivileges(page, [])
  await expect(editor).toContainText('Task unavailable')
  expect(await editorHtml(page)).toBe(stored)

  await jsonRoute(page, '**/api/chat/rooms/room/messages/msg/previews', [
    { uri, title: 'Stale chat preview', kind: 'resource', metadata: {} },
  ])
  await mount(page, 'app/chat/components/MessageResourcePreviews.vue', {
    props: { roomId: 'room', messageId: 'msg', messageText: `${uri} ${project} galaris://project_task/4517` }, privileges,
  })
  await expect(page.getByText('Task unavailable')).toBeVisible()
  await expect(page.getByText('Project unavailable')).toBeVisible()
  await expect(page.getByText('Stale chat preview')).toHaveCount(0)
})
