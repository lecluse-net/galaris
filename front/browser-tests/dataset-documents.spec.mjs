import { test, expect, mount, jsonRoute } from './fixtures.mjs'
import { agent, document } from './data.mjs'

async function fixture(page, { writable = true } = {}) {
  let current = { ...document, document_format: 'dataset', media_type: 'application/json',
    content_profile_version: null, payload: { text: '{\n  "amount": 1200,\n  "label": "<b>Literal</b>"\n}' },
    access: { can_read: true, can_write: writable } }
  const writes = []
  await jsonRoute(page, '**/api/agents?*', [agent])
  await jsonRoute(page, '**/api/documents/owner-options?*', { agents: [{ id: 7, kind: 'agent', label: 'Alice', subtitle: '', avatar_url: null }], users: [] })
  await jsonRoute(page, '**/api/documents/keywords?*', [])
  await jsonRoute(page, '**/api/documents/doc-a/attachments*', [])
  await page.route(/\/api\/documents\/doc-a(?:\?.*)?$/, route => {
    if (route.request().method() === 'GET') return route.fulfill({ json: { item: current, agent_id: 7 } })
    const body = route.request().postDataJSON()
    writes.push(body)
    current = { ...current, ...body, revision: current.revision + 1, lock_version: current.lock_version + 1 }
    return route.fulfill({ json: current })
  })
  return { writes, current: () => current, remote: value => { current = { ...current, ...value } } }
}

test('Documents creates Text through its type menu and exposes the common type filter', async ({ page }) => {
  const state = await fixture(page)
  state.remote({ document_format: 'text', media_type: 'text/html', content_profile_version: 1,
    payload: { text: '<p>Synthetic document</p>' } })
  // Creation must work even before the page's independent Agent catalogue arrives.
  let releaseAgents
  const agentsReady = new Promise(resolve => { releaseAgents = resolve })
  await page.route('**/api/agents/selection?scope=management', async route => { await agentsReady; return route.fallback() })
  await jsonRoute(page, '**/api/documents/owner-options?*', {
    agents: [{ id: 7, kind: 'agent', label: 'Alice', subtitle: '', avatar_url: null }],
    users: [{ id: 1, kind: 'user', label: 'Synthetic owner', subtitle: '', avatar_url: null, is_current_user: true }],
  })
  const requests = [], creations = [], placements = []
  await jsonRoute(page, '**/api/documents/tags', { user_id: 1, tags: [] })
  await jsonRoute(page, '**/api/documents/doc-a', { item: state.current(), agent_id: 7 })
  await page.route('**/api/documents/library', route => {
    requests.push(route.request().postDataJSON())
    return route.fulfill({ json: { entries: creations.length ? [{ item: state.current(), agent_ids: [7], writable_agent_ids: [7] }] : [], total: creations.length, keywords: [], has_more: false } })
  })
  await page.route('**/api/documents', route => {
    creations.push(route.request().postDataJSON())
    return route.fulfill({ status: 201, json: state.current() })
  })
  await page.route('**/api/documents/doc-a/tags', route => {
    placements.push(route.request().postDataJSON())
    return route.fulfill({ status: 204 })
  })
  await mount(page, 'app/document/components/DocumentLibraryPage.vue', { privileges: ['DOCUMENT_EDIT'] })
  // The root creation action replaced the old page-header button; keep the creation guarantee.
  await page.getByRole('button', { name: 'Create a document at the root', exact: true }).click()
  await page.getByRole('menuitem', { name: 'Text format', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByRole('textbox', { name: 'Title', exact: true }).fill('Scenarios')
  await expect(dialog.getByRole('combobox', { name: 'Document format', exact: true })).toHaveCount(0)
  try {
    await dialog.getByRole('button', { name: 'Create', exact: true }).click()
    await expect.poll(() => creations).toHaveLength(1)
    expect(creations[0]).toMatchObject({ document_format: 'text', title: 'Scenarios', owner_kind: 'user', owner_id: 1, actor_agent_id: 7 })
  } finally { releaseAgents() }
  await expect(page.locator('[data-editor-surface]')).toContainText('Synthetic document')
  expect(placements).toEqual([{ tag_id: null, at_root: true }])
  await page.getByRole('button', { name: 'Filters', exact: true }).click()
  await expect(page.getByRole('combobox', { name: 'Document format', exact: true })).toBeVisible()
  await page.getByRole('combobox', { name: 'Sort by', exact: true }).click()
  await expect(page.getByRole('option', { name: 'Document format', exact: true })).toHaveCount(0)
  await page.getByRole('option', { name: 'Title', exact: true }).click()
  await page.getByRole('button', { name: 'Apply', exact: true }).click()
  await expect.poll(() => requests.at(-1)).toMatchObject({ sort_by: 'title', offset: 0 })
  expect(requests.at(-1).document_format).toBeNull()
})

for (const component of ['DocumentEditor', 'DocumentLibraryPage', 'DocumentDialog']) {
  test(`a historical Dataset opens its canonical editor from ${component}`, async ({ page }) => {
    const id = '00000000-0000-4000-8000-000000000001'
    await jsonRoute(page, '**/api/agents?*', [agent])
    await jsonRoute(page, '**/api/documents/tags', { user_id: 1, tags: [] })
    await jsonRoute(page, '**/api/documents/library', { entries: [], total: 0, has_more: false, keywords: [] })
    await jsonRoute(page, `**/api/documents/${id}*`, { resource_type: 'dataset', resource_uri: `data://${id}` })
    await mount(page, `app/document/components/${component}.vue`, {
      props: component === 'DocumentLibraryPage' ? {} : { documentId: id, agentId: null, ...(component === 'DocumentDialog' ? { modelValue: true } : {}) },
      route: `/documents?document_id=${id}`, privileges: ['DOCUMENT_EDIT', 'DATASET_READ'],
    })
    await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.fullPath)).toBe(`/dataset/${id}`)
    await expect(page.locator('.document-editor-fields')).toHaveCount(0)
  })
}

