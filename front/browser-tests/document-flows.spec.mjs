import { selectDocumentContext, test, expect, mount, jsonRoute, editorHtml } from './fixtures.mjs'
import { agent, document as documentFixture } from './data.mjs'

async function library(page, agentId = null) {
  const item = { ...documentFixture, owner_agent_id: agentId, owner_user_id: agentId === null ? 1 : null,
    media_type: 'text/html', content_profile: 'document', payload: { text: '<p>Working copy</p>' } }
  const state = { item, deleted: false, reads: [] }
  await jsonRoute(page, '**/api/agents?*', [agent])
  await jsonRoute(page, '**/api/documents/tags', { user_id: 1, tags: [] })
  await jsonRoute(page, '**/api/documents/owner-options?*', {
    agents: [{ id: 7, kind: 'agent', label: 'Alice', subtitle: '' }],
    users: [{ id: 1, kind: 'user', label: 'Me', subtitle: '', is_current_user: true }],
  })
  await jsonRoute(page, '**/api/documents/keywords?*', [])
  await jsonRoute(page, '**/api/documents/doc-a/attachments*', [])
  await page.route('**/api/documents/library', route => {
    state.reads.push(route.request().postDataJSON())
    return route.fulfill({ json: { entries: state.deleted ? [] : [{ item: state.item, tags: [],
      agent_ids: [], writable_agent_ids: [], user_access: item.access }], total: state.deleted ? 0 : 1,
      has_more: false, keywords: ['reference'], owners: [{ id: 1, kind: 'user', label: 'Me', subtitle: '' }] } })
  })
  await page.route(/\/api\/documents\/doc-a(?:\?|$)/, route => route.fulfill({ json: { item: state.item, agent_id: agentId } }))
  return state
}

test('library reopens immediately but drops invalidated or expired rows even when timers were suspended', async ({ page }) => {
  const state = await library(page)
  await mount(page, 'app/document/components/DocumentLibraryPage.vue', { shell: true, connected: true, route: '/documents', privileges: ['DOCUMENT_EDIT'] })
  const list = page.getByRole('list', { name: 'Unclassified documents', exact: true })
  await expect(page.getByLabel('Title', { exact: true })).toHaveValue(state.item.title)
  await page.evaluate(() => {
    window.testApp.router.addRoute({ path: '/away', component: { render: () => null } })
  })
  for (const scenario of ['recent', 'revoked', 'expired']) {
    await expect(list).toHaveAttribute('aria-busy', 'false')
    await page.evaluate(() => window.testApp.navigate('/away'))
    await expect(list).toHaveCount(0)
    if (scenario === 'revoked') await page.evaluate(() => window.testApp.emitSocket('document.invalidate', {}))
    // Simulate sleep without firing the expiry timer before navigation.
    if (scenario === 'expired') await page.clock.setFixedTime(new Date(Date.now() + 60_000))
    let resume
    const gate = new Promise(resolve => { resume = resolve })
    await page.route('**/api/documents/library', async route => { await gate; await route.fallback() }, { times: 2 })
    const old = list.getByText(state.item.title, { exact: true })
    state.item = { ...state.item, title: `Document after ${scenario} return` }
    await page.evaluate(() => window.testApp.navigate('/documents'))
    await expect(list).toBeVisible()
    try {
      if (scenario === 'recent') await expect(old).toBeVisible()
      else await expect(old).toHaveCount(0)
    } finally { resume() }
    await expect(list.getByText(state.item.title, { exact: true })).toBeVisible()
    await expect(page.getByLabel('Title', { exact: true })).toHaveValue(state.item.title)
  }
})

