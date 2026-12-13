import { test, expect, mount, jsonRoute } from './fixtures.mjs'
import { agent, document as documentFixture } from './data.mjs'

async function workspace(page, editable = true, extraDocuments = [], content = '<p>Initial document body</p>', messageFields = {}) {
  const room = { id: 'room-a', label: 'Document conversation', agent_id: 7, agent_name: 'Alice', agent_active: false, source: null, writable: true, members: [], muted: false, archived: false, unread_count: 0, conversation_type: 'text' }
  const message = { id: 'message-a', room_id: room.id, text: 'Conversation remains available', files: [], sender: null, created_at: '2026-09-01T12:00:00Z', is_mine: true, status: 'sent', ...messageFields }
  let document = { ...documentFixture, media_type: 'text/html', content_profile: 'document', payload: { text: content } }
  let denied = false
  let refuseSave = false
  let openedDocumentId = 'doc-a'
  const writes = []
  const documentWrites = []
  const operations = []
  await jsonRoute(page, '**/api/chat/status', { enabled: true, chat_enabled: true, max_attachment_bytes: 1000000 })
  await jsonRoute(page, '**/api/chat/rooms?*', { items: [room], total: 1 })
  await jsonRoute(page, '**/api/chat/rooms/room-a', room)
  await jsonRoute(page, '**/api/chat/rooms/room-a/activity?*', { items: [], total: 0 })
  await jsonRoute(page, '**/api/chat/rooms/room-a/messages?*', { items: [message], total: 1 })
  await page.route('**/api/chat/rooms/room-a/messages', route => {
    writes.push(route.request().postDataJSON())
    operations.push('message')
    return route.fulfill({ json: { ...message, id: 'message-b', text: writes.at(-1).text } })
  })
  await jsonRoute(page, '**/api/chat/rooms/room-a/read', {})
  await jsonRoute(page, '**/api/chat/inbox', { unread_count: 0 })
  await jsonRoute(page, '**/api/chat/rooms/room-a/commands', { commands: [] })
  await jsonRoute(page, '**/api/chat/rooms/room-a/speech/status*', { available_agent_ids: [] })
  await jsonRoute(page, '**/api/chat/emojis/frequent', { items: [] })
  await jsonRoute(page, '**/api/chat/agents/7/avatar', {})
  await jsonRoute(page, '**/api/agents?*', [agent])
  await jsonRoute(page, '**/api/documents/owner-options?*', { agents: [], users: [] })
  await jsonRoute(page, '**/api/documents/keywords*', [])
  await jsonRoute(page, '**/api/documents/folders*', [])
  await jsonRoute(page, '**/api/documents/*/attachments*', [])
  const readDocument = route => denied ? route.fulfill({ status: 403, json: { detail: 'Forbidden' } }) : route.fulfill({ json: route.request().url().includes('/items/') ? document : { item: document, agent_id: 7 } })
  await page.route('**/api/memory/items/doc-a?*', readDocument)
  await page.route(/\/api\/documents\/doc-a(?:\?.*)?$/, readDocument)
  await page.route(/\/api\/documents\/doc-b(?:\?.*)?$/, route => {
    openedDocumentId = 'doc-b'
    if (route.request().method() === 'PATCH') {
      if (refuseSave) return route.fulfill({ status: 503, json: { detail: 'Save unavailable' } })
      const change = route.request().postDataJSON()
      documentWrites.push(change)
      operations.push('save')
      document = { ...document, ...change, revision: document.revision + 1, lock_version: document.lock_version + 1 }
      return route.fulfill({ json: { ...document, id: 'doc-b', title: 'Off-list document' } })
    }
    return denied ? route.fulfill({ status: 403, json: { detail: 'Forbidden' } }) : route.fulfill({ json: { item: { ...document, id: 'doc-b', title: 'Off-list document' }, agent_id: null } })
  })
  await page.route('**/api/documents/library', route => route.fulfill({ json: { entries: [{ item: { ...document, id: 'doc-b', title: 'Off-list document' }, agent_ids: [] }], total: 1, has_more: false } }))
  await jsonRoute(page, '**/api/chat/rooms/room-a/documents?*', { items: [{ id: document.id, label: document.title, uri: 'document://doc-a', revision: 3 }, ...extraDocuments], total: 1 + extraDocuments.length })
  await page.route('**/api/chat/rooms/room-a/documents', route => route.fulfill({ json: { id: document.id, label: route.request().postDataJSON().title, uri: 'document://doc-a' } }))
  await mount(page, 'app/chat/pages/index.vue', { route: '/chat?room=room-a', browserHistory: true, privileges: ['CHAT_SEND', 'DOCUMENT_ACCESS', ...(editable ? ['DOCUMENT_EDIT'] : [])] })
  await expect(page.locator('.conversation-pane')).toContainText(message.text)
  return {
    message,
    writes,
    documentWrites,
    operations,
    deny(value) { denied = value },
    refuseSave(value) { refuseSave = value },
    async update(text, id = openedDocumentId) {
      document = { ...document, revision: document.revision + 1, payload: { text: `<p>${text}</p>` } }
      await page.evaluate(data => window.testApp.emitSocket('document.update', { data }), { id, node_kind: 'document', revision: document.revision })
    },
  }
}

async function openFromSearch(page) {
  await page.getByRole('button', { name: 'Search accessible documents', exact: true }).click()
  await page.getByLabel('Open document Off-list document', { exact: true }).click()
  await expect(page.locator('.chat-document-pane')).toContainText('document body')
}

test('an MCP form filters its table and inserts the displayed rows into the working document', async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 950 })
  const table = { title: 'Synthetic stock', columns: ['Site', 'Quantity'], rows: [['Lyon', 18], ['Lille', 52]] }
  const mcp = [{ id: 'result-a', source: 'Sample MCP', tool_name: 'stock', resource_uri: 'ui://stock/form.html', table }]
  const calls = []
  await page.route('**/api/chat/rooms/room-a/messages/message-a/mcp-apps/result-a', route => {
    const request = route.request()
    calls.push(request.method())
    if (request.method() === 'POST') {
      expect(request.postDataJSON()).toEqual({ arguments: { site: 'Lyon' } })
      return route.fulfill({ json: { ...table, rows: [['Lyon', 18]] } })
    }
    return route.fulfill({ json: { html: `
      <form><label>Site <select><option>Lyon</option><option>Lille</option></select></label>
      <button disabled>Apply</button></form>
      <script>
        const send = message => parent.postMessage({jsonrpc:'2.0', ...message}, '*')
        document.querySelector('form').onsubmit = event => {
          event.preventDefault()
          send({id:2, method:'tools/call', params:{name:'stock', arguments:{site:document.querySelector('select').value}}})
        }
        addEventListener('message', event => {
          if (event.data?.id !== 1) return
          send({method:'ui/notifications/initialized'})
          document.querySelector('button').disabled = false
        })
        send({id:1,method:'ui/initialize',params:{protocolVersion:'2026-01-26'}})
      </script>` } })
  })
  const state = await workspace(page, true, [], undefined, { mcp_presentations: mcp })
  const displayed = page.getByRole('table', { name: 'Synthetic stock' })
  await expect(displayed).toContainText('52')
  expect(calls).toEqual([])
  await page.getByRole('button', { name: 'Filter', exact: true }).click()
  const form = page.frameLocator('iframe[title="MCP result filters"]').frameLocator('iframe')
  await form.getByRole('button', { name: 'Apply' }).click()
  await expect(displayed).not.toContainText('Lille')
  await expect(displayed).toContainText('18')
  expect(calls).toEqual(['GET', 'POST'])
  await openFromSearch(page)
  await page.getByRole('button', { name: 'Insert into document', exact: true }).click()
  await expect.poll(() => state.documentWrites.at(-1)?.payload?.text).toContain('<table')
  const pane = page.locator('.chat-document-pane')
  await expect(pane).toContainText('Initial document body')
  await expect(pane.getByRole('table')).toContainText('Lyon')
  await expect(pane.getByRole('table')).not.toContainText('Lille')
  await pane.getByRole('button', { name: 'Close working document', exact: true }).click()
  await openFromSearch(page)
  await expect(pane.getByRole('table')).toContainText('18')
  let printHtml
  await page.route('**/api/documents/doc-b/export-pdf', route => {
    printHtml = route.request().postDataJSON().html
    return route.fulfill({ contentType: 'application/pdf', body: '%PDF-1.7\nfixture' })
  })
  const exported = page.waitForEvent('download')
  await pane.getByRole('button', { name: 'Export as PDF', exact: true }).click()
  await exported
  expect(printHtml).toContain('Lyon')
  expect(printHtml).toContain('18')
  expect(printHtml).not.toContain('Lille')
  expect(calls).toEqual(['GET', 'POST'])
})