test('a cached Dataset seed cannot render inside the Document editor', async ({ page }) => {
  const id = '00000000-0000-4000-8000-000000000002'
  await jsonRoute(page, '**/api/agents?*', [agent])
  await mount(page, 'app/document/components/DocumentEditor.vue', {
    props: { documentId: id, agentId: null, initialDocument: { ...document, id, document_format: 'dataset' } },
  })
  await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.fullPath)).toBe(`/dataset/${id}`)
  await expect(page.locator('.document-editor-fields')).toHaveCount(0)
})

test('an unauthorized legacy reference stays denied without exposing a Dataset target', async ({ page }) => {
  await jsonRoute(page, '**/api/agents?*', [agent])
  await page.route('**/api/documents/doc-a*', route => route.fulfill({ status: 403, json: { detail: 'Denied' } }))
  await mount(page, 'app/document/components/DocumentEditor.vue', { props: { documentId: 'doc-a', agentId: null } })
  await expect(page.getByRole('alert')).toBeVisible()
  expect(await page.evaluate(() => window.testApp.router.currentRoute.value.path)).toBe('/')
})

test('internal insertion preserves citations and existing files without creating attachments', async ({ page }) => {
  const editorState = await fixture(page)
  editorState.remote({ document_format: 'text', media_type: 'text/html', content_profile_version: 1,
    payload: { text: '<p>Synthetic document</p>' },
    metadata: { dataset_attachments: ['00000000-0000-4000-8000-000000000003'], process_attachments: ['galaris://processes/legacy'] } })
  const uri = 'data://00000000-0000-4000-8000-000000000003'
  const existingFile = 'file://00000000-0000-4000-8000-000000000004'
  const item = { uri, name: 'Synthetic budget', is_collection: false, media_type: 'application/json', size: 20, capabilities: ['read', 'info'] }
  await jsonRoute(page, '**/api/datasets/00000000-0000-4000-8000-000000000003', {
    id: '00000000-0000-4000-8000-000000000003', uri, title: item.name, content: '{"budget":12}',
    revision: 1, lock_version: 1, can_write: false, can_manage: false, can_delete: false,
    read_only: true, global_access: 0, group_access: 0, keywords: [],
  })
  await jsonRoute(page, '**/api/file-share/browser/schemes?*', [
    { scheme: 'data', label: 'Galaris Datasets', capabilities: ['list'], native: true },
    { scheme: 'file', label: 'Existing files', capabilities: ['list'], native: true },
  ])
  await page.route('**/api/file-share/browser/entries?*', route => route.fulfill({ json: {
    entries: new URL(route.request().url()).searchParams.get('uri') === 'data://' ? [item] : [{ ...item, uri: existingFile, name: 'Existing notes.txt', media_type: 'text/plain' }],
    truncated: false, next_cursor: null,
  } }))
  await page.route('**/api/file-share/browser/thumbnail?*', route => route.fulfill({ status: 404 }))
  const attachmentRequests = []
  page.on('request', request => { if (/\/(internal|dataset|process)-attachments/.test(request.url()) || request.url().includes('/attachments') && request.method() === 'POST') attachmentRequests.push(request.url()) })
  await mount(page, 'app/document/components/DocumentEditor.vue', { props: { documentId: 'doc-a', agentId: 7, editable: true }, privileges: ['DOCUMENT_EDIT'] })
  const attachments = page.locator('.document-editor-attachments')
  await expect(attachments.getByRole('button', { name: 'Upload', exact: true })).toBeVisible()
  const internal = attachments.getByRole('button', { name: 'Add an internal attachment', exact: true })
  await expect(attachments.locator('.resource-preview-card')).toHaveCount(0)
  const editor = page.locator('[data-editor-surface]')
  await editor.click(); await page.keyboard.press('Control+a')
  await page.getByRole('button', { name: 'Bold', exact: true }).first().click()
  const choose = async (location, name, trigger = page.getByRole('button', { name: 'Galaris link', exact: true })) => {
    await trigger.click()
    const dialog = page.getByRole('dialog')
    await dialog.getByRole('button', { name: location, exact: true }).click()
    await dialog.locator('.file-main').getByRole('button', { name: 'Select ' + name, exact: true }).click()
    await dialog.getByRole('button', { name: 'Select', exact: true }).click()
    await expect(dialog).toHaveCount(0)
  }
  await choose('Galaris Datasets', 'Synthetic budget')
  await expect(editor.getByRole('link', { name: 'Synthetic budget', exact: true })).toHaveAttribute('data-rich-reference', uri)
  await expect(editor.locator('a strong')).toHaveText('Synthetic budget')
  await editor.click(); await page.keyboard.press('Control+End'); await page.keyboard.press('Enter')
  await choose('Existing files', 'Existing notes.txt', internal)
  const href = await editor.getByRole('link', { name: 'Existing notes.txt', exact: true }).getAttribute('href')
  const target = new URL(href, page.url())
  expect(target.pathname).toBe('/files')
  expect(target.searchParams.get('uri')).toBe(existingFile)
  await expect(editor.getByRole('link', { name: 'Existing notes.txt', exact: true })).toHaveAttribute('data-rich-reference', existingFile)
  await expect(attachments.locator('.resource-preview-card')).toHaveCount(0)
  expect(attachmentRequests).toEqual([])
})