test('restoring Text after a conflict requires the current revision and reopens the restored content', async ({ page }) => {
  const state = await library(page, 7)
  const version = { revision: 1, document_format: 'text', format_version: 1, media_type: 'text/html',
    author_agent_id: null, author_user_id: 1, created_at: state.item.created_at }
  const content = '<p>Earlier content</p>'
  const revisions = '**/api/documents/doc-a/content-revisions'
  await jsonRoute(page, revisions + '?*', { items: [version], total: 1, limit: 50, offset: 0, has_more: false })
  await jsonRoute(page, revisions + '/1', { ...version, content })
  await page.route(revisions + '/1/diff', route => route.fulfill({ json: {
    revision: 1, current_revision: state.item.revision, additions: 1, deletions: 1, hunks: [],
  } }))
  const attempts = []
  await page.route(revisions + '/1/restore', route => {
    attempts.push(route.request().postDataJSON().expected_revision)
    if (attempts.length === 1) {
      state.item = { ...state.item, revision: 4, lock_version: 4, payload: { text: '<p>Concurrent update</p>' } }
      return route.fulfill({ status: 409, json: { detail: 'Revision conflict' } })
    }
    state.item = { ...state.item, revision: 5, lock_version: 5, payload: { text: content } }
    return route.fulfill({ json: state.item })
  })
  const editor = page.locator('[data-editor-surface]')
  for (const body of ['Working copy', 'Concurrent update']) {
    await mount(page, 'app/document/components/DocumentEditor.vue', { props: { documentId: 'doc-a', agentId: 7 }, privileges: ['DOCUMENT_EDIT'] })
    await expect(editor).toContainText(body)
    await page.getByRole('button', { name: 'Open content history', exact: true }).click()
    await page.getByRole('button', { name: 'Preview', exact: true }).click()
    await expect(page.getByText('Earlier content', { exact: true })).toBeVisible()
    await page.getByRole('button', { name: 'Restore this version', exact: true }).click()
    await page.getByRole('dialog').getByRole('button', { name: 'Restore this version', exact: true }).click()
    if (body === 'Working copy') {
      await expect(page.getByText(/The content could not be restored/)).toBeVisible()
      await expect(page.getByRole('dialog')).toBeVisible()
    }
  }
  await expect(editor).toContainText('Earlier content')
  await expect(page.getByLabel('Title', { exact: true })).toHaveValue(state.item.title)
  expect(attempts).toEqual([3, 4])
})

test('mobile repeated deletion survives a delayed autosave acknowledgement and reopening', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const state = await library(page, 7)
  const writes = []
  let release
  await page.route(/\/api\/documents\/doc-a(?:\?|$)/, async route => {
    if (route.request().method() !== 'PATCH') return route.fallback()
    const change = route.request().postDataJSON()
    writes.push(change)
    if (writes.length === 1) await new Promise(resolve => { release = resolve })
    state.item = { ...state.item, ...change, revision: state.item.revision + 1, lock_version: state.item.lock_version + 1 }
    await route.fulfill({ json: state.item })
  })
  await mount(page, 'app/document/components/DocumentEditor.vue', { props: { documentId: 'doc-a', agentId: 7 }, privileges: ['DOCUMENT_EDIT'] })
  const editor = page.locator('[data-editor-surface]')
  await editor.click()
  await page.keyboard.press('End')
  await page.keyboard.down('Backspace')
  await expect.poll(() => writes.length).toBe(1)
  for (let count = 0; count < 4; count++) await page.keyboard.down('Backspace')
  await page.keyboard.up('Backspace')
  await expect(editor).toHaveText('Working')
  release()
  await expect.poll(() => state.item.payload.text).toBe('<p>Working</p>')
  await page.evaluate(({ revision, lock_version }) => window.testApp.emitSocket('document.update', {
    data: { id: 'doc-a', node_kind: 'document', revision, lock_version },
  }), state.item)
  await editor.press('Backspace')
  await expect(editor).toHaveText('Workin')
  await expect.poll(() => state.item.payload.text).toBe('<p>Workin</p>')
  await page.evaluate(() => window.testApp.mount({ component: 'app/document/components/DocumentEditor.vue', props: { documentId: 'doc-a', agentId: 7 } }))
  await expect(editor).toHaveText('Workin')
})