async function linkedWorkspace(page, editable = true) {
  const ids = [1, 2, 3].map(index => `00000000-0000-4000-8000-00000000008${index}`)
  const content = `<p>Initial document body</p><p><a href="document://${ids[0]}">Open Beta</a></p><p><a href="document://${ids[2]}">Open Delta</a></p>`
  const state = await workspace(page, editable, [], content)
  const items = ['Beta', 'Gamma', 'Delta'].map((title, index) => ({
    ...documentFixture, id: ids[index], title, owner_agent_id: null, owner_user_id: 1,
    media_type: 'text/html', content_profile: 'document',
    payload: { text: `<p>${title} content</p>${index === 0 ? `<blockquote class="galaris-link-card"><p><a href="document://${ids[1]}"><strong>Open Gamma</strong></a></p><p>Card summary</p></blockquote>` : ''}` },
  }))
  const reads = []
  for (const item of items) await page.route(new RegExp(`/api/documents/${item.id}(?:\\?|$)`), route => {
    const actor = new URL(route.request().url()).searchParams.get('agent_id')
    reads.push({ id: item.id, actor })
    if (actor) return route.fulfill({ status: 403, json: { detail: 'Private document' } })
    return route.fulfill({ json: { item, agent_id: null } })
  })
  await openFromSearch(page)
  return { ...state, items, reads }
}

for (const width of [1600, 1024]) test(`chat document links and cards stay in the pane with local history at ${width}px`, async ({ page }, testInfo) => {
  await page.setViewportSize({ width, height: 1000 })
  const state = await linkedWorkspace(page)
  const pane = page.locator('.chat-document-pane')
  const title = pane.getByLabel('Title', { exact: true })
  const back = pane.getByRole('button', { name: 'Previous document', exact: true })
  const forward = pane.getByRole('button', { name: 'Next document', exact: true })
  await expect(back).toBeDisabled()
  await title.fill('Saved before navigating')
  await pane.getByRole('link', { name: 'Open Beta', exact: true }).click({ modifiers: ['Control'] })
  await expect(title).toHaveValue('Beta')
  expect(state.documentWrites.at(-1)).toMatchObject({ title: 'Saved before navigating' })
  await pane.getByRole('link', { name: 'Open Gamma', exact: true }).click({ modifiers: ['Control'] })
  await expect(title).toHaveValue('Gamma')
  await page.evaluate(() => window.history.back())
  await expect(title).toHaveValue('Beta')
  await back.focus(); await page.keyboard.press('Enter')
  await expect(title).toHaveValue('Off-list document')
  await page.evaluate(() => window.history.forward())
  await expect(title).toHaveValue('Beta')
  await back.click()
  await pane.getByRole('link', { name: 'Open Delta', exact: true }).click({ modifiers: ['Control'] })
  await expect(title).toHaveValue('Delta')
  await expect(forward).toBeDisabled()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  expect(await page.evaluate(() => window.testApp.router.currentRoute.value.fullPath)).toBe('/chat?room=room-a')
  expect(state.reads.every(read => read.actor === null)).toBe(true)
  await page.locator('.conversation-pane textarea').fill('Use this document')
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  await expect.poll(() => state.writes.length).toBe(1)
  expect(state.writes[0].object_uri).toBe('document://' + state.items[2].id)
  await pane.screenshot({ path: testInfo.outputPath('chat-document-history.png'), animations: 'disabled' })
  await pane.getByRole('button', { name: 'Close working document', exact: true }).click()
  await openFromSearch(page)
  await expect(back).toBeDisabled()
})

test('chat document navigation preserves drafts on failure and discards destinations after closing', async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 1000 })
  const state = await linkedWorkspace(page)
  const pane = page.locator('.chat-document-pane')
  const title = pane.getByLabel('Title', { exact: true })
  let mode = 'denied', release, started = false
  const gate = new Promise(resolve => { release = resolve })
  await page.route(new RegExp(`/api/documents/${state.items[0].id}(?:\\?|$)`), async route => {
    if (mode === 'denied') return route.fulfill({ status: 403, json: { detail: 'Access denied' } })
    started = true; await gate; return route.fallback()
  })
  state.refuseSave(true)
  await title.fill('Preserved draft')
  await pane.getByRole('link', { name: 'Open Beta', exact: true }).click({ modifiers: ['Control'] })
  await expect(pane.getByRole('status', { name: 'Automatic save failed', exact: true })).toBeVisible()
  await expect(title).toHaveValue('Preserved draft')
  expect(state.reads).toHaveLength(0)
  state.refuseSave(false)
  await pane.getByRole('link', { name: 'Open Beta', exact: true }).click({ modifiers: ['Control'] })
  await expect(page.getByText(/Access denied/).first()).toBeVisible()
  await expect(title).toHaveValue('Preserved draft')
  await expect(pane.getByRole('button', { name: 'Previous document', exact: true })).toBeDisabled()
  mode = 'late'
  await pane.getByRole('link', { name: 'Open Beta', exact: true }).click({ modifiers: ['Control'] })
  try {
    await expect.poll(() => started).toBe(true)
    await title.fill('Typed while loading')
    await pane.getByRole('button', { name: 'Close working document', exact: true }).click()
    await expect(pane).toHaveCount(0)
    expect(state.documentWrites.at(-1)).toMatchObject({ title: 'Typed while loading' })
  } finally { release() }
  await openFromSearch(page)
  await expect(title).toHaveValue('Off-list document')
  await expect(pane.getByRole('button', { name: 'Previous document', exact: true })).toBeDisabled()
  expect(await page.evaluate(() => window.testApp.router.currentRoute.value.fullPath)).toBe('/chat?room=room-a')
})