test('the native Dataset editor preserves invalid JSON drafts and writes valid source through Dataset API', async ({ page }) => {
  const id = '00000000-0000-4000-8000-000000000004'
  let current = { id, uri: `data://${id}`, title: 'Synthetic values', content: '{"amount":0}', revision: 1,
    lock_version: 1, can_write: true, can_manage: true, can_delete: true, read_only: false, global_access: 0, group_access: 0, keywords: [] }
  const writes = []
  await jsonRoute(page, `**/api/datasets/${id}`, current)
  await jsonRoute(page, `**/api/datasets/${id}/owner`, { owner: { kind: 'agent', id: 7, label: 'Synthetic owner' }, options: [] })
  await jsonRoute(page, `**/api/datasets/${id}/sharing`, { lock_version: 1, can_manage: true, level: 'private', can_write: false,
    grants: [], options: [], owner: { kind: 'agent', id: 7, label: 'Synthetic owner', can_write: true }, owner_groups: [] })
  await page.route(`**/api/datasets/${id}/content`, route => {
    const data = route.request().postDataJSON(); writes.push(data)
    current = { ...current, content: data.content, revision: 2, lock_version: 2 }
    return route.fulfill({ json: current })
  })
  await mount(page, 'app/dataset/components/DatasetEditor.vue', { props: { id }, privileges: ['DATASET_EDIT'] })
  const input = page.getByRole('textbox', { name: 'JSON content', exact: true })
  await expect(input).toHaveValue('{\n  "amount": 0\n}')
  await page.getByRole('button', { name: 'Reload', exact: true }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await input.fill('{')
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByRole('alert')).toBeVisible()
  await expect(input).toHaveValue('{')
  expect(writes).toEqual([])
  const source = '{\n "amount": 1200, "literal": "<b>Data</b>"\n}\n'
  await input.fill(source)
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect.poll(() => writes.length).toBe(1)
  expect(writes[0]).toMatchObject({ content: source, expected_revision: 1 })
  await expect(input).toHaveValue('{\n  "amount": 1200,\n  "literal": "<b>Data</b>"\n}')
  await jsonRoute(page, `**/api/datasets/${id}/revisions?*`, { items: [{ revision: 1, created_at: '2026-01-01' }], total: 1 })
  await jsonRoute(page, `**/api/datasets/${id}/revisions/1`, { content: '{"amount":0}' })
  await page.getByRole('tab', { name: 'History', exact: true }).click()
  await page.getByRole('button', { name: '1', exact: true }).click()
  await expect(page.getByRole('dialog').getByRole('textbox', { name: 'JSON content' })).toHaveValue('{\n  "amount": 0\n}')
})