for (const location of ['list', 'tree']) test(`dragging a document from the ${location} inserts its titled link, saves and reopens as a card`, async ({ page }, testInfo) => {
  const state = await library(page, 7)
  const id = '00000000-0000-0000-0000-000000000245'
  const source = { ...state.item, id, owner_agent_id: null, owner_user_id: 1, title: 'Reference <notes> & plan', payload: { text: '<p>Referenced content</p>' } }
  const folder = { id: 'references', name: 'References', parent_id: null, position: 1 }
  const writes = [], moves = []
  await jsonRoute(page, '**/api/documents/tags', { user_id: 1, tags: location === 'tree' ? [folder] : [] })
  await page.route(new RegExp(`/api/documents/${id}(?:\\?|$)`), route => route.fulfill(
    new URL(route.request().url()).searchParams.has('agent_id')
      ? { status: 403, json: { detail: 'The containing document Agent cannot read this private User document' } }
      : { json: { item: source, agent_id: null } }))
  await jsonRoute(page, `**/api/documents/${id}/attachments*`, [])
  await page.route('**/api/documents/library', route => {
    const query = route.request().postDataJSON()
    const items = query.tag_id ? [source] : location === 'list' ? [state.item, source] : [state.item]
    return route.fulfill({ json: { entries: items.map(item => ({ item, tags: item.id === id && location === 'tree' ? [folder] : [], agent_ids: item.owner_agent_id ? [item.owner_agent_id] : [], writable_agent_ids: item.owner_agent_id ? [item.owner_agent_id] : [], user_access: item.owner_user_id ? item.access : { can_read: false, can_write: false } })), total: items.length, has_more: false, keywords: [] } })
  })
  await page.route('**/api/documents/order', route => { moves.push(route.request().postDataJSON()); return route.fulfill({ status: 204 }) })
  await page.route(/\/api\/documents\/doc-a(?:\?|$)/, route => {
    if (route.request().method() !== 'PATCH') return route.fallback()
    const change = route.request().postDataJSON(); writes.push(change)
    state.item = { ...state.item, ...change, revision: state.item.revision + 1, lock_version: state.item.lock_version + 1 }
    return route.fulfill({ json: state.item })
  })
  await mount(page, 'app/document/components/DocumentLibraryPage.vue', { privileges: ['DOCUMENT_EDIT'] })
  const editor = page.locator('[data-editor-surface]')
  await expect(editor).toContainText('Working copy')
  if (location === 'tree') await page.getByText('References', { exact: true }).click()
  const navigation = location === 'tree' ? page.locator('.document-tree') : page.getByRole('list', { name: 'Unclassified documents', exact: true })
  const row = navigation.getByText(source.title, { exact: true })
  await row.dragTo(editor, { targetPosition: { x: 60, y: 20 } })
  await expect(editor.locator('a')).toHaveText(source.title)
  await expect(editor).toContainText('Working copy')
  expect(await editorHtml(page)).toContain(`href="document://${id}"`)
  expect(moves).toEqual([])
  await selectDocumentContext(page, editor.locator('a'))
  await page.getByRole('button', { name: 'Show card', exact: true }).click()
  await expect(editor.locator('.galaris-link-card > p').first()).toHaveText(source.title)
  await expect.poll(() => writes.at(-1)?.payload?.text).toContain('galaris-link-card')
  expect(writes.at(-1).payload.text).toContain(`document://${id}`)
  await page.screenshot({ path: testInfo.outputPath(`document-reference-${location}.png`), animations: 'disabled' })
  await mount(page, 'app/document/components/DocumentLibraryPage.vue', { privileges: ['DOCUMENT_EDIT'] })
  await expect(editor.locator('.galaris-link-card > p').first()).toHaveText(source.title)
  await selectDocumentContext(page, editor.locator('.galaris-link-card > p').first())
  await page.getByRole('button', { name: 'Show URL', exact: true }).click()
  await expect(editor.locator('a')).toHaveText(source.title)
  await editor.locator('a').click({ modifiers: ['Control'] })
  await expect(editor).toHaveText('Referenced content')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await page.getByRole('button', { name: 'Previous document', exact: true }).click()
  await expect(editor).toContainText('Working copy')
  expect(moves).toEqual([])
})

for (const failure of [false, true]) test(`document content is usable while optional catalogues ${failure ? 'fail' : 'are still loading'}`, async ({ page }) => {
  await library(page)
  let release
  const gate = new Promise(resolve => { release = resolve })
  await page.route('**/api/agents/selection?scope=management', async route => {
    if (failure) return route.fulfill({ status: 503, json: { detail: 'Synthetic catalogue failure' } })
    await gate
    return route.fallback()
  })
  await page.route('**/api/documents/owner-options?*', async route => {
    await gate
    return route.fallback()
  })
  await page.route('**/api/documents/keywords?*', async route => { await gate; return route.fallback() })
  await mount(page, 'app/document/components/DocumentLibraryPage.vue', { privileges: ['DOCUMENT_EDIT'] })
  try {
    await expect(page.getByLabel('Title', { exact: true })).toHaveValue('Test document', { timeout: 2000 })
    await expect(page.locator('[data-editor-surface]')).toContainText('Working copy')
  } finally { release() }
})