test('the contextual dialog action leaves the chat document and its history in place', async ({ page }) => {
  const state = await linkedWorkspace(page)
  const pane = page.locator('.chat-document-pane')
  await pane.getByRole('link', { name: 'Open Beta', exact: true }).click()
  await page.getByRole('button', { name: 'Open in a dialog', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByLabel('Title', { exact: true })).toHaveValue('Beta')
  await dialog.getByRole('link', { name: 'Open Gamma', exact: true }).click({ modifiers: ['Control'] })
  await expect(dialog.getByLabel('Title', { exact: true })).toHaveValue('Gamma')
  await expect(pane.getByLabel('Title', { exact: true })).toHaveValue('Off-list document')
  await expect(pane.getByRole('button', { name: 'Previous document', exact: true })).toBeDisabled()
  await dialog.getByRole('button', { name: 'Close', exact: true }).first().click()
  await expect(dialog).toHaveCount(0)
  expect(state.reads.every(read => read.actor === null)).toBe(true)
  expect(await page.evaluate(() => window.testApp.router.currentRoute.value.fullPath)).toBe('/chat?room=room-a')
})

test('chat navigation saves edits made during loading and ignores an older destination', async ({ page }) => {
  const state = await linkedWorkspace(page)
  const pane = page.locator('.chat-document-pane')
  const title = pane.getByLabel('Title', { exact: true })
  let release, started = false
  const gate = new Promise(resolve => { release = resolve })
  await page.route(new RegExp(`/api/documents/${state.items[0].id}(?:\\?|$)`), async route => {
    started = true; await gate; return route.fallback()
  })
  await pane.getByRole('link', { name: 'Open Beta', exact: true }).click({ modifiers: ['Control'] })
  try {
    await expect.poll(() => started).toBe(true)
    await title.fill('Edited before the newer destination')
    await pane.getByRole('link', { name: 'Open Delta', exact: true }).click({ modifiers: ['Control'] })
    await expect(title).toHaveValue('Delta')
    expect(state.documentWrites.at(-1)).toMatchObject({ title: 'Edited before the newer destination' })
  } finally { release() }
  await expect.poll(() => state.reads.some(read => read.id === state.items[0].id)).toBe(true)
  await expect(title).toHaveValue('Delta')
  await pane.getByRole('button', { name: 'Previous document', exact: true }).click()
  await expect(title).toHaveValue('Off-list document')
  await expect(pane.getByRole('button', { name: 'Previous document', exact: true })).toBeDisabled()
})

async function expectReadableSelection(row, label) {
  await expect(row).toHaveAttribute('aria-current', 'true')
  await expect.poll(() => row.evaluate((element, labelSelector) => {
    const luminance = color => {
      const channels = color.match(/[\d.]+/g).slice(0, 3).map(Number).map(value => {
        const channel = value / 255
        return channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4
      })
      return channels[0] * 0.2126 + channels[1] * 0.7152 + channels[2] * 0.0722
    }
    const foreground = luminance(getComputedStyle(element.querySelector(labelSelector)).color)
    const background = luminance(getComputedStyle(element).backgroundColor)
    return (Math.max(foreground, background) + 0.05) / (Math.min(foreground, background) + 0.05)
  }, label), { message: 'Selected labels must retain readable contrast when the theme changes' }).toBeGreaterThanOrEqual(4.5)
}

for (const editable of [true, false]) {
  test(`document selection, last cursor and visible passage survive composer focus (editable=${editable})`, async ({ page }) => {
    await page.setViewportSize({ width: 1600, height: 1000 })
    const state = await workspace(page, editable)
    await jsonRoute(page, '**/api/documents/doc-b', { item: {
      ...documentFixture, id: 'doc-b', title: 'Off-list document', media_type: 'text/html', content_profile: 'document',
      payload: { text: Array.from({ length: 100 }, (_, i) => `<p>Section ${i}: Initial document body with a distinct passage.</p>`).join('') },
    }, agent_id: null })
    await openFromSearch(page)
    const content = page.locator('.chat-document-pane [data-editor-surface]')
    const paragraph = content.locator('p').nth(50)
    await paragraph.scrollIntoViewIfNeeded()
    const box = await paragraph.evaluate(element => {
      const range = document.createRange()
      range.setStart(element.firstChild, 0); range.setEnd(element.firstChild, 10)
      const { x, y, width, height } = range.getBoundingClientRect()
      return { x, y, width, height }
    })
    await page.mouse.move(box.x + 1, box.y + box.height / 2)
    await page.mouse.down()
    await page.mouse.move(box.x + box.width - 1, box.y + box.height / 2, { steps: 8 })
    await page.mouse.up()
    await expect.poll(() => page.evaluate(() => window.getSelection().toString())).toBe('Section 50')
    const draft = page.locator('.conversation-pane textarea')
    await draft.fill('Improve this passage')
    await page.getByRole('button', { name: 'Post', exact: true }).click()
    await expect.poll(() => state.writes.length).toBe(1)
    expect(state.writes[0]).not.toHaveProperty('document_editor')
    const focus = JSON.parse(state.writes[0].context_text)
    expect(focus.selection.text).toBe('Section 50')
    expect(focus.cursor.before).toContain('Section 50')
    expect(focus.viewport.text).toContain('Section 50')
    expect(focus.viewport.text).not.toContain('Section 0:')
    expect(focus.viewport.text).not.toContain('Section 99:')

    await expect(draft).toHaveValue('')
    await content.focus()
    await paragraph.evaluate(element => {
      const selection = window.getSelection()
      selection.collapse(element.firstChild, 3)
      document.dispatchEvent(new Event('selectionchange'))
    })
    await draft.fill('Insert here')
    await page.getByRole('button', { name: 'Post', exact: true }).click()
    await expect.poll(() => state.writes.length).toBe(2)
    expect(JSON.parse(state.writes[1].context_text).selection).toBeNull()
    expect(JSON.parse(state.writes[1].context_text).cursor.offset).toBe(focus.selection.start + 3)

    const documentsHeader = page.locator('.sidebar-accordion-header').filter({ hasText: 'Documents' })
    if (await documentsHeader.getAttribute('aria-expanded') !== 'true') await documentsHeader.click()
    await page.getByLabel('Open document Test document', { exact: true }).click()
    await expect(content).toHaveText('Initial document body')
    await draft.fill('A different document')
    await page.getByRole('button', { name: 'Post', exact: true }).click()
    await expect.poll(() => state.writes.length).toBe(3)
    expect(JSON.parse(state.writes[2].context_text).selection).toBeNull()
    expect(JSON.parse(state.writes[2].context_text).cursor).toBeNull()
  })
}

test('document attention bounds long selections and clears positions after a remote replacement', async ({ page }) => {
  const state = await workspace(page, false)
  await openFromSearch(page)
  const content = page.locator('.chat-document-pane [data-editor-surface]')
  await state.update('Long passage '.repeat(307) + 'abcdefgh😀' + 'Long passage '.repeat(700))
  await expect(content).toContainText('Long passage')
  const renderedLength = (await content.textContent()).length
  await content.evaluate(element => {
    const range = document.createRange()
    range.selectNodeContents(element)
    const selection = window.getSelection()
    selection.removeAllRanges(); selection.addRange(range)
    document.dispatchEvent(new Event('selectionchange'))
  })
  const draft = page.locator('.conversation-pane textarea')
  await draft.fill('Summarize the selection')
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  await expect.poll(() => state.writes.length).toBe(1)
  expect(JSON.parse(state.writes[0].context_text).selection).toMatchObject({ start: 0, end: renderedLength, truncated: true })
  expect(JSON.parse(state.writes[0].context_text).selection.text).toHaveLength(3999)
  expect(JSON.parse(state.writes[0].context_text).selection.text.isWellFormed()).toBe(true)
  expect(JSON.parse(state.writes[0].context_text).viewport.text.length).toBeLessThanOrEqual(6000)
  await state.update('Replacement from a collaborator')
  await expect(content).toHaveText('Replacement from a collaborator')
  await draft.fill('Review the replacement')
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  await expect.poll(() => state.writes.length).toBe(2)
  expect(JSON.parse(state.writes[1].context_text).selection).toBeNull()
  expect(JSON.parse(state.writes[1].context_text).cursor).toBeNull()
  expect(JSON.parse(state.writes[1].context_text).revision).toBeGreaterThan(JSON.parse(state.writes[0].context_text).revision)
})

test('chat reports the historical revision on display and returns to the live revision', async ({ page }) => {
  const state = await workspace(page, false)
  const version = { revision: 1, document_format: 'text', format_version: 1, media_type: 'text/html',
    author_agent_id: null, author_user_id: null, created_at: '2026-09-01T12:00:00Z' }
  await jsonRoute(page, '**/api/documents/doc-b/content-revisions?*', {
    items: [version], total: 1, limit: 50, offset: 0, has_more: false,
  })
  await jsonRoute(page, '**/api/documents/doc-b/content-revisions/1', { ...version, content: '<p>Earlier content</p>' })
  await jsonRoute(page, '**/api/documents/doc-b/content-revisions/1/diff', {
    revision: 1, current_revision: 3, additions: 0, deletions: 0, hunks: [],
  })
  await openFromSearch(page)
  await page.getByRole('button', { name: 'Open content history', exact: true }).click()
  await page.getByRole('button', { name: 'Preview', exact: true }).click()
  await expect(page.getByText('Earlier content', { exact: true })).toBeVisible()
  const draft = page.locator('.conversation-pane textarea')
  await draft.fill('Review this saved version')
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  await expect.poll(() => state.writes.length).toBe(1)
  expect(JSON.parse(state.writes[0].context_text)).toMatchObject({ revision: 1, surface: 'history', document_format: 'text' })
  await page.getByRole('button', { name: 'Back to document', exact: true }).click()
  await draft.fill('Review the current version')
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  await expect.poll(() => state.writes.length).toBe(2)
  expect(JSON.parse(state.writes[1].context_text).revision).toBe(3)
  expect(JSON.parse(state.writes[1].context_text).surface).not.toBe('history')
})

  // Source-view attention is retired with document Source. The preceding scenarios
  // cover rendered selections, cursor bounds and stale attention after replacement.

test('document dialogs cover the split editor toolbar and keep their own formatting usable', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  await workspace(page)
  await page.route('**/api/documents/doc-a', route => route.request().method() === 'PATCH'
    ? route.fulfill({ json: { ...documentFixture, ...route.request().postDataJSON(), revision: 4, lock_version: 4 } })
    : route.fallback())
  await jsonRoute(page, '**/api/documents/doc-b', { item: {
    ...documentFixture, id: 'doc-b', title: 'Off-list document', media_type: 'text/html', content_profile: 'document',
    payload: { text: '<p>Initial document body</p>'.repeat(60) },
  }, agent_id: null })
  await openFromSearch(page)
  await expect(page.getByLabel('Open document Test document', { exact: true })).toBeVisible()
  const background = page.locator('.chat-document-pane')
  const toolbar = background.getByRole('toolbar', { name: 'Content', exact: true })
  const dialog = page.getByRole('dialog')
  await background.locator('.chat-document-content').evaluate(element => { element.scrollTop = 650 })
  await expect(toolbar).toBeInViewport()
  for (let attempt = 0; attempt < 2; attempt += 1) {
    await page.getByRole('button', { name: 'Open document Test document in a dialog', exact: true }).click()
    await expect(dialog.locator('[data-editor-surface]')).toBeVisible()
    await expect(page.getByLabel('Open document Test document', { exact: true })).toHaveAttribute('aria-current', 'true')
    // Hit testing proves that the dialog or its backdrop covers the background toolbar.
    await expect.poll(() => toolbar.evaluate(element => {
      const box = element.getBoundingClientRect()
      const hit = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2)
      return Boolean(hit?.closest('.q-dialog'))
    })).toBe(true)
    const editor = dialog.locator('[data-editor-surface]')
    await editor.click()
    await dialog.getByRole('button', { name: 'Style', exact: true }).click()
    await page.getByRole('menuitemradio', { name: 'Heading 2', exact: true }).click()
    await expect(editor.locator('h2')).toContainText('Initial document body')
    await page.locator('.q-dialog__backdrop').click({ position: { x: 2, y: 2 } })
    await expect(dialog).toHaveCount(0)
    await expect(page.getByLabel('Open document Test document', { exact: true })).not.toHaveAttribute('aria-current', 'true')
    await expect(background.locator('[data-editor-surface]')).toContainText('Initial document body')
    await toolbar.getByRole('button', { name: 'Bold', exact: true }).click()
  }
})