test('Dataset ownership transfer preserves drafts and refreshes rights and lock versions', async ({ page }, testInfo) => {
  const id = '00000000-0000-4000-8000-000000000005'
  const owner = { kind: 'agent', id: 7, label: 'Synthetic owner', can_write: true }
  const target = { kind: 'user', id: 2, label: 'Synthetic recipient', can_write: true }
  let current = { id, uri: `data://${id}`, title: 'Synthetic values', content: '{"precise":9007199254740993}', revision: 1,
    lock_version: 1, owner_agent_id: 7, owner_user_id: null, can_write: true, can_manage: true, can_delete: true, read_only: false, global_access: 0, group_access: 0, keywords: [] }
  let fail = true
  const transfers = [], writes = [], sharingReads = []
  await jsonRoute(page, `**/api/datasets/${id}`, current)
  await page.route(`**/api/datasets/${id}/owner`, route => {
    if (route.request().method() === 'GET') return route.fulfill({ json: { owner, options: [owner, target] } })
    transfers.push(route.request().postDataJSON())
    if (fail) return route.fulfill({ status: 409, json: { detail: 'Synthetic ownership conflict' } })
    current = { ...current, lock_version: 2, owner_agent_id: null, owner_user_id: 2, can_manage: false, can_delete: false }
    return route.fulfill({ json: current })
  })
  await page.route(`**/api/datasets/${id}/sharing`, route => {
    sharingReads.push(current.lock_version)
    return route.fulfill({ json: { lock_version: current.lock_version, can_manage: current.can_manage, level: 'private', can_write: false,
      grants: current.can_manage ? [] : [owner], options: [], owner: current.can_manage ? owner : target, owner_groups: [] } })
  })
  await page.route(`**/api/datasets/${id}/content`, route => {
    const data = route.request().postDataJSON(); writes.push(data)
    current = { ...current, content: data.content, title: data.title }
    return route.fulfill({ json: current })
  })
  await mount(page, 'app/dataset/components/DatasetEditor.vue', { props: { id }, privileges: ['DATASET_EDIT'] })
  const picker = page.getByRole('combobox', { name: 'Owner', exact: true })
  const ownerField = page.locator('.q-field').filter({ has: picker })
  await expect(ownerField).toContainText(owner.label)
  const input = page.getByRole('textbox', { name: 'JSON content', exact: true })
  await expect(input).toHaveValue('{\n  "precise": 9007199254740993\n}')
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect.poll(() => writes.length).toBe(1)
  expect(writes[0].content).toBe('{"precise":9007199254740993}')
  await input.fill('{')
  await page.getByRole('textbox', { name: 'Title', exact: true }).fill('Unsaved synthetic title')
  const choose = async () => { await picker.click(); await page.getByRole('option', { name: /Synthetic recipient/ }).click() }
  await choose()
  await expect(page.getByRole('alert')).toContainText('Synthetic ownership conflict')
  await expect(ownerField).toContainText(owner.label)
  await expect(input).toHaveValue('{')
  fail = false
  await choose()
  await expect(ownerField).toContainText(target.label)
  await expect.poll(() => sharingReads).toContain(2)
  await expect(input).toHaveValue('{')
  await expect(page.getByRole('textbox', { name: 'Title', exact: true })).toHaveValue('Unsaved synthetic title')
  expect(transfers).toEqual([{ kind: 'user', principal: 2, expected_lock_version: 1 }, { kind: 'user', principal: 2, expected_lock_version: 1 }])
  await input.fill('{"kept":true}')
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect.poll(() => writes.length).toBe(2)
  expect(writes[1]).toMatchObject({ expected_lock_version: 2, content: '{"kept":true}', title: 'Unsaved synthetic title' })
  await page.screenshot({ path: testInfo.outputPath('dataset-owner-desktop.png'), fullPage: true })
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(ownerField).toContainText(target.label)
  await page.screenshot({ path: testInfo.outputPath('dataset-owner-mobile.png'), fullPage: true })
})