test('pending deletion hides every library row immediately, survives refresh, and restores the latest row on refusal', async ({ page }, testInfo) => {
  const state = await library(page)
  let releaseDelete, deleteStarted = false
  const gate = new Promise(resolve => { releaseDelete = resolve })
  await page.route('**/api/documents/doc-a', async route => {
    if (route.request().method() !== 'DELETE') return route.fallback()
    deleteStarted = true
    await gate
    return route.fulfill({ status: 403, json: { detail: 'Access denied' } })
  })
  await mount(page, 'app/document/components/DocumentLibraryPage.vue', { privileges: ['DOCUMENT_EDIT'] })
  await expect(page.getByLabel('Title', { exact: true })).toHaveValue('Test document')
  const list = page.getByRole('list', { name: 'Unclassified documents', exact: true })
  await page.getByRole('button', { name: 'Delete document', exact: true }).click()
  const started = Date.now()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete document', exact: true }).click()
  try {
    await expect.poll(() => deleteStarted).toBe(true)
    await expect(list.getByText('Test document', { exact: true })).toHaveCount(0, { timeout: 1500 })
    const removalMs = Date.now() - started
    state.item = { ...state.item, title: 'Latest title', lock_version: state.item.lock_version + 1 }
    await page.evaluate(() => window.testApp.emitSocket('document.classification', { data: { user_id: 1, list_changed: true } }))
    await expect.poll(() => state.reads.length).toBe(2)
    await expect(list.getByText('Latest title', { exact: true })).toHaveCount(0)
    await testInfo.attach('pending-delete.json', { body: JSON.stringify({ removalMs, serverResponseReleased: false }), contentType: 'application/json' })
  } finally { releaseDelete() }
  await expect(page.getByText('Unable to delete the document.', { exact: true })).toBeVisible()
  await expect(list.getByText('Latest title', { exact: true })).toBeVisible()
  await expect(page.locator('[data-editor-surface]')).toContainText('Working copy')
})

test('slow refreshes coalesce notifications and retain fresh filter catalogues across searches', async ({ page }, testInfo) => {
  const state = await library(page)
  await mount(page, 'app/document/components/DocumentLibraryPage.vue', { privileges: ['DOCUMENT_EDIT'] })
  await expect(page.getByLabel('Title', { exact: true })).toHaveValue('Test document')
  let release, slowReads = 0
  const gate = new Promise(resolve => { release = resolve })
  await page.route('**/api/documents/library', async route => {
    if (route.request().postDataJSON().limit === 50) slowReads++
    await gate
    return route.fallback()
  })
  await page.evaluate(() => window.testApp.emitSocket('document.classification', { data: { user_id: 1, list_changed: true } }))
  await expect.poll(() => slowReads).toBe(1)
  await page.evaluate(async () => {
    for (let i = 0; i < 8; i++) {
      window.testApp.emitSocket('document.classification', { data: { user_id: 1, list_changed: true } })
      await new Promise(resolve => setTimeout(resolve, 140))
    }
  })
  expect(slowReads).toBe(1)
  release()
  await expect.poll(() => slowReads).toBe(2)
  const listReads = () => state.reads.filter(read => read.limit === 50)
  await expect.poll(() => listReads().length).toBe(3)
  await page.getByRole('textbox', { name: 'Search document titles and content', exact: true }).fill('Test')
  await expect.poll(() => listReads().length).toBe(4)
  expect(state.reads.at(-1)).toMatchObject({ include_owners: false, include_keywords: false })
  await testInfo.attach('refresh-requests.json', { body: JSON.stringify({ notificationsDuringRead: 8,
    refreshRequests: slowReads - 1, searchRequest: state.reads.at(-1) }), contentType: 'application/json' })
})