for (const width of [1440, 390]) {
  test(`document_show opens and reopens the current room's document at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 })
    await workspace(page)
    const draft = page.locator('.conversation-pane textarea')
    await draft.fill('Keep my message')
    const show = roomId => page.evaluate(room_id => window.testApp.emitSocket('chat.document_show', {
      data: { room_id, document_id: 'doc-a' },
    }), roomId)
    const documentRow = page.getByLabel('Open document Test document', { exact: true })
    await show('other-room')
    await expect(page.locator('.chat-document-pane')).toHaveCount(0)
    await expect(page.getByRole('dialog')).toHaveCount(0)
    for (const dark of [false, true, false]) {
      await page.evaluate(dark => window.testApp.dark(dark), dark)
      await show('room-a')
      const viewer = width < 1024 ? page.getByRole('dialog') : page.locator('.chat-document-pane')
      await expect(viewer).toContainText('Initial document body')
      await expect(documentRow).toHaveAttribute('aria-current', 'true')
      await expectReadableSelection(documentRow, '.q-item__label')
      await expectReadableSelection(page.locator('.room-item[aria-current="true"]'), '.room-agent-name')
      await viewer.getByRole('button', { name: width < 1024 ? 'Close' : 'Close working document', exact: true }).click()
      await expect(viewer).toHaveCount(0)
      await expect(documentRow).not.toHaveAttribute('aria-current', 'true')
    }
    await expect(draft).toHaveValue('Keep my message')
  })
}

test('document_show saves an existing draft before opening another document', async ({ page }) => {
  const state = await workspace(page)
  await openFromSearch(page)
  await page.locator('.chat-document-pane [data-editor-surface]').fill('Preserve this edit')
  await page.evaluate(() => window.testApp.emitSocket('chat.document_show', {
    data: { room_id: 'room-a', document_id: 'doc-a' },
  }))
  await expect.poll(() => state.documentWrites.length).toBeGreaterThan(0)
  expect(state.documentWrites.at(-1).payload.text).toContain('Preserve this edit')
  await expect(page.locator('.chat-document-pane')).toContainText('Test document')
})

test('document_show cannot switch rooms while waiting for a document save', async ({ page }) => {
  await workspace(page)
  await openFromSearch(page)
  let release
  await page.route('**/api/documents/doc-b', async route => {
    if (route.request().method() !== 'PATCH') return route.fallback()
    await new Promise(resolve => { release = resolve })
    return route.fulfill({ json: { ...documentFixture, id: 'doc-b', title: 'Off-list document',
      ...route.request().postDataJSON(), revision: 4, lock_version: 4 } })
  })
  await page.locator('.chat-document-pane [data-editor-surface]').fill('Save before switching')
  await page.evaluate(() => window.testApp.emitSocket('chat.document_show', {
    data: { room_id: 'room-a', document_id: 'doc-a' },
  }))
  await expect.poll(() => Boolean(release)).toBeTruthy()
  await page.evaluate(() => window.testApp.patchStore('app/chat/stores/chat.ts', 'useChatStore', {
    selectedRoom: null,
  }))
  release()
  await expect(page.locator('.chat-document-pane')).toHaveCount(0)
  await expect(page.getByRole('dialog')).toHaveCount(0)
})

test('browser conversation navigation keeps a document draft when saving fails and retries after recovery', async ({ page }) => {
  const state = await workspace(page)
  const room = { id: 'room-b', label: 'Other conversation', agent_id: 7, agent_name: 'Alice',
    agent_active: false, source: null, writable: true, members: [], muted: false, archived: false,
    unread_count: 0, conversation_type: 'text' }
  await jsonRoute(page, '**/api/chat/rooms/room-b', room)
  await jsonRoute(page, '**/api/chat/rooms/room-b/messages?*', { items: [], total: 0 })
  await jsonRoute(page, '**/api/chat/rooms/room-b/activity?*', { items: [], total: 0 })
  await jsonRoute(page, '**/api/chat/rooms/room-b/commands', { commands: [] })
  await jsonRoute(page, '**/api/chat/rooms/room-b/speech/status*', { available_agent_ids: [] })
  await page.evaluate(() => window.testApp.navigate('/chat?room=room-b'))
  await expect(page.locator('.conversation-title')).toHaveText('Other conversation')
  await page.evaluate(() => window.testApp.navigate('/chat?room=room-a'))
  await expect(page.locator('.conversation-title')).toHaveText('Document conversation')
  await openFromSearch(page)
  const title = page.locator('.chat-document-pane').getByLabel('Title', { exact: true })
  state.refuseSave(true)
  await title.fill('Document draft before changing conversation')
  await page.evaluate(() => window.history.back())
  await expect(page.getByText('Automatic save failed', { exact: true }).first()).toBeVisible()
  await expect(title).toHaveValue('Document draft before changing conversation')
  await expect(page).toHaveURL(/\/chat\?room=room-a$/)
  await expect(page.locator('.conversation-title')).toHaveText('Document conversation')
  state.refuseSave(false)
  await page.evaluate(() => window.history.back())
  await expect(page.locator('.conversation-title')).toHaveText('Other conversation')
  await expect(page.locator('.chat-document-pane')).toHaveCount(0)
  expect(state.documentWrites.at(-1)).toMatchObject({ title: 'Document draft before changing conversation' })
})

test('document_show respects denied access and leaves the chat usable', async ({ page }) => {
  const state = await workspace(page, false)
  state.deny(true)
  await page.evaluate(() => window.testApp.emitSocket('chat.document_show', {
    data: { room_id: 'room-a', document_id: 'doc-a' },
  }))
  await expect(page.locator('.chat-document-pane').getByRole('button', { name: 'Retry', exact: true })).toBeVisible()
  await expect(page.locator('.chat-document-pane')).not.toContainText('Initial document body')
  await expect(page.locator('.conversation-pane textarea')).toBeEditable()
})

for (const [width, editable, mode] of [[1440, true, undefined], [1440, true, 'split'], [1440, true, 'dialog'], [390, true, 'split'], [390, true, 'dialog'], [1440, false, 'split']]) {
  test(`document previews respect the ${mode ?? 'default'} preference at ${width}px (editable: ${editable})`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 })
    const state = await workspace(page, editable)
    await page.evaluate(mode => window.testApp.auth.$patch({ user: { document_open_mode: mode } }), mode)
    const id = '00000000-0000-0000-0000-000000000001'
    await jsonRoute(page, '**/api/documents/icons/resolve', { [id]: 'emoji:1F680' })
    await jsonRoute(page, '**/api/documents/tag-icons', [])
    const uri = `document://${id}`
    state.message.text = uri
    let document = { ...documentFixture, id, title: 'Preview document', media_type: 'text/html', content_profile: 'document', payload: { text: '<p>Document from the message</p>' } }
    await jsonRoute(page, '**/api/chat/rooms/room-a/messages/message-a/previews*', [{
      uri, kind: 'document', title: document.title, description: 'Document from the message', subtitle: '',
      media_type: 'text/html', image_available: false, download_available: false, open_mode: 'internal', metadata: {},
    }])
    const documentRoute = route => {
      if (['PATCH', 'PUT'].includes(route.request().method())) {
        document = { ...document, ...route.request().postDataJSON(), revision: document.revision + 1, lock_version: document.lock_version + 1 }
        state.operations.push('save')
        return route.fulfill({ json: document })
      }
      return route.fulfill({ json: route.request().url().includes('/items/') ? document : { item: document, agent_id: 7 } })
    }
    await page.route(new RegExp(`/api/documents/${id}(?:\\?.*)?$`), documentRoute)
    await page.route(`**/api/memory/items/${id}*`, documentRoute)
    await page.evaluate(({ uri, message }) => window.testApp.patchStore(
      'app/chat/stores/chat.ts', 'useChatStore', { messages: [{ ...message, text: uri }] },
    ), { uri, message: state.message })
    const card = page.locator('.resource-preview-card').filter({ hasText: 'Preview document' })
    const documentIcon = card.getByRole('button', { name: 'Icon for document Preview document', exact: true })
    await expect(documentIcon).toContainText('🚀')
    await documentIcon.click()
    await expect(page.getByLabel('Search icons', { exact: true })).toBeVisible()
    await expect(page.locator('.chat-document-pane')).toHaveCount(0)
    await page.keyboard.press('Escape')
    await expect(page.getByLabel('Search icons', { exact: true })).toHaveCount(0)
    await expect(card).toBeVisible()
    const action = card.getByRole('button', { name: 'Open in co-editing', exact: true })
    if (!editable || width < 1024) {
      await expect(action).toHaveCount(0)
      await card.locator('.resource-preview-main').click()
      await expect(page.getByRole('dialog')).toContainText('Document from the message')
      await expect(page.locator('.chat-document-pane')).toHaveCount(0)
      await expect(page.getByRole('separator', { name: 'Resize chat and document', exact: true })).toHaveCount(0)
      return
    }
    const draft = page.locator('.conversation-pane textarea')
    await draft.fill('Review our document')
    await card.locator('.resource-preview-main').click()
    if (mode === 'dialog') {
      await expect(page.getByRole('dialog')).toContainText('Document from the message')
      await expect(page.locator('.chat-document-pane')).toHaveCount(0)
      await page.getByRole('dialog').getByRole('button', { name: 'Close', exact: true }).click()
      await action.press('Enter')
    }
    const pane = page.locator('.chat-document-pane')
    await expect(pane).toContainText('Document from the message')
    await expect(page.getByRole('dialog')).toHaveCount(0)
    await card.hover()
    await card.locator('.resource-preview-actions').getByRole('button', { name: 'Show preview of Preview document', exact: true }).click()
    await expect(page.getByRole('dialog')).toContainText('Document from the message')
    await page.getByRole('dialog').getByRole('button', { name: 'Close', exact: true }).click()
    await expect(draft).toHaveValue('Review our document')
    const editor = pane.locator('[data-editor-surface]')
    await expect(editor).toBeEditable()
    await editor.fill('Edited from its preview')
    await page.getByRole('button', { name: 'Post', exact: true }).click()
    await expect.poll(() => state.writes.length).toBe(1)
    expect(document.payload.text).toContain('Edited from its preview')
    expect(state.operations.indexOf('save')).toBeLessThan(state.operations.indexOf('message'))
    expect(state.writes[0]).toMatchObject({ object_uri: 'document://' + id })
  })
}

test('reading the saved document leaves an existing editor draft intact', async ({ page }) => {
  await workspace(page, false)
  const draft = { owner: 'agent:7', title: 'Unsaved title', folder: '', content: '<p>Private unsaved draft</p>', keywords: [], globalAccess: 0, sharing: {} }
  const key = 'galaris:document-draft:null:doc-b'
  const saved = JSON.stringify({ revision: 3, draft, base: { ...draft, content: '<p>Initial document body</p>' } })
  await page.evaluate(({ key, saved }) => sessionStorage.setItem(key, saved), { key, saved })
  await openFromSearch(page)
  await expect(page.locator('.chat-document-pane')).not.toContainText('Private unsaved draft')
  await page.getByRole('button', { name: 'Close working document' }).click()
  expect(await page.evaluate(key => sessionStorage.getItem(key), key)).toBe(saved)
})

test('mobile document search opens a dialog and leaves the chat without an integrated document', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const state = await workspace(page)
  const draft = page.locator('.conversation-pane textarea')
  await draft.fill('Keep the mobile conversation')
  await page.getByRole('button', { name: 'Details', exact: true }).click()
  await page.getByRole('button', { name: 'Search accessible documents', exact: true }).click()
  await page.getByLabel('Open document Off-list document', { exact: true }).click()
  const dialog = page.getByRole('dialog')
  await expect(dialog).toHaveCount(1)
  await expect(dialog).toContainText('Initial document body')
  await expect(page.locator('.chat-document-pane')).toHaveCount(0)
  await expect(page.getByRole('button', { name: /^Chat and document/ })).toHaveCount(0)
  await dialog.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(dialog).toHaveCount(0)
  await expect(draft).toHaveValue('Keep the mobile conversation')
  await expect(page.getByRole('button', { name: /^(Collapse|Open) conversations and linked items$/ })).toHaveCount(0)
  await page.getByRole('button', { name: 'Details', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Back to conversation', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Back to conversation', exact: true }).click()
  await expect(draft).toHaveValue('Keep the mobile conversation')
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  await expect.poll(() => state.writes.length).toBe(1)
  expect(state.writes[0]).not.toHaveProperty('object_uri')
})