test('a saved title updates every occurrence before the authoritative list and folder reads return', async ({ page }) => {
  const state = await library(page)
  await jsonRoute(page, '**/api/documents/tags', { user_id: 1, tags: [{ id: 'reports', name: 'Reports', parent_id: null }] })
  await page.route('**/api/documents/doc-a', async route => {
    if (route.request().method() !== 'PATCH') return route.fallback()
    const update = route.request().postDataJSON()
    state.item = { ...state.item, title: update.title, revision: state.item.revision + 1, lock_version: state.item.lock_version + 1 }
    return route.fulfill({ json: state.item })
  })
  await mount(page, 'app/document/components/DocumentLibraryPage.vue', { privileges: ['DOCUMENT_EDIT'] })
  await expect(page.getByLabel('Title', { exact: true })).toHaveValue('Test document')
  await page.getByText('Reports', { exact: true }).click()
  const list = page.getByRole('list', { name: 'Unclassified documents', exact: true })
  const tree = page.getByLabel('Documents in folder Reports', { exact: true })
  await expect(list.getByText('Test document', { exact: true })).toBeVisible()
  await expect(tree.getByText('Test document', { exact: true })).toBeVisible()
  let release
  const gate = new Promise(resolve => { release = resolve })
  await page.route('**/api/documents/library', async route => { await gate; return route.fallback() })
  await page.getByLabel('Title', { exact: true }).fill('Saved title')
  try {
    await expect.poll(() => state.item.title).toBe('Saved title')
    await expect(list.getByText('Saved title', { exact: true })).toBeVisible()
    await expect(tree.getByText('Saved title', { exact: true })).toBeVisible()
  } finally { release() }
})

for (const mobile of [false, true]) {
test(`a historical Dataset link resolves once to its own editor (${mobile ? 'mobile' : 'desktop'})`, async ({ page }) => {
  await library(page)
  if (mobile) await page.setViewportSize({ width: 390, height: 844 })
  const id = '00000000-0000-4000-8000-000000000001'
  let reads = 0, release
  const gate = new Promise(resolve => { release = resolve })
  await page.route('**/api/documents/library', async route => { await gate; return route.fallback() })
  await jsonRoute(page, `**/api/documents/${id}/attachments*`, [])
  await page.route(`**/api/documents/${id}`, route => {
    reads++
    return route.fulfill({ json: { resource_type: 'dataset', resource_uri: `data://${id}` } })
  })
  await mount(page, 'app/document/components/DocumentLibraryPage.vue', {
    route: `/documents?document_id=${id}`, privileges: ['DOCUMENT_EDIT'],
  })
  try {
    await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.path)).toBe(`/dataset/${id}`)
    expect(reads).toBe(1)
    await expect(page.locator('.document-editor-fields')).toHaveCount(0)
  } finally { release() }
})
}

test('a draft from an earlier client keeps its edits and clears after saving without changing sharing', async ({ page }) => {
  const state = await library(page)
  const base = { owner: 'user:1', title: state.item.title, content: state.item.payload.text,
    keywords: [], globalAccess: 0, sharing: { 7: 'none' } }
  // Preserve older draft payloads under an attributed key; anonymous keys cannot establish authorship.
  await page.addInitScript(saved => sessionStorage.setItem('galaris:document-draft:user:1:null:doc-a', JSON.stringify(saved)), {
    revision: state.item.revision, base, draft: { ...base, title: 'Recovered draft' },
  })
  const updates = []
  await page.route('**/api/documents/doc-a', route => {
    if (route.request().method() !== 'PATCH') return route.fallback()
    const update = route.request().postDataJSON()
    updates.push(update)
    state.item = { ...state.item, title: update.title, lock_version: state.item.lock_version + 1 }
    return route.fulfill({ json: state.item })
  })
  await mount(page, 'app/document/components/DocumentEditor.vue', { props: { documentId: 'doc-a', agentId: null }, privileges: ['DOCUMENT_EDIT'] })
  await expect(page.getByLabel('Title', { exact: true })).toHaveValue('Recovered draft')
  await page.getByLabel('Title', { exact: true }).fill('Recovered and saved')
  await expect.poll(() => updates.length).toBe(1)
  await expect.poll(() => page.evaluate(() => sessionStorage.getItem('galaris:document-draft:user:1:null:doc-a'))).toBeNull()
  expect(updates[0]).toMatchObject({ title: 'Recovered and saved' })
  expect(updates[0]).not.toHaveProperty('payload')
})

test('pending draft edits flush on page hide and token renewal preserves the active editor', async ({ page }) => {
  await library(page)
  await page.route('**/api/documents/doc-a', route => route.request().method() === 'PATCH'
    ? route.fulfill({ status: 503, json: { detail: 'Synthetic write failure' } }) : route.fallback())
  await jsonRoute(page, '**/api/auth/refresh', { access_token: 'renewed', token_type: 'bearer' })
  await mount(page, 'app/document/components/DocumentEditor.vue', { props: { documentId: 'doc-a', agentId: null }, privileges: ['DOCUMENT_EDIT'] })
  const title = page.getByLabel('Title', { exact: true })
  await expect(title).toHaveValue('Test document')
  await title.fill('Pending before page hide')
  const saved = await page.evaluate(async () => {
    const { refreshAccessToken } = await import('/core/api.ts')
    await refreshAccessToken()
    window.dispatchEvent(new PageTransitionEvent('pagehide'))
    return JSON.parse(sessionStorage.getItem('galaris:document-draft:user:1:null:doc-a'))
  })
  expect(saved).toMatchObject({ user_id: 1, draft: { title: 'Pending before page hide' } })
  await expect(title).toHaveValue('Pending before page hide')
  await page.evaluate(async () => {
    const { saveAccessToken } = await import('/core/api.ts')
    saveAccessToken('another-account')
  })
  await expect(title).toHaveCount(0)
  expect(await page.evaluate(() => JSON.parse(sessionStorage.getItem('galaris:document-draft:user:1:null:doc-a')))).toMatchObject({ draft: { title: 'Pending before page hide' } })
})

test('document drafts stay with their author across account changes and attributed legacy drafts migrate safely', async ({ page }) => {
  const state = await library(page)
  const base = { owner: 'user:1', title: state.item.title, content: state.item.payload.text,
    keywords: [], globalAccess: 0, sharing: {} }
  await page.addInitScript(saved => sessionStorage.setItem('galaris:document-draft:null:doc-a', JSON.stringify(saved)), {
    user_id: 1, revision: state.item.revision, base, draft: { ...base, title: 'First account unsaved draft' },
  })
  await page.route('**/api/documents/doc-a', route => route.request().method() === 'PATCH'
    ? route.fulfill({ status: 503, json: { detail: 'Synthetic write failure' } }) : route.fallback())
  await mount(page, 'app/document/components/DocumentEditor.vue', { user: { id: 2 }, props: { documentId: 'doc-a', agentId: null }, privileges: ['DOCUMENT_EDIT'] })
  const title = page.getByLabel('Title', { exact: true })
  await expect(title).toHaveValue('Test document')
  await title.fill('Second account unsaved draft')
  await page.evaluate(() => window.testApp.unmount())
  await page.evaluate(() => window.testApp.mount({ component: 'app/document/components/DocumentEditor.vue', user: { id: 1 }, props: { documentId: 'doc-a', agentId: null } }))
  await expect(title).toHaveValue('First account unsaved draft')
  await expect.poll(() => page.evaluate(() => sessionStorage.getItem('galaris:document-draft:null:doc-a'))).toBeNull()
  await page.evaluate(() => window.testApp.mount({ component: 'app/document/components/DocumentEditor.vue', user: { id: 2 }, props: { documentId: 'doc-a', agentId: null } }))
  await expect(title).toHaveValue('Second account unsaved draft')
})

test('a background save cannot retry under a new account after its editor has unmounted', async ({ page }) => {
  const state = await library(page)
  const writes = []
  let release
  const gate = new Promise(resolve => { release = resolve })
  await page.route('**/api/documents/doc-a', async route => {
    if (route.request().method() !== 'PATCH') return route.fallback()
    const update = route.request().postDataJSON()
    writes.push(update)
    if (writes.length === 1) await gate
    return route.fulfill({ json: { ...state.item, ...update, revision: 4, lock_version: 4 } })
  })
  await mount(page, 'app/document/components/DocumentEditor.vue', { props: { documentId: 'doc-a', agentId: null }, privileges: ['DOCUMENT_EDIT'] })
  const title = page.getByLabel('Title', { exact: true })
  await expect(title).toHaveValue('Test document')
  await page.clock.install()
  await title.fill('First pending save')
  await page.clock.fastForward(1000)
  await expect.poll(() => writes.length).toBe(1)
  await title.fill('Latest draft before leaving')
  await page.evaluate(async () => {
    window.testApp.unmount()
    const { saveAccessToken } = await import('/core/api.ts')
    saveAccessToken('other-account')
  })
  const response = page.waitForResponse(response => response.url().endsWith('/documents/doc-a') && response.request().method() === 'PATCH')
  release()
  await (await response).finished()
  await page.clock.fastForward(2000)
  await page.waitForLoadState('networkidle')
  expect(writes).toHaveLength(1)
  expect(await page.evaluate(() => JSON.parse(sessionStorage.getItem('galaris:document-draft:user:1:null:doc-a')))).toMatchObject({ draft: { title: 'Latest draft before leaving' } })
})