test('the full document editor saves changes before sending its visible reference and stops sending it after closing', async ({ page }) => {
  const state = await workspace(page)
  await openFromSearch(page)
  const pane = page.locator('.chat-document-pane')
  await expect(pane.getByRole('textbox', { name: 'Title', exact: true })).toBeEditable()
  const content = pane.locator('[data-editor-surface]')
  await expect(content).toBeEditable()
  await content.fill('Document edited from the conversation')
  const draft = page.locator('.conversation-pane textarea')
  await draft.fill('Look at the displayed document')
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  await expect.poll(() => state.writes.length).toBe(1)
  expect(state.documentWrites.at(-1).payload.text).toContain('Document edited from the conversation')
  expect(state.operations.indexOf('save')).toBeLessThan(state.operations.indexOf('message'))
  expect(state.writes[0]).toMatchObject({ text: 'Look at the displayed document', object_uri: 'document://doc-b' })
  await page.getByRole('button', { name: 'Search accessible documents', exact: true }).click()
  await page.getByLabel('Open document Off-list document', { exact: true }).click()
  await draft.fill('Still looking at the same document')
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  await expect.poll(() => state.writes.length).toBe(2)
  expect(state.writes[1]).toMatchObject({ object_uri: 'document://doc-b' })
  await page.getByRole('button', { name: 'Close working document' }).click()
  await expect(pane).toHaveCount(0)
  await draft.fill('Continue without a document')
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  await expect.poll(() => state.writes.length).toBe(3)
  expect(state.writes[2]).not.toHaveProperty('object_uri')
})

test('a failed document save preserves the chat draft until saving succeeds', async ({ page }) => {
  const state = await workspace(page)
  await openFromSearch(page)
  let failSave = true
  await page.route('**/api/documents/doc-b', route => {
    if (failSave && route.request().method() === 'PATCH') {
      return route.fulfill({ status: 500, json: { detail: 'Save unavailable' } })
    }
    return route.fallback()
  })
  await page.locator('.chat-document-pane [data-editor-surface]').fill('Keep this document edit')
  const draft = page.locator('.conversation-pane textarea')
  await draft.fill('Keep this message until the document is saved')
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  await expect(page.locator('.q-notification')).toBeVisible()
  await expect(draft).toHaveValue('Keep this message until the document is saved')
  expect(state.writes).toHaveLength(0)
  failSave = false
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  await expect.poll(() => state.writes.length).toBe(1)
  expect(state.documentWrites.at(-1).payload.text).toContain('Keep this document edit')
  expect(state.writes[0]).toMatchObject({ text: 'Keep this message until the document is saved', object_uri: 'document://doc-b' })
  await expect(draft).toHaveValue('')
})

test('a late response from the previous document cannot overwrite the selected document', async ({ page }) => {
  await workspace(page)
  await openFromSearch(page)
  let release
  await page.route('**/api/documents/doc-b', async route => {
    await new Promise(resolve => { release = resolve })
    await route.fulfill({ json: { item: { ...documentFixture, id: 'doc-b', payload: { text: 'Late private body' } }, agent_id: null } })
  })
  await page.evaluate(() => window.testApp.emitSocket('document.update', { data: { id: 'doc-b', node_kind: 'document', revision: 4 } }))
  await expect.poll(() => Boolean(release)).toBeTruthy()
  await expect(page.getByLabel('Open document Test document', { exact: true })).toBeVisible()
  await page.getByLabel('Open document Test document', { exact: true }).click()
  await expect(page.locator('.chat-document-pane')).toContainText('Initial document body')
  release()
  await expect(page.locator('.chat-document-pane')).not.toContainText('Late private body')
  await expect(page.locator('.chat-document-pane')).toContainText('Test document')
  await page.evaluate(() => window.testApp.patchStore('app/chat/stores/chat.ts', 'useChatStore', { viewerAgentId: 99 }))
  await expect(page.locator('.chat-document-pane')).toHaveCount(0)
})

test('layout and viewport changes preserve both contents, draft and updates with the desktop sidebar visible', async ({ page }, testInfo) => {
  const state = await workspace(page)
  await openFromSearch(page)
  const draft = page.locator('.conversation-pane textarea')
  await draft.fill('Keep this draft through layout changes')
  for (const width of [1440, 1024, 1023, 390, 1200]) {
    await page.setViewportSize({ width, height: 900 })
    await expect(page.locator('.sidebar-mobile-toolbar')).toHaveCount(width < 1024 ? 1 : 0)
    await expect(page.getByRole('button', { name: /^(Collapse|Open) conversations and linked items$/ })).toHaveCount(0)
    if (width < 1024) {
      await expect(page.locator('.chat-document-pane')).toHaveCount(0)
      await expect(page.getByRole('separator', { name: 'Resize chat and document', exact: true })).toHaveCount(0)
      await expect(page.getByRole('button', { name: /^Chat and document/ })).toHaveCount(0)
      await state.update('Updated document body')
      await expect(page.getByRole('dialog')).toContainText('Updated document body')
      await expect(draft).toHaveValue('Keep this draft through layout changes')
      continue
    }
    await expect(page.getByRole('dialog')).toHaveCount(0)
    for (const layout of ['stacked', 'side by side']) {
      await page.locator('.chat-document-toolbar').getByRole('button', { name: `Chat and document ${layout}` }).click()
      await expect(page.locator('#chat-sidebar-content')).toBeVisible()
      await state.update('Updated document body')
      await expect(page.locator('.chat-document-pane')).toContainText('Updated document body')
      await visibleTogether(page)
      await expect(draft).toHaveValue('Keep this draft through layout changes')
    }
    await page.screenshot({ path: testInfo.outputPath(`workspace-${width}.png`) })
  }
  await page.setViewportSize({ width: 1440, height: 900 })
  await expect(page.getByRole('separator', { name: 'Resize chat and document', exact: true })).toHaveAttribute('aria-orientation', 'vertical')
  await visibleTogether(page)
  await page.getByRole('button', { name: 'Close working document' }).click()
  await expect(draft).toHaveValue('Keep this draft through layout changes')
  await openFromSearch(page)
})

for (const width of [1440, 1024]) {
  for (const layout of ['side by side', 'stacked']) {
    test(`the ${layout} divider resizes both panes and preserves editing at ${width}px`, async ({ page }, testInfo) => {
      await page.setViewportSize({ width, height: 900 })
      await workspace(page)
      await openFromSearch(page)
      await page.getByRole('button', { name: `Chat and document ${layout}` }).click()
      const separator = page.getByRole('separator', { name: 'Resize chat and document', exact: true })
      const stacked = layout === 'stacked' || width === 1024
      await expect(separator).toHaveAttribute('aria-orientation', stacked ? 'horizontal' : 'vertical')
      const draft = page.locator('.conversation-pane textarea')
      await draft.fill('Keep this chat draft while resizing')
      const editor = page.locator('.chat-document-pane [data-editor-surface]')
      await editor.fill('Keep editing this document while resizing\n'.repeat(80))
      const dimension = async () => {
        const bounds = await page.locator('.conversation-pane').boundingBox()
        return stacked ? bounds.height : bounds.width
      }
      const initial = await dimension()
      await page.locator('.chat-document-content').evaluate(element => { element.scrollTop = 650 })
      const handle = await separator.boundingBox()
      const start = { x: handle.x + handle.width / 2, y: handle.y + handle.height / 2 }
      const end = { x: start.x + (stacked ? 0 : -60), y: start.y + (stacked ? 60 : 0) }
      if (width === 1024) {
        const touch = await page.context().newCDPSession(page)
        await touch.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [start] })
        await touch.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [end] })
        await touch.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
        await touch.detach()
      } else {
        await page.mouse.move(start.x, start.y)
        await page.mouse.down()
        await page.mouse.move(end.x, end.y, { steps: 6 })
        await page.mouse.up()
      }
      if (stacked) await expect.poll(dimension).toBeGreaterThan(initial + 25)
      else await expect.poll(dimension).toBeLessThan(initial - 25)
      const toolbar = page.locator('.chat-document-pane').getByRole('toolbar', { name: 'Content', exact: true })
      await expect.poll(() => toolbar.evaluate(element => {
        const toolbar = element.getBoundingClientRect()
        const editor = element.closest('.tiptap-galaris-editor').getBoundingClientRect()
        return Math.max(Math.abs(toolbar.left - editor.left), Math.abs(toolbar.right - editor.right))
      })).toBeLessThanOrEqual(1)
      const dragged = await dimension()
      await separator.press(stacked ? 'ArrowUp' : 'ArrowRight')
      if (stacked) await expect.poll(dimension).toBeLessThan(dragged)
      else await expect.poll(dimension).toBeGreaterThan(dragged)
      const resized = await dimension()
      await page.getByRole('button', { name: `Chat and document ${layout === 'stacked' ? 'side by side' : 'stacked'}` }).click()
      await page.getByRole('button', { name: `Chat and document ${layout}` }).click()
      await expect.poll(dimension).toBeCloseTo(resized, 0)
      await expect(draft).toHaveValue('Keep this chat draft while resizing')
      await expect(editor).toContainText('Keep editing this document while resizing')
      await expect(editor).toBeEditable()
      if (!stacked) {
        await separator.press('End')
        await expect.poll(async () => (await page.locator('.chat-document-pane').boundingBox()).width).toBeGreaterThanOrEqual(560)
        await expect(editor).toHaveAttribute('data-document-layout', 'full')
      }
      await page.screenshot({ path: testInfo.outputPath('resized-workspace.png') })
    })
  }
}

test('denied document and reconnect recover authorized current content while chat remains usable', async ({ page }) => {
  const state = await workspace(page)
  await openFromSearch(page)
  await page.locator('.conversation-pane textarea').fill('Draft survives connection loss')
  state.deny(true)
  await state.update('Denied document body')
  await expect(page.locator('.chat-document-pane')).not.toContainText('Initial document body')
  await expect(page.locator('.chat-document-pane').getByRole('button', { name: 'Retry', exact: true })).toBeVisible()
  state.deny(false)
  await page.evaluate(() => window.testApp.emitSocket('connect'))
  await expect(page.locator('.chat-document-pane')).toContainText('Denied document body')
  await expect(page.locator('.conversation-pane textarea')).toHaveValue('Draft survives connection loss')
  await page.evaluate(() => window.testApp.emitSocket('document.delete', { data: { id: 'doc-b', node_kind: 'document' } }))
  await expect(page.locator('.chat-document-pane')).toHaveCount(0)
  await expect(page.locator('.conversation-pane textarea')).toBeEditable()
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  await expect.poll(() => state.writes.length).toBe(1)
  expect(state.writes[0]).not.toHaveProperty('object_uri')
})

for (const surface of ['desktop', 'mobile', 'dialog']) {
  for (const deletion of ['editor', 'realtime']) {
    test(`${deletion} deletion removes the working document and closes its ${surface} view`, async ({ page }) => {
      await page.setViewportSize({ width: surface === 'mobile' ? 390 : 1440, height: 900 })
      const state = await workspace(page, true, [{ id: 'doc-b', label: 'Off-list document', uri: 'document://doc-b' }])
      const draft = page.locator('.conversation-pane textarea')
      await draft.fill('Keep this message after deletion')
      if (surface === 'mobile') await page.getByRole('button', { name: 'Details', exact: true }).click()
      const row = page.getByLabel('Open document Test document', { exact: true })
      if (surface === 'dialog') await page.getByRole('button', { name: 'Open document Test document in a dialog', exact: true }).click()
      else await row.click()
      const viewer = surface === 'desktop' ? page.locator('.chat-document-pane') : page.locator('.conversation-document-dialog')
      await expect(viewer).toContainText('Initial document body')

      // A pending list read contains the old document even after successful deletion.
      let releaseList
      const pendingList = new Promise(resolve => { releaseList = resolve })
      await page.route('**/api/chat/rooms/room-a/documents?*', async route => {
        await pendingList
        await route.fulfill({ json: { items: [
          { id: 'doc-a', label: 'Test document', uri: 'document://doc-a' },
          { id: 'doc-b', label: 'Remaining document', uri: 'document://doc-b' },
        ], total: 2 } })
      })
      const listRequest = page.waitForRequest(request => request.url().includes('/rooms/room-a/documents?'))
      await page.evaluate(() => window.testApp.emitSocket('document.update', { data: { id: 'doc-a', node_kind: 'document', revision: 3 } }))
      await listRequest
      if (deletion === 'editor') {
        let refused = surface === 'desktop'
        await page.route(/\/api\/documents\/doc-a(?:\?.*)?$/, route => {
          if (route.request().method() !== 'DELETE') return route.fallback()
          return route.fulfill(refused ? { status: 403, json: { detail: 'Deletion refused' } } : { json: {} })
        })
        await viewer.getByRole('button', { name: 'Delete document', exact: true }).click()
        const confirm = page.getByRole('dialog').filter({ hasText: 'Permanently delete “Test document”' })
        if (refused) {
          await confirm.getByRole('button', { name: 'Delete document', exact: true }).click()
          await expect(page.getByText('Unable to delete the document.', { exact: true })).toBeVisible()
          await expect(viewer).toContainText('Initial document body')
          await expect(row).toHaveCount(1)
          refused = false
        }
        await confirm.getByRole('button', { name: 'Delete document', exact: true }).click()
      } else {
        await page.evaluate(() => window.testApp.emitSocket('document.delete', { data: { id: 'doc-a', node_kind: 'document' } }))
      }
      await expect(viewer).toHaveCount(0)
      await expect(row).toHaveCount(0)
      // Repeated notifications and stale API results cannot restore the deleted entry.
      const listResponse = page.waitForResponse(response => response.url().includes('/rooms/room-a/documents?'))
      await page.evaluate(() => window.testApp.emitSocket('document.delete', { data: { id: 'doc-a', node_kind: 'document' } }))
      releaseList()
      await listResponse
      await expect(page.getByLabel('Open document Remaining document', { exact: true })).toHaveCount(1)
      await expect(row).toHaveCount(0)
      await expect(draft).toHaveValue('Keep this message after deletion')
      await page.getByRole('button', { name: 'Post', exact: true }).click()
      await expect.poll(() => state.writes.length).toBe(1)
      expect(state.writes[0]).not.toHaveProperty('object_uri')
    })
  }
}

test('an off-list deletion cannot reappear through a pending document list response', async ({ page }) => {
  await jsonRoute(page, '**/api/documents/doc-c?*', { item: { ...documentFixture, id: 'doc-c', title: 'Surviving new document' }, agent_id: 7 })
  await workspace(page)
  await expect(page.getByLabel('Open document Test document', { exact: true })).toBeVisible()
  let releaseList
  const pending = new Promise(resolve => { releaseList = resolve })
  await page.route('**/api/chat/rooms/room-a/documents?*', async route => {
    await pending
    await route.fulfill({ json: { items: [
      { id: 'doc-a', label: 'Test document', uri: 'document://doc-a' },
      { id: 'doc-b', label: 'Deleted before arrival', uri: 'document://doc-b' },
      { id: 'doc-c', label: 'Surviving new document', uri: 'document://doc-c' },
    ], total: 3 } })
  })
  const request = page.waitForRequest(url => url.url().includes('/rooms/room-a/documents?'))
  await page.evaluate(() => window.testApp.emitSocket('document.update', { data: { id: 'doc-a', node_kind: 'document', revision: 3 } }))
  await request
  await page.evaluate(() => window.testApp.emitSocket('document.delete', { data: { id: 'doc-b', node_kind: 'document' } }))
  releaseList()
  await expect(page.getByLabel('Open document Surviving new document', { exact: true })).toBeVisible()
  await expect(page.getByLabel('Open document Deleted before arrival', { exact: true })).toHaveCount(0)
})

test('creation cancellation and rejection preserve chat without opening a fictitious document', async ({ page }) => {
  await workspace(page)
  await page.locator('.conversation-pane textarea').fill('Keep draft')
  await expect(page.getByLabel('Open document Test document', { exact: true })).toBeVisible()
  const header = page.locator('.sidebar-accordion-header').filter({ hasText: 'Documents' })
  await header.click()
  await expect(header).toHaveAttribute('aria-expanded', 'false')
  await header.getByRole('button', { name: 'Create document', exact: true }).click()
  await expect(header).toHaveAttribute('aria-expanded', 'false')
  await page.getByRole('textbox', { name: 'Title', exact: true }).fill('Cancelled')
  await page.getByRole('button', { name: 'Cancel', exact: true }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page.locator('.chat-document-pane')).toHaveCount(0)
  await page.route('**/api/chat/rooms/room-a/documents', route => route.fulfill({ status: 403, json: { detail: 'Creation forbidden' } }))
  await page.getByRole('button', { name: 'Create document', exact: true }).click()
  await page.getByRole('textbox', { name: 'Title', exact: true }).fill('Rejected')
  await page.getByRole('dialog').getByRole('button', { name: 'Create document', exact: true }).click()
  await expect(page.getByText('Creation forbidden')).toBeVisible()
  await expect(page.locator('.chat-document-pane')).toHaveCount(0)
  await expect(page.locator('.conversation-pane textarea')).toHaveValue('Keep draft')
})

test('search errors and empty results stay explicit and late results cannot replace a new search', async ({ page }) => {
  await workspace(page)
  let release
  await page.route('**/api/documents/library', async route => {
    const { query } = route.request().postDataJSON()
    if (query === 'old') {
      await new Promise(resolve => { release = resolve })
      return route.fulfill({ json: { entries: [{ item: { id: 'old-document', title: 'Obsolete result' } }], total: 1 } })
    }
    if (query === 'error') return route.fulfill({ status: 500, json: { detail: 'Search unavailable' } })
    return route.fulfill({ json: { entries: [], total: 0 } })
  })
  await page.getByRole('button', { name: 'Search accessible documents', exact: true }).click()
  const query = page.getByRole('textbox', { name: 'Search accessible documents' })
  await query.fill('old')
  await expect.poll(() => Boolean(release)).toBeTruthy()
  await query.fill('new')
  await expect(page.getByText('No accessible documents found.')).toBeVisible()
  release()
  await expect(page.getByText('Obsolete result')).toHaveCount(0)
  await query.fill('error')
  await expect(page.getByText('Unable to search documents.')).toBeVisible()
  await page.getByRole('dialog').getByRole('button', { name: 'Close', exact: true }).click()
  await expect(page.locator('.conversation-pane textarea')).toBeEditable()
  await page.getByRole('button', { name: 'Search accessible documents', exact: true }).click()
  await expect(query).toHaveValue('error')
  await expect(page.getByText('Unable to search documents.')).toBeVisible()
})

async function visibleTogether(page) {
  const chat = await page.locator('.conversation-pane').boundingBox()
  const document = await page.locator('.chat-document-pane').boundingBox()
  const viewport = page.viewportSize()
  if (await page.getByRole('separator', { name: 'Resize chat and document', exact: true }).getAttribute('aria-orientation') === 'vertical') {
    expect(document.width).toBeGreaterThanOrEqual(560)
  }
  for (const box of [chat, document]) {
    expect(box.width).toBeGreaterThan(0)
    expect(box.height).toBeGreaterThan(100)
    expect(box.x).toBeGreaterThanOrEqual(0)
    expect(box.y + box.height).toBeLessThanOrEqual(viewport.height + 1)
    expect(box.x + box.width).toBeLessThanOrEqual(viewport.width + 1)
  }
  expect(chat.x + chat.width <= document.x + 1 || chat.y + chat.height <= document.y + 1).toBeTruthy()
  await expect(page.locator('.chat-document-content')).toContainText('document body')
  await page.locator('.chat-document-content p').filter({ hasText: 'document body' }).scrollIntoViewIfNeeded()
  await expect(page.locator('.chat-document-content p').filter({ hasText: 'document body' })).toBeInViewport()
  await expect(page.locator('.conversation-pane textarea')).toBeVisible()
}

for (const access of ['list', 'create', 'search']) {
  for (const layout of ['side by side', 'stacked']) {
    test(`${access}, ${layout}, visible sidebar preserves chat and live document`, async ({ page }) => {
      const state = await workspace(page)
      const draft = page.locator('.conversation-pane textarea')
      await draft.fill('Draft to preserve')
      if (access === 'search') {
        await page.getByRole('button', { name: 'Search accessible documents', exact: true }).click()
        await page.getByRole('textbox', { name: 'Search accessible documents' }).fill('Test')
        await page.getByLabel('Open document Off-list document', { exact: true }).click()
      } else {
        await expect(page.getByLabel('Open document Test document', { exact: true })).toBeVisible()
        if (access === 'create') {
          await page.getByRole('button', { name: 'Create document', exact: true }).click()
          await page.getByRole('textbox', { name: 'Title', exact: true }).fill('Created document')
          await page.getByRole('dialog').getByRole('button', { name: 'Create document', exact: true }).click()
        } else await page.getByLabel('Open document Test document', { exact: true }).click()
      }
      await expect(page.locator('.chat-document-pane')).toContainText('Initial document body')
      await page.getByRole('button', { name: `Chat and document ${layout}`, exact: true }).press('Enter')
      await expect(page.locator('#chat-sidebar-content')).toBeVisible()
      await visibleTogether(page)
      await state.update('Updated document body')
      await expect(page.locator('.chat-document-pane')).toContainText('Updated document body')
      await expect(draft).toHaveValue('Draft to preserve')
      await state.update('Unrelated body', 'other-document')
      await expect(page.locator('.chat-document-pane')).toContainText('Updated document body')
      await page.getByRole('button', { name: 'Post', exact: true }).click()
      await expect.poll(() => state.writes.length).toBe(1)
      await expect(page.locator('.chat-document-pane')).toBeVisible()
    })
  }
}
