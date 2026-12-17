import { test, expect, mount, jsonRoute, setPrivileges } from './fixtures.mjs'
import { document } from './data.mjs'

async function openFolderIcon(button) {
  const row = button.locator('..')
  if (!await row.getByRole('textbox').count()) {
    await row.hover()
    await row.getByRole('button', { name: /^(Edit folder|Modifier le dossier) / }).click()
  }
  await button.click()
}

async function folderAction(page, folder, action) {
  const menuLabel = `Actions for folder ${folder}`
  await page.getByRole('tree').getByText(folder, { exact: true }).click({ button: 'right' })
  if (action !== menuLabel) await page.getByRole('menuitem', { name: action, exact: true }).click()
}

async function editFolder(page, folder) {
  await folderAction(page, folder, 'Edit folder')
}

async function toggleUnclassified(page) {
  await page.getByRole('button', { name: 'Filters', exact: true }).click()
  await page.getByRole('switch', { name: 'Unclassified', exact: true }).click()
  await page.keyboard.press('Escape')
  await expect(page.getByRole('switch', { name: 'Unclassified', exact: true })).toHaveCount(0)
}

async function expectUnclassified(page, checked = true) {
  await page.getByRole('button', { name: 'Filters', exact: true }).click()
  await expect(page.getByRole('switch', { name: 'Unclassified', exact: true })).toBeChecked({ checked })
  await page.keyboard.press('Escape')
  await expect(page.getByRole('switch', { name: 'Unclassified', exact: true })).toHaveCount(0)
}

for (const journey of ['choose', 'reset']) test(`document icons: ${journey === 'choose' ? 'saved choices open documents in the list and tree' : 'reset recovers from errors and refreshes reopened views'}`, async ({ page }, testInfo) => {
  const icons = journey === 'reset' ? { 'doc-a': 'emoji:1F680' } : {}, writes = []
  let fail = false
  await jsonRoute(page, '**/api/documents/tag-icons', [])
  await page.route('**/api/documents/icons/resolve', route => route.fulfill({ json: icons }))
  await page.route('**/api/documents/doc-a/icon', route => {
    const data = route.request().postDataJSON(); writes.push(data)
    if (fail) return route.fulfill({ status: 500, json: { detail: 'Unavailable' } })
    icons['doc-a'] = data.icon
    return route.fulfill({ json: data })
  })
  await mount(page, 'app/document/components/DocumentIcon.vue', { privileges: ['DOCUMENT_ACCESS'], props: { documentId: 'doc-a', title: 'Test document' } })
  const button = page.getByRole('button', { name: 'Icon for document Test document', exact: true })
  const listIcon = page.locator('.document-list-scroll').getByRole('img', { name: 'Icon for document Test document', exact: true })
  const treeIcon = page.getByLabel('Documents in folder Work', { exact: true }).getByRole('img', { name: 'Icon for document Test document', exact: true })
  await expect(button).toBeVisible()
  if (journey === 'choose') {
    await button.click()
    await expect(page.getByLabel('Search icons', { exact: true })).toBeVisible()
    expect(await page.evaluate(() => window.testApp.events.filter(event => event.name === 'select'))).toEqual([])
    await expect(page.getByRole('combobox', { name: 'Icon library', exact: true })).toHaveValue('Unicode emoji')
    await page.getByRole('combobox', { name: 'Icon library', exact: true }).click()
    await expect(page.getByRole('option', { name: 'Folders', exact: true })).toHaveCount(0)
    await page.getByRole('option', { name: 'Unicode emoji', exact: true }).click()
    await page.getByLabel('Search icons', { exact: true }).fill('rocket')
    await page.getByRole('button', { name: 'Rocket', exact: true }).click()
    await expect(button).toContainText('🚀')
    await fixture(page)
    await expect(listIcon).toContainText('🚀')
    await expect(button).toHaveCount(0)
    await listIcon.click()
    await expect(page.getByLabel('Search icons', { exact: true })).toHaveCount(0)
    expect(await page.evaluate(() => window.testApp.events.filter(event => event.name === 'select').map(event => event.args[0].item.id))).toEqual(['doc-a'])
    await page.locator('.document-list-scroll').getByText('Test document', { exact: true }).dragTo(page.getByText('Work', { exact: true }))
    await toggleUnclassified(page)
    await expect(page.getByRole('img', { name: 'Icon for document Test document', exact: true })).toHaveCount(2)
    await expect(button).toHaveCount(0)
    await expect(treeIcon).toContainText('🚀')
    await treeIcon.click()
    await expect(page.getByLabel('Search icons', { exact: true })).toHaveCount(0)
    expect(await page.evaluate(() => window.testApp.events.filter(event => event.name === 'select').map(event => event.args[0].item.id))).toEqual(['doc-a', 'doc-a'])
    expect(writes).toEqual([{ icon: 'emoji:1F680' }])
    await page.screenshot({ path: testInfo.outputPath('personal-document-icons.png'), animations: 'disabled' })
    return
  }
  await expect(button).toContainText('🚀')
  fail = true
  await button.first().click()
  await page.getByRole('button', { name: 'Default icon', exact: true }).click()
  await expect(page.getByText('Unable to update the document icon.', { exact: true })).toBeVisible()
  await expect(button.first()).toContainText('🚀')
  fail = false
  await page.getByRole('button', { name: 'Default icon', exact: true }).click()
  await expect(page.getByLabel('Search icons', { exact: true })).toHaveCount(0)
  await expect(button.first()).not.toContainText('🚀')
  const reopened = await fixture(page)
  await expect(listIcon).not.toContainText('🚀')
  reopened.assignments.add('work')
  icons['doc-a'] = 'emoji:1F680'
  await mount(page, 'app/document/components/DocumentLibraryNavigation.vue', { privileges: ['DOCUMENT_ACCESS'], props: { selectedDocumentId: null }, containerStyle: { height: '760px', width: '400px' } })
  await page.getByText('Work', { exact: true }).click()
  await expect(treeIcon).toContainText('🚀')
  expect(writes).toEqual([{ icon: null }, { icon: null }])
  await page.screenshot({ path: testInfo.outputPath('personal-document-icons.png'), animations: 'disabled' })
})

test('late icon reads cannot undo a saved choice and session changes discard personal icons and pending writes', async ({ page }) => {
  let releaseRead, releaseWrite
  let firstRead = true
  let reads = 0
  await page.route('**/api/documents/icons/resolve', async route => {
    reads++
    if (firstRead) { firstRead = false; await new Promise(resolve => { releaseRead = resolve }); return route.fulfill({ json: { 'doc-a': 'emoji:1F600' } }) }
    return route.fulfill({ json: { 'doc-a': 'emoji:1F600' } })
  })
  await jsonRoute(page, '**/api/documents/tag-icons', [])
  await page.route('**/api/documents/doc-a/icon', async route => {
    const data = route.request().postDataJSON()
    if (data.icon === null) await new Promise(resolve => { releaseWrite = resolve })
    return route.fulfill({ json: data })
  })
  await mount(page, 'app/document/components/DocumentIcon.vue', { privileges: ['DOCUMENT_ACCESS'], props: { documentId: 'doc-a', title: 'Report' } })
  const button = page.getByRole('button', { name: 'Icon for document Report', exact: true })
  await expect.poll(() => Boolean(releaseRead)).toBe(true)
  await button.click()
  await jsonRoute(page, '**/api/auth/refresh', { access_token: 'renewed-session', token_type: 'bearer' })
  await page.evaluate(async () => {
    const { refreshAccessToken } = await import('/core/api.ts')
    await refreshAccessToken()
  })
  await expect(page.getByLabel('Search icons', { exact: true })).toBeVisible()
  expect(reads).toBe(1)
  await page.getByRole('combobox', { name: 'Icon library', exact: true }).click()
  await page.getByRole('option', { name: 'Unicode emoji', exact: true }).click()
  await page.getByLabel('Search icons', { exact: true }).fill('rocket')
  await page.getByRole('button', { name: 'Rocket', exact: true }).click()
  await expect(button).toContainText('🚀')
  const readResponse = page.waitForResponse(response => response.url().endsWith('/documents/icons/resolve'))
  releaseRead()
  await (await readResponse).finished()
  await expect(button).toContainText('🚀')
  await button.click()
  await page.getByRole('button', { name: 'Default icon', exact: true }).click()
  await expect.poll(() => Boolean(releaseWrite)).toBe(true)
  await page.evaluate(async () => {
    const { saveAccessToken } = await import('/core/api.ts')
    saveAccessToken('other-user')
  })
  await expect(page.getByLabel('Search icons', { exact: true })).toHaveCount(0)
  await expect(button).toContainText('😀')
  const writeResponse = page.waitForResponse(response => response.url().endsWith('/documents/doc-a/icon'))
  releaseWrite()
  await (await writeResponse).finished()
  await expect(button).toBeEnabled()
  await expect(button).toContainText('😀')
})

test('document references retain a default icon without Documents privileges and react to role changes', async ({ page }) => {
  const reads = []
  await page.route('**/api/documents/icons/resolve', route => {
    reads.push(route.request().postDataJSON())
    return route.fulfill({ json: { 'doc-a': 'emoji:1F680' } })
  })
  await mount(page, 'app/document/components/DocumentIcon.vue', {
    privileges: ['MEMORY_ACCESS'], props: { documentId: 'doc-a', title: 'Synthetic reference' },
  })
  const icon = page.getByRole('img', { name: 'Icon for document Synthetic reference', exact: true })
  const button = page.getByRole('button', { name: 'Icon for document Synthetic reference', exact: true })
  await expect(icon).toBeVisible()
  await expect(button).toHaveCount(0)
  expect(reads).toEqual([])
  await setPrivileges(page, ['DOCUMENT_ACCESS'])
  await expect(button).toContainText('🚀')
  expect(reads).toEqual([{ document_ids: ['doc-a'] }])
  await setPrivileges(page, ['MEMORY_ACCESS'])
  await expect(icon).toBeVisible()
  await expect(icon).not.toContainText('🚀')
  await expect(button).toHaveCount(0)
  expect(reads).toHaveLength(1)
})

for (const width of [1440, 390]) {
for (const location of ['list', 'tree']) {
test(`sub-documents expand recursively, recover loading and move between parents at ${width}px in the ${location}`, async ({ page }, testInfo) => {
  await page.setViewportSize({ width, height: 1000 })
  await fixture(page)
  const docs = [document, { ...document, id: 'doc-b', title: 'Child notes' },
    { ...document, id: 'doc-c', title: 'Grandchild notes' }, { ...document, id: 'doc-d', title: 'Other notes' }]
  if (location === 'tree') docs.push({ ...document, id: 'doc-f', title: 'Delivery review — A synthetic standalone briefing with a long title' })
  await jsonRoute(page, '**/api/documents/doc-d', { item: docs[3], agent_id: 7 })
  const parents = new Map([['doc-b', 'doc-a'], ['doc-c', 'doc-b']])
  const reads = [], moves = []
  let fail = true
  const inFolder = item => location === 'tree' && ['doc-a', 'doc-f'].includes(item.id)
  const entry = item => ({ item, parent_document_id: parents.get(item.id) ?? null,
    children_count: [...parents.values()].filter(id => id === item.id).length,
    tags: inFolder(item) ? [{ id: 'work', name: 'Work', parent_id: null }] : [], agent_ids: [7], writable_agent_ids: [] })
  await page.route('**/api/documents/library', route => {
    const body = route.request().postDataJSON(); reads.push(body)
    if (body.parent_document_id && fail) return route.fulfill({ status: 503, json: { detail: 'Unavailable' } })
    const entries = body.classification === 'root' ? [] : docs.filter(item => body.parent_document_id ? parents.get(item.id) === body.parent_document_id
      : body.tag_id ? body.tag_id === 'work' && inFolder(item)
      : body.classification !== 'unclassified' || (!parents.has(item.id) && !inFolder(item))).map(entry)
    return route.fulfill({ json: { entries, total: entries.length, has_more: false, keywords: [] } })
  })
  await page.route('**/api/documents/order', route => {
    const body = route.request().postDataJSON(); moves.push(body)
    parents.set(body.node.id, body.parent_document_id)
    return route.fulfill({ status: 204 })
  })
  await page.route('**/api/documents/doc-d/tags', route => {
    expect(route.request().postDataJSON()).toEqual({ tag_id: null })
    parents.delete('doc-d')
    return route.fulfill({ status: 204 })
  })
  await page.evaluate(() => window.testApp.emitSocket('document.classification', { data: { user_id: 1, list_changed: true } }))
  const list = page.getByLabel('Unclassified documents', { exact: true })
  await expect(list.getByText('Other notes', { exact: true })).toBeVisible()
  if (location === 'tree') await page.getByText('Work', { exact: true }).click()
  async function toggle(title, open) {
    if (location === 'tree') await page.getByRole('treeitem').filter({ has: page.getByText(title, { exact: true }) }).press('Space')
    else await list.getByRole('button', { name: `${open ? 'Expand' : 'Collapse'} sub-documents of ${title}`, exact: true }).click()
  }
  await toggle('Test document', true)
  const surface = location === 'tree' ? page.getByRole('tree') : list
  await expect(surface.getByRole('alert')).toBeVisible()
  fail = false
  await surface.getByRole('button', { name: 'Retry', exact: true }).click()
  const children = location === 'tree' ? page.locator('.document-tree') : list.getByLabel('Sub-documents of Test document', { exact: true })
  await expect(children.getByText('Child notes', { exact: true })).toBeVisible()
  expect(reads.filter(read => read.parent_document_id === 'doc-a').at(-1)).toMatchObject({ include_descendants: false, limit: 100 })
  await toggle('Child notes', true)
  await expect(children.getByText('Grandchild notes', { exact: true })).toBeVisible()
  const before = reads.length
  await toggle('Test document', false)
  await toggle('Test document', true)
  await expect(children.getByText('Grandchild notes', { exact: true })).toBeVisible()
  expect(reads).toHaveLength(before)
  // A remote addition invalidates cached children even while their parent is closed.
  await toggle('Test document', false)
  docs.push({ ...document, id: 'doc-e', title: 'Remote child notes' })
  parents.set('doc-e', 'doc-a')
  const rootReads = reads.filter(read => !read.parent_document_id).length
  await page.evaluate(() => window.testApp.emitSocket('document.classification', { data: {
    user_id: 1, document_ids: ['doc-a', 'doc-e'], list_changed: true,
  } }))
  await expect.poll(() => reads.filter(read => !read.parent_document_id).length).toBeGreaterThan(rootReads)
  await toggle('Test document', true)
  await expect(children.getByText('Remote child notes', { exact: true })).toBeVisible()
  await list.getByText('Other notes', { exact: true }).dragTo(children.getByText('Child notes', { exact: true }))
  await expect.poll(() => moves.at(-1)?.parent_document_id).toBe('doc-b')
  const grandchildren = children.getByLabel('Sub-documents of Child notes', { exact: true })
  await expect(grandchildren.getByText('Other notes', { exact: true })).toBeVisible()
  const bounds = await list.boundingBox()
  if (!bounds) throw new Error('The unclassified list must be visible')
  await grandchildren.getByText('Other notes', { exact: true }).dragTo(list, { targetPosition: { x: 8, y: bounds.height - 8 } })
  await expect(grandchildren.getByText('Other notes', { exact: true })).toHaveCount(0)
  await expect(list.getByText('Other notes', { exact: true })).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('sub-documents.png'), animations: 'disabled' })
  let release
  const gate = new Promise(resolve => { release = resolve })
  let pending = false
  await page.route('**/api/documents/library', async route => {
    if (route.request().postDataJSON().parent_document_id !== 'doc-b') return route.fallback()
    pending = true; await gate
    return route.fulfill({ json: { entries: [entry(docs[2])], total: 1, has_more: false, keywords: [] } })
  })
  await page.evaluate(() => window.testApp.emitSocket('document.classification', { data: { user_id: 1, document_ids: ['doc-b'] } }))
  await expect.poll(() => pending).toBe(true)
  await jsonRoute(page, '**/api/documents/tags', { user_id: 2, tags: [] })
  await jsonRoute(page, '**/api/documents/library', { entries: [], total: 0, has_more: false, keywords: [] })
  await page.evaluate(async () => {
    window.testApp.auth.$patch({ user: { id: 2, email: 'other@example.test' } })
    const { saveAccessToken } = await import('/core/api.ts')
    saveAccessToken('other-session')
  })
  release()
  await expect(page.getByText('Grandchild notes', { exact: true })).toHaveCount(0)
})
}
}

async function fixture(page, locale = 'en') {
  const readOnlyDocument = { ...document, access: { can_read: true, can_write: false } }
  await jsonRoute(page, '**/api/documents/doc-a', { item: readOnlyDocument, agent_id: 7 })
  let tags = [{ id: 'work', name: 'Work', parent_id: null, position: 1 }, { id: 'project', name: 'Project', parent_id: 'work', position: 1 }]
  const assignments = new Set()
  const requests = [], mutations = [], deletions = [], orders = []
  const icons = []
  await page.route('**/api/documents/tag-icons', route => {
    if (route.request().method() === 'POST') {
      const icon = { id: 'custom-icon', ...route.request().postDataJSON() }
      icons.push(icon)
      return route.fulfill({ json: icon })
    }
    return route.fulfill({ json: icons })
  })
  await page.route('**/api/documents/tags', route => {
    if (route.request().method() === 'POST') {
      const data = route.request().postDataJSON()
      const tag = { ...data, id: 'new-tag', position: Math.max(0, ...tags.filter(tag => tag.parent_id === data.parent_id).map(tag => tag.position)) + 1 }
      tags.push(tag); mutations.push(tag)
      return route.fulfill({ json: tag })
    }
    return route.fulfill({ json: { user_id: 1, tags } })
  })
  await page.route('**/api/documents/tags/*', route => {
    const url = new URL(route.request().url())
    const id = url.pathname.split('/').at(-1)
    if (route.request().method() === 'DELETE') {
      const branch = new Set([id])
      while (tags.some(tag => branch.has(tag.parent_id) && !branch.has(tag.id))) {
        tags.filter(tag => branch.has(tag.parent_id)).forEach(tag => branch.add(tag.id))
      }
      const documentCount = [...assignments].some(tag => branch.has(tag)) ? 1 : 0
      const deleted = url.searchParams.get('confirmed') === 'true' || (branch.size === 1 && !documentCount)
      deletions.push({ id, deleted })
      if (deleted) { tags = tags.filter(tag => !branch.has(tag.id)); if (documentCount) assignments.clear() }
      return route.fulfill({ json: { deleted, tag_count: branch.size, document_count: documentCount } })
    }
    const data = route.request().postDataJSON()
    mutations.push({ id, ...data }); tags = tags.map(tag => tag.id === id ? { ...tag, ...data } : tag)
    return route.fulfill({ json: tags.find(tag => tag.id === id) })
  })
  await page.route('**/api/documents/doc-a/tags/*', route => {
    const id = route.request().url().split('/').at(-1)
    if (route.request().method() === 'DELETE') assignments.delete(id)
    else assignments.add(id)
    return route.fulfill({ status: 204 })
  })
  await page.route('**/api/documents/order', route => {
    const data = route.request().postDataJSON(); orders.push(data)
    const moving = tags.find(tag => tag.id === data.node.id)
    const siblings = tags.filter(tag => tag.parent_id === data.parent_id && tag !== moving).sort((a, b) => a.position - b.position)
    siblings.splice(siblings.findIndex(tag => tag.id === data.anchor.id) + Number(data.after), 0, moving)
    siblings.forEach((tag, index) => { tag.position = index + 1 })
    return route.fulfill({ status: 204 })
  })
  await page.route('**/api/documents/doc-a/tags', route => {
    assignments.clear()
    const { tag_id } = route.request().postDataJSON()
    if (tag_id) assignments.add(tag_id)
    return route.fulfill({ status: 204 })
  })
  await page.route('**/api/documents/library', route => {
    const body = route.request().postDataJSON(); requests.push(body)
    const entry = { item: readOnlyDocument, agent_ids: [7, 8], writable_agent_ids: [], owner_label: 'Alice', tags: tags.filter(tag => assignments.has(tag.id)) }
    const match = body.classification !== 'root' && (body.classification !== 'unclassified' || !assignments.size)
      && (body.classification !== 'classified' || assignments.size > 0)
      && (!body.tag_id || assignments.has(body.tag_id))
    return route.fulfill({ json: { entries: match ? [entry] : [], total: match ? 1 : 0, keywords: [], has_more: false,
      owners: [{ id: 7, kind: 'agent', label: 'Alice', subtitle: '' }] } })
  })
  await mount(page, 'app/document/components/DocumentLibraryNavigation.vue', { locale, privileges: ['DOCUMENT_EDIT'], props: { selectedDocumentId: null }, containerStyle: { height: '760px', width: '400px', maxWidth: '100vw' } })
  await expect(page.getByRole('list', { name: locale === 'fr' ? 'Documents non classés' : 'Unclassified documents', exact: true }).getByText('Test document', { exact: true })).toBeVisible()
  return { requests, assignments, mutations, deletions, orders }
}

test('folder shortcuts target hover or focus, create children, and confirm deletion without intercepting typing', async ({ page }) => {
  const state = await fixture(page)
  const work = page.getByText('Work', { exact: true })
  await work.hover()
  await page.keyboard.press('F3')
  expect(await page.evaluate(() => window.testApp.events.filter(event => event.name === 'create').at(-1).args[0].id)).toBe('work')
  await page.keyboard.press('F4')
  expect(await page.evaluate(() => window.testApp.events.filter(event => event.name === 'browse').at(-1).value.id)).toBe('work')
  await page.keyboard.press('Control+F7')
  await work.dispatchEvent('keydown', { key: 'F7', repeat: true })
  expect(state.mutations).toEqual([])
  await page.keyboard.press('F7')
  await expect(page.getByRole('textbox', { name: 'Name', exact: true })).toBeVisible()
  expect(state.mutations.filter(value => value.id === 'new-tag')).toEqual([expect.objectContaining({ parent_id: 'work' })])
  // Repeated keys and editing must never create another folder or delete this one.
  await work.hover()
  await page.keyboard.press('F7')
  await page.keyboard.press('Delete')
  expect(state.mutations.filter(value => value.id === 'new-tag')).toHaveLength(1)
  expect(state.deletions).toEqual([])
  await page.keyboard.press('Escape')
  await page.getByRole('textbox', { name: 'Search document titles and content', exact: true }).focus()
  await work.hover()
  await page.keyboard.press('F7')
  expect(state.mutations.filter(value => value.id === 'new-tag')).toHaveLength(1)
  await page.mouse.click(1100, 900)
  await work.hover()
  await page.keyboard.press('F2')
  await expect(page.getByRole('textbox', { name: 'Name', exact: true })).toHaveValue('Work')
  await page.keyboard.press('Escape')
  await page.mouse.move(1100, 900)
  await work.focus()
  await page.keyboard.press('Delete')
  const dialog = page.getByRole('dialog')
  await expect(dialog).toContainText('Work')
  expect(state.deletions).toEqual([])
  await page.keyboard.press('F7')
  expect(state.mutations.filter(value => value.id === 'new-tag')).toHaveLength(1)
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click()
  await work.hover()
  await page.keyboard.press('Delete')
  await dialog.getByRole('button', { name: 'Delete folder', exact: true }).click()
  await expect(work).toHaveCount(0)
  expect(state.deletions).toEqual([{ id: 'work', deleted: true }])
})

test('document shortcuts target one row and respect read-only, protected and busy documents', async ({ page }) => {
  const entry = { item: document, agent_ids: [7], writable_agent_ids: [7] }
  await jsonRoute(page, url => url.pathname === '/api/documents/doc-a', { item: document, agent_id: 7 })
  await mount(page, 'app/document/components/DocumentLibraryDocument.vue', { props: {
    entry, treeRow: true, selectedDocumentId: null, busy: false, children: {}, loading: {}, errors: {}, expanded: [], dropTarget: null, dropPlacement: 'inside',
  } })
  await page.getByText('Test document', { exact: true }).hover()
  await page.keyboard.press('F3')
  await page.keyboard.press('F7')
  await page.keyboard.press('F4')
  await page.keyboard.press('F2')
  await page.keyboard.press('Delete')
  const commands = () => page.evaluate(() => window.testApp.events.map(event => [event.name, event.args[0]?.item?.id, event.args[1]]))
  expect(await commands()).toEqual([
    ['create', 'doc-a', undefined], ['create', 'doc-a', undefined], ['select', 'doc-a', undefined], ['action', 'doc-a', 'rename'], ['action', 'doc-a', 'delete'],
  ])
  await page.evaluate(() => window.testApp.setProps({ busy: true }))
  await page.keyboard.press('F7')
  await page.keyboard.press('Delete')
  expect(await commands()).toHaveLength(5)
  await page.evaluate(entry => window.testApp.setProps({ busy: false, entry: { ...entry, item: { ...entry.item, read_only: true } } }), entry)
  await page.keyboard.press('F2')
  await page.keyboard.press('Delete')
  expect(await commands()).toHaveLength(5)
  await page.keyboard.press('F3')
  expect(await commands()).toHaveLength(6)
  await page.evaluate(entry => window.testApp.setProps({ entry: { ...entry, item: { ...entry.item, deletion_protected: true } } }), entry)
  await page.keyboard.press('Delete')
  expect(await commands()).toHaveLength(6)
})

test('personal classification works for a read-only document by drag and survives reopening', async ({ page }, testInfo) => {
  const state = await fixture(page)
  await expectUnclassified(page)
  await expect(page.getByText('Alice', { exact: false })).toBeVisible()
  const row = page.getByText('Test document', { exact: true }).locator('xpath=ancestor::div[contains(@class,"q-item")][1]')
  await row.dragTo(page.getByText('Work', { exact: true }))
  await expect.poll(() => [...state.assignments]).toEqual(['work'])
  const orphans = page.getByLabel('Unclassified documents', { exact: true })
  await expect(orphans.getByText('Test document', { exact: true })).toHaveCount(0)
  await expect(page.getByLabel('Documents in folder Work', { exact: true }).getByText('Test document', { exact: true })).toBeVisible()
  await toggleUnclassified(page)
  const allDocuments = page.getByLabel('All documents', { exact: true })
  await expect(allDocuments.getByText('Test document', { exact: true })).toBeVisible()
  await expect.poll(() => state.requests.filter(request => request.tag_id === null).at(-1)).toMatchObject({ classification: 'all', offset: 0 })
  await toggleUnclassified(page)
  await expect(orphans.getByText('Test document', { exact: true })).toHaveCount(0)
  await row.dragTo(page.getByText('Project', { exact: true }))
  await expect.poll(() => [...state.assignments]).toEqual(['project'])
  await expect(page.getByLabel('Documents in folder Project', { exact: true }).getByText('Test document', { exact: true })).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('documents-in-folders.png'), animations: 'disabled' })
  await row.dragTo(orphans)
  await expect.poll(() => state.assignments.size).toBe(0)
  await expect(orphans.getByText('Test document', { exact: true })).toBeVisible()
  await page.getByText('Work', { exact: true }).click()
  await page.getByText('Work', { exact: true }).click()
  await expect(orphans.getByText('Test document', { exact: true })).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('personal-documents.png'), animations: 'disabled' })
  await page.evaluate(() => window.testApp.dark(true))
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(orphans.getByText('Test document', { exact: true })).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('personal-documents-mobile-dark.png'), animations: 'disabled' })
})

test('classification refreshes only affected folders and keeps other documents usable', async ({ page }) => {
  const state = await fixture(page)
  state.assignments.add('work')
  const tags = [{ id: 'work', name: 'Work', parent_id: null }, { id: 'project', name: 'Project', parent_id: 'work' }, { id: 'other', name: 'Other', parent_id: null }]
  const requests = []
  let tagReads = 0, release, delayProject = false
  await jsonRoute(page, '**/api/documents/root-doc', { item: { ...document, id: 'root-doc', title: 'Root report' }, agent_id: 7 })
  await page.route('**/api/documents/tags', route => {
    tagReads++
    return route.fulfill({ json: { user_id: 1, tags } })
  })
  await page.route('**/api/documents/library', async route => {
    const body = route.request().postDataJSON(); requests.push(body.tag_id)
    if (body.tag_id === 'project' && delayProject) await new Promise(resolve => { release = resolve })
    const entry = (id, title, tagIds = []) => ({ item: { ...document, id, title }, tags: tags.filter(tag => tagIds.includes(tag.id)), agent_ids: [7], writable_agent_ids: [] })
    const entries = body.tag_id === 'other' ? [entry('other-doc', 'Other report', ['other'])]
      : !body.tag_id ? [entry('root-doc', 'Root report')]
      : state.assignments.has(body.tag_id) ? [entry('doc-a', 'Test document', [...state.assignments])] : []
    if (body.tag_id === 'project') entries.push(entry('project-notes', 'Project notes', ['project']))
    return route.fulfill({ json: { entries, total: entries.length, keywords: [], has_more: false } })
  })
  await page.route('**/api/documents/doc-a/tags', async route => {
    state.assignments.clear(); state.assignments.add(route.request().postDataJSON().tag_id)
    // The server notifies other tabs before the mutation's HTTP response arrives.
    await page.evaluate(() => window.testApp.emitSocket('document.classification', { data: {
      user_id: 1, tag_ids: ['work', 'project'], document_ids: ['doc-a'], list_changed: false, tags_changed: false,
    } }))
    return route.fulfill({ status: 204 })
  })
  await mount(page, 'app/document/components/DocumentLibraryNavigation.vue', { props: { selectedDocumentId: null }, containerStyle: { height: '760px', width: '400px' } })
  await page.getByText('Work', { exact: true }).click()
  await page.getByText('Project', { exact: true }).click()
  await expect(page.getByText('Project notes', { exact: true })).toBeVisible()
  await page.getByText('Other', { exact: true }).click()
  await expect(page.getByText('Other report', { exact: true })).toBeVisible()
  await expect(page.getByText('Test document', { exact: true })).toBeVisible()
  const other = await page.getByText('Other report', { exact: true }).elementHandle()
  requests.length = 0; tagReads = 0; delayProject = true
  await page.getByText('Test document', { exact: true }).dragTo(page.getByText('Project', { exact: true }))
  await expect.poll(() => Boolean(release)).toBe(true)
  // A committed move is usable before the folder's authoritative refresh returns.
  await expect(page.getByLabel('Documents in folder Project', { exact: true }).getByText('Test document', { exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Create a folder', exact: true })).toBeEnabled()
  await expect(page.getByText('Other report', { exact: true })).toBeVisible()
  expect(await other.evaluate(element => element.isConnected)).toBe(true)
  await page.getByText('Other report', { exact: true }).click()
  await expect.poll(() => page.evaluate(() => window.testApp.events.filter(event => event.name === 'select').at(-1)?.args[0].item.id)).toBe('other-doc')
  await page.getByRole('tree').getByText('Root report', { exact: true }).click()
  await expect.poll(() => page.evaluate(() => window.testApp.events.filter(event => event.name === 'select').at(-1)?.args[0].item.id)).toBe('root-doc')
  expect(requests.filter(Boolean).sort()).toEqual(['project', 'work'])
  expect(tagReads).toBe(0)
  delayProject = false; release()
  await expect(page.getByLabel('Documents in folder Project', { exact: true }).getByText('Test document', { exact: true })).toBeVisible()
  expect(await other.evaluate(element => element.isConnected)).toBe(true)
  requests.length = 0
  await page.evaluate(() => window.testApp.emitSocket('document.classification', { data: {
    user_id: 1, tag_ids: [], document_ids: [], list_changed: true, tags_changed: false,
  } }))
  await expect.poll(() => requests.filter(id => id == null).length).toBe(2)
  expect(requests.filter(Boolean)).toEqual([])
  expect(await other.evaluate(element => element.isConnected)).toBe(true)
  requests.length = 0; tagReads = 0
  await page.route('**/api/documents/tags/work', route => {
    Object.assign(tags[0], route.request().postDataJSON())
    return route.fulfill({ json: tags[0] })
  })
  await editFolder(page, 'Work')
  await page.getByLabel('Name', { exact: true }).fill('Renamed work')
  await page.getByLabel('Name', { exact: true }).press('Enter')
  await expect(page.getByText('Renamed work', { exact: true })).toBeVisible()
  expect(tagReads).toBe(1)
  expect(requests).toEqual([])
  expect(await other.evaluate(element => element.isConnected)).toBe(true)
  // Rights changes remove only rows absent from the completed authoritative response.
  let releaseAccess
  const gate = new Promise(resolve => { releaseAccess = resolve })
  await page.route('**/api/documents/library', async route => {
    await gate
    await route.fulfill({ json: { entries: [], total: 0, keywords: [], has_more: false } })
  })
  await page.evaluate(() => window.testApp.emitSocket('document.invalidate', { data: {} }))
  await expect(page.getByText('Other report', { exact: true })).toBeVisible()
  await expect(page.getByRole('tree').getByText('Root report', { exact: true })).toBeVisible()
  releaseAccess()
  await expect(page.getByText('Other report', { exact: true })).toHaveCount(0)
  await expect(page.getByText('Root report', { exact: true })).toHaveCount(0)
})

test('successive committed moves stay usable during a stale folder read and a refused move can be retried', async ({ page }) => {
  const state = await fixture(page)
  state.assignments.add('work')
  let release, holdProject = false, rejectMove = false, staleReplied = false
  const gate = new Promise(resolve => { release = resolve })
  await page.route('**/api/documents/library', async route => {
    const body = route.request().postDataJSON()
    const tags = [...state.assignments].map(id => ({ id, name: id === 'work' ? 'Work' : 'Project', parent_id: id === 'work' ? null : 'work' }))
    const present = body.tag_id ? state.assignments.has(body.tag_id) : !state.assignments.size
    // Capture the old placement before waiting, just as an already-running server read can.
    const entries = present ? [{ item: document, tags, agent_ids: [7], writable_agent_ids: [] }] : []
    if (body.tag_id === 'project' && holdProject) {
      holdProject = false
      await gate
      await route.fulfill({ json: { entries, total: entries.length, has_more: false, keywords: [] } })
      staleReplied = true
      return
    }
    return route.fulfill({ json: { entries, total: entries.length, has_more: false, keywords: [] } })
  })
  await page.route('**/api/documents/doc-a/tags', route => {
    if (rejectMove) return route.fulfill({ status: 409, json: { detail: 'Placement changed' } })
    state.assignments.clear()
    const { tag_id } = route.request().postDataJSON()
    if (tag_id) state.assignments.add(tag_id)
    return route.fulfill({ status: 204 })
  })
  await page.evaluate(() => window.testApp.emitSocket('document.classification', { data: { user_id: 1, list_changed: true } }))
  await page.getByText('Work', { exact: true }).click()
  await page.getByText('Project', { exact: true }).click()
  const work = page.getByLabel('Documents in folder Work', { exact: true })
  const project = page.getByLabel('Documents in folder Project', { exact: true })
  await expect(work.getByText('Test document', { exact: true })).toBeVisible()
  holdProject = true
  await work.getByText('Test document', { exact: true }).dragTo(page.getByText('Project', { exact: true }))
  await expect.poll(() => holdProject).toBe(false)
  await expect(project.getByText('Test document', { exact: true })).toBeVisible()
  await project.getByText('Test document', { exact: true }).dragTo(page.getByText('Work', { exact: true }))
  await expect.poll(() => [...state.assignments]).toEqual(['work'])
  await expect(work.getByText('Test document', { exact: true })).toBeVisible()
  await expect(project.getByText('Test document', { exact: true })).toHaveCount(0)
  release()
  await expect.poll(() => staleReplied).toBe(true)
  await expect(work.getByText('Test document', { exact: true })).toBeVisible()
  await expect(project.getByText('Test document', { exact: true })).toHaveCount(0)
  rejectMove = true
  await work.getByText('Test document', { exact: true }).dragTo(page.getByText('Project', { exact: true }))
  await expect(page.getByText('Unable to update your classification.', { exact: true })).toBeVisible()
  await expect(work.getByText('Test document', { exact: true })).toBeVisible()
  rejectMove = false
  await work.getByText('Test document', { exact: true }).dragTo(page.getByText('Project', { exact: true }))
  await expect(project.getByText('Test document', { exact: true })).toBeVisible()
})

for (const event of ['connect', 'document.invalidate']) {
test(`${event} reconciles documents without removing rows and failed refreshes preserve usable content`, async ({ page }) => {
  const state = await fixture(page)
  // Repeated reconnects also refresh the signed-in user's avatar.
  await jsonRoute(page, '**/api/auth/me', await page.evaluate(() => window.testApp.auth.user))
  state.assignments.add('work')
  await toggleUnclassified(page)
  await page.getByText('Work', { exact: true }).click()
  const list = page.getByLabel('All documents', { exact: true })
  const tree = page.getByLabel('Documents in folder Work', { exact: true })
  await expect(tree.getByText('Test document', { exact: true })).toBeVisible()
  const listRow = await list.getByText('Test document', { exact: true }).elementHandle()
  const treeRow = await tree.getByText('Test document', { exact: true }).elementHandle()
  let release, fail = false
  const gate = new Promise(resolve => { release = resolve })
  const requests = []
  await page.route('**/api/documents/library', async route => {
    const body = route.request().postDataJSON(); requests.push(body.tag_id)
    await gate
    if (fail) return route.fulfill({ status: 503, json: { detail: 'Unavailable' } })
    const entry = { item: { ...document, title: 'Updated report', revision: 4 }, agent_ids: [7], writable_agent_ids: [], tags: [{ id: 'work', name: 'Work', parent_id: null }] }
    await route.fulfill({ json: { entries: [entry], total: 1, keywords: [], has_more: false } })
  })
  await page.evaluate(event => window.testApp.emitSocket(event, {}), event)
  await expect.poll(() => requests.length).toBe(3)
  await expect(list.getByText('Test document', { exact: true })).toBeVisible()
  await expect(tree.getByText('Test document', { exact: true })).toBeVisible()
  expect(await listRow.evaluate(element => element.isConnected)).toBe(true)
  expect(await treeRow.evaluate(element => element.isConnected)).toBe(true)
  release()
  await expect(list.getByText('Updated report', { exact: true })).toBeVisible()
  await expect(tree.getByText('Updated report', { exact: true })).toBeVisible()
  expect(await listRow.evaluate(element => element.isConnected)).toBe(true)
  expect(await treeRow.evaluate(element => element.isConnected)).toBe(true)
  fail = true
  await page.evaluate(event => window.testApp.emitSocket(event, {}), event)
  await expect(page.getByRole('alert')).toHaveCount(3)
  await expect(list.getByText('Updated report', { exact: true })).toBeVisible()
  await expect(tree.getByText('Updated report', { exact: true })).toBeVisible()
  await list.getByText('Updated report', { exact: true }).click()
  await expect.poll(() => page.evaluate(() => window.testApp.events.filter(event => event.name === 'select').at(-1)?.args[0].item.id)).toBe('doc-a')
  fail = false
  await page.getByRole('button', { name: 'Retry', exact: true }).first().click()
  await expect(page.getByRole('alert')).toHaveCount(2)
  await page.getByRole('button', { name: 'Retry', exact: true }).first().click()
  await expect(page.getByRole('alert')).toHaveCount(1)
  await page.getByRole('button', { name: 'Retry', exact: true }).click()
  await expect(page.getByRole('alert')).toHaveCount(0)

  // A second refresh wins even if the older list and folder replies arrive last.
  let releaseOld
  const obsoleteGate = new Promise(resolve => { releaseOld = resolve })
  let oldReads = 0, oldReplies = 0
  const response = title => ({ entries: [{ item: { ...document, title }, agent_ids: [7], writable_agent_ids: [], tags: [] }], total: 1, keywords: [], has_more: false })
  await page.route('**/api/documents/library', async route => {
    oldReads++
    await obsoleteGate
    await route.fulfill({ json: response('Obsolete report') })
    oldReplies++
  })
  await page.evaluate(event => window.testApp.emitSocket(event, {}), event)
  await expect.poll(() => oldReads).toBe(3)
  await page.route('**/api/documents/library', route => route.fulfill({ json: response('Latest report') }))
  await page.evaluate(event => window.testApp.emitSocket(event, {}), event)
  await expect(list.getByText('Latest report', { exact: true })).toBeVisible()
  await expect(tree.getByText('Latest report', { exact: true })).toBeVisible()
  releaseOld()
  // Superseded requests may be cancelled rather than produce a browser response.
  await expect.poll(() => oldReplies).toBe(3)
  await expect(list.getByText('Latest report', { exact: true })).toBeVisible()
  await expect(tree.getByText('Latest report', { exact: true })).toBeVisible()
  await expect(page.getByText('Obsolete report', { exact: true })).toHaveCount(0)
  for (const row of [listRow, treeRow]) expect(await row.evaluate(element => element.isConnected)).toBe(true)
})
}

test('access-token renewal keeps expanded folders, filters and document rows without browsing again', async ({ page }) => {
  const state = await fixture(page)
  state.assignments.add('work')
  await page.evaluate(() => window.testApp.emitSocket('document.classification', { data: { user_id: 1, list_changed: true } }))
  await expect(page.getByRole('tree').getByText('Test document', { exact: true })).toHaveCount(0)
  await toggleUnclassified(page)
  await page.getByText('Work', { exact: true }).click()
  await expect(page.getByLabel('Documents in folder Work', { exact: true }).getByText('Test document', { exact: true })).toBeVisible()
  const rows = await page.getByText('Test document', { exact: true }).elementHandles()
  const requests = state.requests.length
  await jsonRoute(page, '**/api/auth/refresh', { access_token: 'renewed-session', token_type: 'bearer' })
  await page.evaluate(async () => {
    const { refreshAccessToken } = await import('/core/api.ts')
    await refreshAccessToken()
  })
  await expectUnclassified(page, false)
  await expect(page.getByText('Test document', { exact: true })).toHaveCount(2)
  for (const row of rows) expect(await row.evaluate(element => element.isConnected)).toBe(true)
  expect(state.requests).toHaveLength(requests)
})

test('compact filters keep the orphan list unclassified while filtering owner, dates and sorting', async ({ page }) => {
  const { requests } = await fixture(page)
  // Filters describe local calendar days, regardless of the browser/container timezone.
  const dates = await page.evaluate(() => ({
    created_from: new Date(2026, 8, 1).toISOString(), created_until: new Date(2026, 8, 15).toISOString(),
    updated_from: new Date(2026, 8, 2).toISOString(), updated_until: new Date(2026, 8, 15).toISOString(),
  }))
  await expect(page.getByLabel('Created from', { exact: true })).toHaveCount(0)
  await page.getByRole('button', { name: 'Filters', exact: true }).click()
  await page.getByRole('combobox', { name: 'Owner', exact: true }).click()
  // Preserve the personal-owner choice without freezing team/type group ordering.
  await expect(page.getByRole('option', { name: 'Me', exact: true })).toBeVisible()
  await page.getByRole('option', { name: 'Alice', exact: true }).click()
  await page.getByLabel('Created from', { exact: true }).fill('2026-09-01')
  await page.getByLabel('Created through', { exact: true }).fill('2026-09-14')
  await page.getByLabel('Modified from', { exact: true }).fill('2026-09-02')
  await page.getByLabel('Modified through', { exact: true }).fill('2026-09-14')
  await page.getByRole('checkbox', { name: 'Descending', exact: true }).click()
  await page.getByRole('button', { name: 'Apply', exact: true }).click()
  await expect.poll(() => requests.at(-1)).toMatchObject({ classification: 'unclassified', owner_kind: 'agent', owner: 7, ...dates, sort_desc: true, limit: 50, offset: 0 })
  await expect(page.getByLabel('Created from', { exact: true })).toHaveCount(0)
  await toggleUnclassified(page)
  await expect.poll(() => requests.at(-1).classification).toBe('all')
  await page.getByRole('button', { name: 'Reset', exact: true }).click()
  await expect.poll(() => requests.at(-1).classification).toBe('unclassified')
  await expectUnclassified(page)
})

test('folder and document separator can use the full height and restores the chosen position', async ({ page }, testInfo) => {
  await fixture(page)
  const splitter = page.getByRole('separator', { name: 'Resize folders and documents' })
  await expect(splitter).toHaveAttribute('aria-valuenow', '35')
  const navigation = page.locator('.library-navigation')
  const bounds = await navigation.boundingBox()
  if (!bounds) throw new Error('Document navigation must be visible')
  for (const ratio of [0.05, 0.95]) {
    const handle = await splitter.boundingBox()
    if (!handle) throw new Error('The separator must remain reachable')
    await page.mouse.move(handle.x + handle.width / 2, handle.y + handle.height / 2)
    await page.mouse.down()
    await page.mouse.move(bounds.x + bounds.width / 2, bounds.y + bounds.height * ratio, { steps: 10 })
    await page.mouse.up()
    await expect.poll(async () => Number(await splitter.getAttribute('aria-valuenow'))).toBeCloseTo(ratio * 100, 0)
  }
  await page.screenshot({ path: testInfo.outputPath('document-separator-expanded.png'), animations: 'disabled' })
  await splitter.focus()
  for (const [key, value] of [['ArrowDown', '100'], ['ArrowUp', '0']]) {
    for (let step = 0; step < 21; step++) await page.keyboard.press(key)
    await expect(splitter).toHaveAttribute('aria-valuenow', value)
    await mount(page, 'app/document/components/DocumentLibraryNavigation.vue', { props: { selectedDocumentId: null }, containerStyle: { height: '760px', width: '400px', maxWidth: '100vw' } })
    await expect(splitter).toHaveAttribute('aria-valuenow', value)
    await splitter.focus()
  }
  await page.keyboard.press('ArrowDown')
  await expect.poll(async () => Number(await splitter.getAttribute('aria-valuenow'))).toBeGreaterThan(0)
  await expect.poll(async () => Number(await splitter.getAttribute('aria-valuenow'))).toBeLessThan(15)
})

test('tag creation, inline rename, reparenting and confirmed recursive deletion preserve documents', async ({ page }) => {
  const { mutations, assignments, deletions } = await fixture(page)
  await page.getByRole('button', { name: 'Create a folder', exact: true }).click()
  await expect.poll(() => mutations.at(-1)).toMatchObject({ name: 'New folder', parent_id: null })
  await expect(page.getByLabel('Name', { exact: true })).toBeFocused()
  await page.keyboard.type('Reading')
  await page.getByLabel('Name', { exact: true }).press('Enter')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page.getByLabel('Name', { exact: true })).toHaveCount(0)
  await expect(page.getByText('Reading', { exact: true })).toBeVisible()
  await editFolder(page, 'Reading')
  await page.getByLabel('Name', { exact: true }).fill('Books')
  await page.getByLabel('Name', { exact: true }).press('Escape')
  await expect(page.getByText('Reading', { exact: true })).toBeVisible()
  await editFolder(page, 'Reading')
  await page.getByLabel('Name', { exact: true }).fill('Books')
  await page.getByLabel('Name', { exact: true }).press('Enter')
  await expect(page.getByText('Books', { exact: true })).toBeVisible()
  await page.getByText('Books', { exact: true }).dragTo(page.getByText('Work', { exact: true }))
  await expect.poll(() => mutations.at(-1)).toMatchObject({ id: 'new-tag', parent_id: 'work' })
  await page.getByText('Books', { exact: true }).dragTo(page.getByRole('button', { name: 'Create a folder', exact: true }).locator('..'))
  await expect.poll(() => mutations.at(-1)).toMatchObject({ id: 'new-tag', parent_id: null })
  await mount(page, 'app/document/components/DocumentLibraryNavigation.vue', { props: { selectedDocumentId: null }, containerStyle: { height: '760px', width: '400px' } })
  // The moved folder remains accessible while its former parent is collapsed.
  await expect(page.getByText('Project', { exact: true })).not.toBeVisible()
  await expect(page.getByText('Books', { exact: true })).toBeVisible()
  await page.getByText('Books', { exact: true }).dragTo(page.getByText('Work', { exact: true }))
  await expect.poll(() => mutations.at(-1)).toMatchObject({ id: 'new-tag', parent_id: 'work' })
  const splitter = page.getByRole('separator', { name: 'Resize folders and documents' })
  await splitter.focus(); await page.keyboard.press('ArrowDown')
  await expect.poll(() => page.evaluate(() => Number(localStorage.getItem('galaris:document-library-split:1')))).toBeGreaterThan(35)
  await page.getByText('Test document', { exact: true }).dragTo(page.getByText('Work', { exact: true }))
  await expect.poll(() => [...assignments]).toEqual(['work'])
  await folderAction(page, 'Work', 'Delete folder')
  await expect(page.getByRole('dialog')).toBeVisible()
  await page.getByRole('button', { name: 'Cancel', exact: true }).click()
  await expect(page.getByText('Work', { exact: true })).toBeVisible()
  await expect.poll(() => [...assignments]).toEqual(['work'])
  await folderAction(page, 'Work', 'Delete folder')
  await page.route('**/api/documents/tags/work?confirmed=true', route => route.fulfill({ status: 500, json: { detail: 'Unavailable' } }))
  await page.getByRole('dialog').getByRole('button', { name: 'Delete folder', exact: true }).click()
  await expect(page.getByText('Unable to update your classification.', { exact: true })).toBeVisible()
  await expect(page.getByRole('dialog')).toBeVisible()
  expect([...assignments]).toEqual(['work'])
  await page.unroute('**/api/documents/tags/work?confirmed=true')
  await page.getByRole('dialog').last().getByRole('button', { name: 'Delete folder', exact: true }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page.getByText('Project', { exact: true })).toHaveCount(0)
  await expect(page.getByText('Books', { exact: true })).toHaveCount(0)
  await expect(page.getByLabel('Unclassified documents', { exact: true }).getByText('Test document', { exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Create a folder', exact: true }).click()
  await page.getByLabel('Name', { exact: true }).fill('Empty')
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await folderAction(page, 'Empty', 'Delete folder')
  await expect(page.getByText('Empty', { exact: true })).toHaveCount(0)
  await expect(page.getByRole('dialog')).toHaveCount(0)
  expect(deletions.at(-1)).toMatchObject({ deleted: true })
})

test('tree loads only requested virtual ranges, retries, ignores list search and discards closed-branch responses', async ({ page }) => {
  const { requests } = await fixture(page)
  expect(requests.every(request => request.tag_id == null && ['unclassified', 'root'].includes(request.classification))).toBe(true)
  const branchRequests = []
  let fail = true
  let release
  let delayed = false
  let fresh = false
  await page.route('**/api/documents/library', async route => {
    const body = route.request().postDataJSON()
    if (!body.tag_id) return route.fallback()
    branchRequests.push(body)
    if (fail) return route.fulfill({ status: 500, json: { detail: 'Unavailable' } })
    const isFresh = fresh
    if (delayed) await new Promise(resolve => { release = resolve })
    const all = Array.from({ length: isFresh ? 1 : 502 }, (_, index) => ({
      item: { ...document, id: `tag-doc-${index}`, title: isFresh ? 'Fresh result' : `Tag report ${index + 1}` },
      tags: [{ id: 'work', name: 'Work', parent_id: null }], agent_ids: [7], writable_agent_ids: [], owner_label: 'Alice',
    }))
    await route.fulfill({ json: { entries: all.slice(body.offset, body.offset + body.limit), total: all.length, keywords: [], has_more: body.offset + body.limit < all.length } })
  })
  await page.getByText('Work', { exact: true }).click()
  await expect(page.getByRole('alert')).toBeVisible()
  fail = false
  await page.getByRole('button', { name: 'Retry', exact: true }).click()
  const branch = page.locator('.q-tree')
  await expect(branch.getByText('1–100', { exact: true })).toBeVisible()
  expect(branchRequests.at(-1)).toMatchObject({ tag_id: 'work', include_descendants: false, limit: 100, offset: 0 })
  await branch.getByText('1–100', { exact: true }).click()
  await expect(branch.getByText('Tag report 1', { exact: true })).toBeVisible()
  await branch.getByText('501–502', { exact: true }).click()
  await expect.poll(() => branchRequests.at(-1).offset).toBe(500)
  expect(branchRequests.at(-1)).toMatchObject({ tag_id: 'work', include_descendants: false, limit: 100, offset: 500 })
  await expect(branch.getByText('Tag report 502', { exact: true })).toHaveCount(1)
  await expect(branch.getByLabel('Documents per page')).toHaveCount(0)
  const requestCount = branchRequests.length
  await page.getByRole('textbox', { name: /search/i }).fill('list only')
  await expect.poll(() => requests.at(-1).query).toBe('list only')
  expect(branchRequests).toHaveLength(requestCount)
  await expect(branch.getByText('Tag report 1', { exact: true })).toBeVisible()
  await page.getByText('Work', { exact: true }).click()
  delayed = true
  await page.evaluate(() => window.testApp.emitSocket('document.classification', { data: {
    user_id: 1, tag_ids: ['work'], document_ids: [], tags_changed: false, list_changed: false,
  } }))
  await page.getByText('Work', { exact: true }).click()
  await expect.poll(() => Boolean(release)).toBe(true)
  await page.getByText('Work', { exact: true }).click()
  delayed = false; fresh = true
  await page.getByText('Work', { exact: true }).click()
  await expect(branch.getByText('Fresh result', { exact: true })).toBeVisible()
  release()
  await expect(branch.getByText('Tag report 1', { exact: true })).toHaveCount(0)
  await expect(page.getByLabel('Unclassified documents', { exact: true }).getByText('Fresh result', { exact: true })).toHaveCount(0)
})

test('folder actions edit name and icon without toggling the branch or requiring a double click', async ({ page }) => {
  const { mutations } = await fixture(page)
  const icon = page.getByRole('button', { name: 'Icon for folder Work', exact: true })
  await icon.click()
  await expect(page.getByText('Project', { exact: true })).toBeVisible()
  await expect(page.getByLabel('Search icons', { exact: true })).toHaveCount(0)
  await icon.click()
  await expect(page.getByText('Project', { exact: true })).toHaveCount(0)
  await page.getByRole('tree').getByText('Work', { exact: true }).dblclick()
  await expect(page.getByLabel('Name', { exact: true })).toHaveCount(0)
  await editFolder(page, 'Work')
  await page.getByLabel('Name', { exact: true }).fill('Renamed folder')
  await icon.click()
  await page.getByRole('button', { name: 'Blue folder', exact: true }).click()
  await expect.poll(() => mutations.at(-1)).toMatchObject({ id: 'work', name: 'Renamed folder', icon: 'folder:blue' })
  await expect(page.getByLabel('Name', { exact: true })).toHaveCount(0)
  await expect(page.getByText('Renamed folder', { exact: true })).toBeVisible()
  await editFolder(page, 'Renamed folder')
  await expect(page.getByLabel('Name', { exact: true })).toHaveValue('Renamed folder')
  await page.getByLabel('Name', { exact: true }).press('Escape')
  expect(mutations).toHaveLength(1)
})

for (const width of [1440, 390]) {
test(`folder context menu keeps actions on the right folder and supports dismissal and keyboard at ${width}px`, async ({ page }, testInfo) => {
  await page.setViewportSize({ width, height: 1000 })
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write'])
  const { mutations } = await fixture(page)
  if (width < 1024) await page.evaluate(() => window.testApp.dark(true))
  const work = page.getByRole('button', { name: 'Icon for folder Work', exact: true })
  const menu = page.getByRole('menu', { name: 'Actions for folder Work', exact: true })
  const menuButton = page.getByRole('button', { name: 'Actions for folder Work', exact: true })
  await work.hover()
  await page.locator('.library-navigation').screenshot({ path: testInfo.outputPath('folder-menu-button.png'), animations: 'disabled' })
  await menuButton.click()
  await expect(menu).toBeVisible()
  await menuButton.click()
  await expect(menu).toHaveCount(0)
  await menuButton.press('Enter')
  await menu.getByRole('menuitem', { name: 'Copy folder URL', exact: true }).click()
  await expect(menu).toHaveCount(0)
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe('document://folders/work/')
  expect(await page.evaluate(() => window.testApp.events.filter(event => ['browse', 'create'].includes(event.name)))).toEqual([])
  await work.click({ button: 'right' })
  for (const name of ['Show as a list', 'Create a document in Text format', 'Create a document in Data format', 'New document from…', 'Create a subfolder',
    'Create a folder below', 'Edit folder', 'Delete folder',
    'Sort by name (A → Z)', 'Sort by name (Z → A)', 'Expand all in this folder', 'Collapse all in this folder']) {
    await expect(menu.getByRole('menuitem', { name, exact: true })).toBeVisible()
  }
  await expect(page.getByText('Project', { exact: true })).toHaveCount(0)
  await page.mouse.move(width - 8, 990)
  await expect(menu).toBeVisible()
  await page.locator('.library-navigation').screenshot({ path: testInfo.outputPath('folder-context-target.png'), animations: 'disabled' })
  await menu.screenshot({ path: testInfo.outputPath('folder-context-menu.png'), animations: 'disabled' })
  await menu.getByRole('menuitem', { name: 'New document from…', exact: true }).click()
  await expect.poll(() => page.evaluate(() => window.testApp.events.filter(event => event.name === 'create').at(-1)?.args[3])).toBe('import')
  expect(await page.evaluate(() => window.testApp.events.filter(event => event.name === 'create').at(-1)?.args[0]?.id)).toBe('work')
  await work.click({ button: 'right' })
  await page.keyboard.press('Escape')
  await expect(menu).toHaveCount(0)
  expect(mutations).toEqual([])
  await work.click({ button: 'right' })
  await page.mouse.click(width - 8, 990)
  await expect(menu).toHaveCount(0)
  // Escape and backdrop dismissal above remain usable even when the menu covers the row.
  const trigger = page.getByRole('tree').getByText('Work', { exact: true })
  await trigger.focus()
  await page.keyboard.press('Shift+F10')
  await expect(menu).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(menu).toHaveCount(0)
  await work.click({ button: 'right' })
  await menu.getByRole('menuitem', { name: 'Create a document in Text format', exact: true }).click()
  await expect(menu).toHaveCount(0)
  await expect.poll(() => page.evaluate(() => window.testApp.events.filter(event => event.name === 'create').at(-1)?.args[0]?.id)).toBe('work')
  await page.getByRole('tree').getByText('Work', { exact: true }).focus()
  await page.keyboard.press('Shift+F10')
  await menu.getByRole('menuitem', { name: 'Expand all in this folder', exact: true }).press('Enter')
  await expect(page.getByText('Project', { exact: true })).toBeVisible()
  await page.getByText('Project', { exact: true }).click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Edit folder', exact: true }).click()
  await expect(page.getByLabel('Name', { exact: true })).toBeFocused()
  await page.getByLabel('Name', { exact: true }).fill('Renamed project')
  await page.getByLabel('Name', { exact: true }).press('Enter')
  await expect.poll(() => mutations.at(-1)).toMatchObject({ id: 'project', name: 'Renamed project', parent_id: 'work' })
  await page.getByText('Renamed project', { exact: true }).click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Create a subfolder', exact: true }).click()
  await expect(page.getByLabel('Name', { exact: true })).toBeFocused()
  await expect.poll(() => mutations.at(-1)).toMatchObject({ name: 'New folder', parent_id: 'project' })
  await page.getByLabel('Name', { exact: true }).press('Escape')
  // Keyboard context access opens the same complete menu; shortcuts remain usable.
  await trigger.focus()
  await page.keyboard.press('Shift+F10')
  await page.getByRole('menuitem', { name: 'Edit folder', exact: true }).click()
  await expect(page.getByLabel('Name', { exact: true })).toHaveValue('Work')
  await page.getByLabel('Name', { exact: true }).press('Escape')
  await folderAction(page, 'Work', 'Edit folder')
  await expect(page.getByLabel('Name', { exact: true })).toHaveValue('Work')
})
}

for (const [folder, parent] of [['Work', null], ['Project', 'work']]) {
  test(`folder actions create a sibling immediately below ${folder} and preserve its position`, async ({ page }, testInfo) => {
    const { orders, mutations, requests } = await fixture(page)
    if (parent) await page.getByText('Work', { exact: true }).click()
    await folderAction(page, folder, 'Create a folder below')
    await expect(page.getByLabel('Name', { exact: true })).toBeFocused()
    expect(orders).toEqual([{ node: { kind: 'tag', id: 'new-tag' }, parent_id: parent, anchor: { kind: 'tag', id: folder.toLowerCase() }, after: true }])
    await page.getByLabel('Name', { exact: true }).fill('Sibling')
    await page.getByLabel('Name', { exact: true }).press('Enter')
    await expect.poll(() => mutations.at(-1)).toMatchObject({ name: 'Sibling', parent_id: parent })
    const names = parent ? ['Work', 'Project', 'Sibling'] : ['Work', 'Sibling']
    await expect(page.locator('.document-tree .tag-name')).toHaveText(names)
    await mount(page, 'app/document/components/DocumentLibraryNavigation.vue', { props: { selectedDocumentId: null }, containerStyle: { height: '760px', width: '400px' } })
    if (parent) await page.getByText('Work', { exact: true }).click()
    await expect(page.locator('.document-tree .tag-name')).toHaveText(names)
    const sibling = page.getByText('Sibling', { exact: true })
    await sibling.click()
    await expect(page.getByText('Empty folder', { exact: true })).toBeVisible()
    const requestCount = requests.length
    await sibling.click()
    await expect(page.getByText('Empty folder', { exact: true })).toBeHidden()
    await sibling.click()
    await expect(page.getByText('Empty folder', { exact: true })).toBeVisible()
    expect(requests).toHaveLength(requestCount)
    await page.getByText(folder, { exact: true }).click({ button: 'right' })
    await page.locator('.library-navigation').screenshot({ path: testInfo.outputPath('folder-toolbar.png'), animations: 'disabled' })
    await page.keyboard.press('Escape')
    // Keyboard activation opens the complete action menu.
    await page.mouse.move(700, 700)
    const actions = page.getByText(folder, { exact: true })
    await actions.focus(); await page.keyboard.press('Shift+F10')
    await page.getByRole('menuitem', { name: 'Edit folder', exact: true }).press('Enter')
    await expect(page.getByLabel('Name', { exact: true })).toHaveValue(folder)
    await page.getByLabel('Name', { exact: true }).press('Escape')
    await page.setViewportSize({ width: 390, height: 844 })
    await page.evaluate(() => window.testApp.dark(true))
    await page.locator('.library-navigation').screenshot({ path: testInfo.outputPath('folder-toolbar-mobile-dark.png'), animations: 'disabled' })
    await folderAction(page, folder, 'Edit folder')
    await expect(page.getByLabel('Name', { exact: true })).toHaveValue(folder)
  })
}

test('a folder created through its actions remains editable when positioning fails', async ({ page }) => {
  await fixture(page)
  await page.route('**/api/documents/order', route => route.fulfill({ status: 409, json: { detail: 'Stale anchor' } }))
  await folderAction(page, 'Work', 'Create a folder below')
  await expect(page.getByText('The folder was created, but could not be positioned. You can move it.', { exact: true })).toBeVisible()
  await expect(page.getByLabel('Name', { exact: true })).toBeFocused()
  await page.getByLabel('Name', { exact: true }).fill('Kept folder')
  await page.getByLabel('Name', { exact: true }).press('Enter')
  await expect(page.getByText('Kept folder', { exact: true })).toBeVisible()
})

test('each tag creates a child and its icon picker searches Unicode emojis and reuses uploads', async ({ page }, testInfo) => {
  const { mutations } = await fixture(page)
  await folderAction(page, 'Work', 'Create a subfolder')
  await expect.poll(() => mutations.at(-1)).toMatchObject({ name: 'New folder', parent_id: 'work' })
  await expect(page.getByLabel('Name', { exact: true })).toBeFocused()
  await page.keyboard.type('Reading')
  await page.getByLabel('Name', { exact: true }).press('Enter')
  await expect.poll(() => mutations.at(-1)).toMatchObject({ name: 'Reading', parent_id: 'work' })
  await expect(page.getByLabel('Name', { exact: true })).toHaveCount(0)
  await expect(page.getByText('Reading', { exact: true })).toBeVisible()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  const icon = page.getByRole('button', { name: 'Icon for folder Reading', exact: true })
  await openFolderIcon(icon)
  await expect(page.getByRole('combobox', { name: 'Icon library', exact: true })).toHaveValue('Folders')
  await page.getByRole('combobox', { name: 'Icon library', exact: true }).click()
  await page.getByRole('option', { name: 'Unicode emoji', exact: true }).click()
  await page.getByLabel('Search icons', { exact: true }).fill('rocket')
  const rocket = page.getByRole('button', { name: 'Rocket', exact: true })
  await expect(rocket).toBeVisible()
  await expect(rocket.locator('.tag-unicode-icon')).toContainText('🚀')
  await rocket.click()
  await expect.poll(() => mutations.at(-1).icon).toBe('emoji:1F680')
  await expect(page.getByLabel('Search icons', { exact: true })).toHaveCount(0)
  await openFolderIcon(icon)
  await page.getByRole('button', { name: 'Default icon', exact: true }).click()
  await expect.poll(() => mutations.at(-1).icon).toBeNull()
  await expect(page.getByLabel('Search icons', { exact: true })).toHaveCount(0)
  await openFolderIcon(icon)
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><path d="M0 10L5 0L10 10Z"/>${' '.repeat(100_000)}</svg>`
  await page.locator('input[type=file]').setInputFiles({ name: 'Triangle.svg', mimeType: 'image/svg+xml', buffer: Buffer.from(svg) })
  await expect.poll(() => mutations.at(-1).icon).toMatch(/^data:image\/svg\+xml;base64,/)
  const uploaded = mutations.at(-1).icon
  expect(Buffer.from(uploaded.split(',')[1], 'base64').toString()).toBe(svg)
  await expect(page.getByLabel('Search icons', { exact: true })).toHaveCount(0)
  await openFolderIcon(page.getByRole('button', { name: 'Icon for folder Work', exact: true }))
  await page.getByRole('combobox', { name: 'Icon library', exact: true }).click()
  await page.getByRole('option', { name: 'My icons', exact: true }).click()
  await page.getByLabel('Search icons', { exact: true }).fill('Triangle')
  await page.getByRole('button', { name: 'Triangle', exact: true }).click()
  await expect.poll(() => mutations.at(-1)).toMatchObject({ id: 'work', icon: uploaded })
  await expect(page.getByLabel('Search icons', { exact: true })).toHaveCount(0)
  for (const format of ['png', 'jpeg', 'webp']) {
    const image = await page.evaluate(format => {
      const canvas = document.createElement('canvas'); canvas.width = 16; canvas.height = 8
      canvas.getContext('2d').fillRect(0, 0, 16, 8)
      return canvas.toDataURL(`image/${format}`)
  }, format)
  await openFolderIcon(page.getByRole('button', { name: 'Icon for folder Work', exact: true }))
  await page.locator('input[type=file]').setInputFiles({ name: `Synthetic raster.${format}`, mimeType: `image/${format}`, buffer: Buffer.from(image.split(',')[1], 'base64') })
  await expect.poll(() => mutations.at(-1)).toMatchObject({ id: 'work', icon: image })
  const rendered = page.getByRole('button', { name: 'Icon for folder Work', exact: true }).locator('img')
  await expect.poll(() => rendered.evaluate(image => image.naturalWidth)).toBe(16)
  }
  await openFolderIcon(page.getByRole('button', { name: 'Icon for folder Work', exact: true }))
  await page.getByRole('combobox', { name: 'Icon library', exact: true }).click()
  await page.getByRole('option', { name: 'Unicode emoji', exact: true }).click()
  await page.getByLabel('Search icons', { exact: true }).fill('')
  await expect(page.getByRole('button', { name: 'Grinning face', exact: true })).toBeVisible()
  await expect(page.locator('.q-menu:has(.tag-icon-picker)')).toHaveCSS('opacity', '1')
  await page.locator('.tag-icon-picker').screenshot({ path: testInfo.outputPath('tag-icons.png') })
  await page.evaluate(() => window.testApp.dark(true))
  await page.setViewportSize({ width: 390, height: 844 })
  await page.keyboard.press('Escape')
  await expect(page.getByLabel('Search icons', { exact: true })).toHaveCount(0)
  await openFolderIcon(page.getByRole('button', { name: 'Icon for folder Work', exact: true }))
  await expect(page.locator('.q-menu:has(.tag-icon-picker)')).toHaveCSS('opacity', '1')
  await page.screenshot({ path: testInfo.outputPath('tag-icons-mobile-dark.png'), animations: 'disabled' })
  await page.keyboard.press('Escape')
  await expect(page.getByLabel('Search icons', { exact: true })).toHaveCount(0)
})

test('icon palette recovers a loading error and preserves the tag after a server-rejected upload', async ({ page }) => {
  const { mutations } = await fixture(page)
  let fail = true
  let rejectedUploads = 0
  await page.route('**/api/documents/tag-icons', route => {
    if (route.request().method() === 'POST') {
      rejectedUploads++
      return route.fulfill({ status: 400, json: { detail: 'Synthetic invalid image' } })
    }
    return route.fulfill(fail ? { status: 500, json: { detail: 'Unavailable' } }
      : { json: [{ id: 'saved', name: 'Saved icon', data: '/tag-icons/openmoji/1F680.svg' }] })
  })
  const trigger = page.getByRole('button', { name: 'Icon for folder Work', exact: true })
  await trigger.focus()
  await trigger.press('F2')
  await trigger.focus()
  await trigger.press('Enter')
  await expect(page.getByRole('alert')).toContainText('Could not load your icons.')
  fail = false
  await page.getByRole('button', { name: 'Retry', exact: true }).click()
  await page.getByRole('combobox', { name: 'Icon library', exact: true }).click()
  await page.getByRole('option', { name: 'My icons', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Saved icon', exact: true })).toBeVisible()
  await expect(page.getByRole('alert')).toHaveCount(0)
  // A server refusal remains visible even for a large upload.
  await page.locator('input[type=file]').setInputFiles({ name: 'Server-rejected.svg', mimeType: 'image/svg+xml',
    buffer: Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg">${' '.repeat(65537)}</svg>`) })
  await expect(page.getByRole('alert')).toBeVisible()
  expect(rejectedUploads).toBe(1)
  await expect(page.getByRole('button', { name: 'Saved icon', exact: true })).toBeVisible()
  expect(mutations).toEqual([])
  await page.keyboard.press('Escape')
  await expect(page.getByLabel('Search icons', { exact: true })).toHaveCount(0)
})

test('French icon search reaches Unicode, colored folders and both icon fonts and preserves the choice', async ({ page }, testInfo) => {
  const { mutations, requests } = await fixture(page, 'fr')
  const trigger = page.getByRole('button', { name: 'Icône du dossier Work', exact: true })
  const search = page.getByLabel('Rechercher une icône', { exact: true })
  const selectFamily = async name => {
    await page.getByRole('combobox', { name: 'Bibliothèque d’icônes', exact: true }).click()
    await page.getByRole('option', { name, exact: true }).click()
    await search.fill('')
  }
  await openFolderIcon(trigger)
  await expect(page.getByRole('combobox', { name: 'Bibliothèque d’icônes', exact: true })).toHaveValue('Dossiers')
  await expect(page.getByRole('button', { name: /^Dossier ouvert/ })).toHaveCount(0)
  await selectFamily('Émojis Unicode')
  await search.fill('loutre')
  await page.getByRole('button', { name: 'Loutre', exact: true }).click()
  await expect.poll(() => mutations.at(-1).icon).toBe('emoji:1F9A6')
  await expect(search).toHaveCount(0)
  await expect(trigger.locator('.tag-unicode-icon')).toContainText('🦦')

  await openFolderIcon(trigger)
  await selectFamily('Dossiers')
  await page.getByRole('button', { name: 'Dossier bleu', exact: true }).click()
  await expect.poll(() => mutations.at(-1).icon).toBe('folder:blue')
  await expect(search).toHaveCount(0)
  await expect(trigger.locator('svg')).toBeVisible()
  await expect(trigger.locator('svg')).toHaveAttribute('data-folder-expanded', 'false')
  await page.getByText('Work', { exact: true }).click()
  await expect.poll(() => requests.some(request => request.tag_id === 'work' && !request.include_descendants)).toBe(true)
  await expect(trigger.locator('svg')).toHaveAttribute('data-folder-expanded', 'true')
  await page.getByText('Work', { exact: true }).click()
  await expect(page.getByLabel('Documents du dossier Work', { exact: true })).toHaveCount(0)
  await expect(trigger.locator('svg')).toHaveAttribute('data-folder-expanded', 'false')

  await openFolderIcon(trigger)
  await selectFamily('Material Design')
  await search.fill('serveur')
  const server = page.getByRole('button', { name: 'Server', exact: true })
  await expect(server.locator('.mdi-server')).toBeVisible()
  await server.click()
  await expect.poll(() => mutations.at(-1).icon).toBe('font:mdi:server')
  await expect(search).toHaveCount(0)
  await expect(trigger.locator('.mdi-server')).toBeVisible()

  await openFolderIcon(trigger)
  await selectFamily('Font Awesome')
  await search.fill('base donnees')
  const database = page.getByRole('button', { name: 'Database', exact: true })
  await expect(database.locator('.fa-database')).toBeVisible()
  await database.click()
  await expect.poll(() => mutations.at(-1).icon).toBe('font:fas:database')
  await expect(search).toHaveCount(0)
  await expect(trigger.locator('.fa-database')).toBeVisible()
  await openFolderIcon(trigger)
  await search.fill('')
  await expect(page.locator('.q-menu:has(.tag-icon-picker)')).toHaveCSS('opacity', '1')
  await page.evaluate(() => document.fonts.ready)
  await page.locator('.tag-icon-picker').screenshot({ path: testInfo.outputPath('font-palette.png') })
})

test('failed moves keep existing classification and inline rename failures retain the edit', async ({ page }) => {
  const { assignments } = await fixture(page)
  assignments.add('work')
  await page.route('**/api/documents/doc-a/tags', route => route.fulfill({ status: 500, json: { detail: 'Unavailable' } }))
  await page.getByText('Test document', { exact: true }).dragTo(page.getByText('Work', { exact: true }))
  await expect(page.getByText('Unable to update your classification.', { exact: true })).toBeVisible()
  expect([...assignments]).toEqual(['work'])
  await page.route('**/api/documents/tags/work', route => route.fulfill({ status: 500, json: { detail: 'Unavailable' } }))
  await editFolder(page, 'Work')
  await page.getByLabel('Name', { exact: true }).fill('Changed')
  await page.getByLabel('Name', { exact: true }).press('Enter')
  await expect(page.getByLabel('Name', { exact: true })).toHaveValue('Changed')
  await expect(page.getByLabel('Name', { exact: true })).toBeEnabled()
  await page.getByLabel('Name', { exact: true }).press('Escape')
  await expect(page.getByText('Work', { exact: true })).toBeVisible()
  let attempts = 0
  await page.route('**/api/documents/tags', route => {
    if (route.request().method() !== 'POST') return route.fallback()
    attempts++
    return route.fulfill({ status: 500, json: { detail: 'Unavailable' } })
  })
  const create = page.getByRole('button', { name: 'Create a folder', exact: true })
  await create.click()
  await expect.poll(() => attempts).toBe(1)
  await expect(create).toBeEnabled()
  await expect(page.getByLabel('Name', { exact: true })).toHaveCount(0)
  await expect(page.getByRole('tree').getByText('New folder', { exact: true })).toHaveCount(0)
})

test('late search responses cannot replace current results and request errors can be retried', async ({ page }) => {
  await jsonRoute(page, '**/api/documents/doc-a', { item: document, agent_id: 7 })
  await jsonRoute(page, '**/api/documents/tags', { user_id: 1, tags: [] })
  let release, slowRequested = false, fail = true
  const gate = new Promise(resolve => { release = resolve })
  await page.route('**/api/documents/library', async route => {
    const body = route.request().postDataJSON()
    if (body.query === 'slow') { slowRequested = true; await gate }
    if (body.query === 'error' && fail) return route.fulfill({ status: 500, json: { detail: 'Unavailable' } })
    await route.fulfill({ json: { entries: [{ item: { ...document, title: body.query || 'Initial' }, agent_ids: [], writable_agent_ids: [], tags: [] }], total: 1, keywords: [], has_more: false } })
  })
  await mount(page, 'app/document/components/DocumentLibraryNavigation.vue', { props: { selectedDocumentId: null }, containerStyle: { height: '760px', width: '400px' } })
  const search = page.getByRole('textbox', { name: /search/i })
  await search.fill('slow')
  await expect.poll(() => slowRequested).toBe(true)
  await search.fill('current')
  await expect(page.getByRole('list', { name: 'Unclassified documents', exact: true }).getByText('current', { exact: true })).toBeVisible()
  release()
  await expect(page.getByText('slow', { exact: true })).toHaveCount(0)
  await search.fill('error')
  await expect(page.getByRole('button', { name: 'Retry', exact: true })).toBeVisible()
  await expect(page.getByRole('list', { name: 'Unclassified documents', exact: true }).getByText('current', { exact: true })).toBeVisible()
  fail = false
  await page.getByRole('button', { name: 'Retry', exact: true }).click()
  await expect(page.getByRole('list', { name: 'Unclassified documents', exact: true }).getByText('error', { exact: true })).toBeVisible()
})

test('switching user clears private tags and restores that user’s panel preference', async ({ page }) => {
  await fixture(page)
  await toggleUnclassified(page)
  await expectUnclassified(page, false)
  await jsonRoute(page, '**/api/documents/tags', { user_id: 2, tags: [{ id: 'other', name: 'Other user tag', parent_id: null }] })
  await jsonRoute(page, '**/api/documents/library', { entries: [], total: 0, keywords: [], has_more: false })
  await page.evaluate(async () => {
    localStorage.setItem('galaris:document-library-split:2', '45')
    window.testApp.auth.$patch({ user: { id: 2, email: 'other@example.invalid' } })
    const { saveAccessToken } = await import('/core/api.ts')
    saveAccessToken('other-session')
  })
  await expect(page.getByText('Work', { exact: true })).toHaveCount(0)
  await expect(page.getByText('Test document', { exact: true })).toHaveCount(0)
  await expect(page.getByText('Other user tag', { exact: true })).toBeVisible()
  await expectUnclassified(page)
  await expect(page.getByRole('separator', { name: 'Resize folders and documents' })).toHaveAttribute('aria-valuenow', '45')
})

test('folder-first ordering, alphabetical sorting and recursive expansion preserve personal order', async ({ page }, testInfo) => {
  const tags = [
    { id: 'work', name: 'Work', parent_id: null, position: 1 },
    { id: 'reading', name: 'Reading', parent_id: null, position: 2 },
    { id: 'child', name: 'Child', parent_id: 'work', position: 2 },
  ]
  const docs = [
    { id: 'alpha', title: 'Alpha', parent: 'work', position: 1, listPosition: 1 },
    { id: 'beta', title: 'Beta', parent: 'work', position: 3, listPosition: 2 },
    { id: 'gamma', title: 'Gamma', parent: null, position: 0, listPosition: 3 },
    { id: 'delta', title: 'Delta', parent: null, position: 0, listPosition: 4 },
    { id: 'child-notes', title: 'Child notes', parent: 'child', position: 1, listPosition: 5 },
  ]
  const moves = []
  const branchReads = []
  let sortFailure = false
  let fail = false
  for (const doc of docs) {
    await jsonRoute(page, `**/api/documents/${doc.id}`, {
      item: { ...document, id: doc.id, title: doc.title }, agent_id: 7,
    })
  }
  await page.route('**/api/documents/tags', route => route.fulfill({ json: { user_id: 1, tags } }))
  await page.route('**/api/documents/library', route => {
    const body = route.request().postDataJSON()
    branchReads.push(body.tag_id)
    const selected = body.classification === 'root' ? [] : docs.filter(doc => body.tag_id ? doc.parent === body.tag_id : body.classification !== 'unclassified' || !doc.parent)
      .sort((a, b) => body.tag_id ? a.position - b.position : a.listPosition - b.listPosition)
    return route.fulfill({ json: { entries: selected.map(doc => ({ item: { ...document, id: doc.id, title: doc.title },
      position: body.tag_id ? doc.position : doc.listPosition, tags: tags.filter(tag => tag.id === doc.parent), agent_ids: [7], writable_agent_ids: [] })), total: selected.length, keywords: [], has_more: false } })
  })
  await page.route('**/api/documents/order', route => {
    const data = route.request().postDataJSON(); moves.push(data)
    if (fail) return route.fulfill({ status: 500, json: { detail: 'Unavailable' } })
    const field = data.list_only ? 'listPosition' : 'position'
    const moving = (data.node.kind === 'tag' ? tags : docs).find(row => row.id === data.node.id)
    if (!data.list_only) moving[data.node.kind === 'tag' ? 'parent_id' : 'parent'] = data.parent_id
    const siblings = (data.list_only ? docs : [...tags.filter(tag => tag.parent_id === data.parent_id), ...docs.filter(doc => data.parent_id && doc.parent === data.parent_id)])
      .filter(row => row !== moving).sort((a, b) => a[field] - b[field])
    const index = data.anchor ? siblings.findIndex(row => row.id === data.anchor.id) + Number(data.after) : siblings.length
    siblings.splice(index, 0, moving)
    if (!data.list_only) siblings.sort((a, b) => Number(!tags.includes(a)) - Number(!tags.includes(b)))
    siblings.forEach((row, position) => { row[field] = position + 1 })
    return route.fulfill({ status: 204 })
  })
  await page.route('**/api/documents/order/sort', route => {
    if (sortFailure) return route.fulfill({ status: 500, json: { detail: 'Unavailable' } })
    const { parent_id, descending } = route.request().postDataJSON()
    const compare = (a, b) => (a.name ?? a.title).localeCompare(b.name ?? b.title) * (descending ? -1 : 1)
    const sorted = [...tags.filter(tag => tag.parent_id === parent_id).sort(compare), ...docs.filter(doc => doc.parent === parent_id).sort(compare)]
    sorted.forEach((row, index) => { row.position = index + 1 })
    return route.fulfill({ status: 204 })
  })
  const open = () => mount(page, 'app/document/components/DocumentLibraryNavigation.vue', { props: { selectedDocumentId: null }, containerStyle: { height: '760px', width: '400px', maxWidth: '100vw' } })
  await open()
  const work = page.getByText('Work', { exact: true })
  await page.getByText('Reading', { exact: true }).dragTo(work.locator('xpath=ancestor::div[contains(@class,"tag-row")][1]'), { targetPosition: { x: 60, y: 2 } })
  await expect.poll(() => tags.find(tag => tag.id === 'reading').position).toBe(1)
  await work.click()
  const tree = page.locator('.q-tree')
  const titles = tree.locator('.tag-name, .q-tree__children .q-item__label > span.ellipsis')
  await expect(titles).toHaveText(['Reading', 'Work', 'Child', 'Alpha', 'Beta'])
  await tree.getByText('Beta', { exact: true }).dragTo(tree.getByText('Alpha', { exact: true }).locator('xpath=ancestor::div[contains(@class,"q-item")][1]'), { targetPosition: { x: 60, y: 2 } })
  await expect(titles).toHaveText(['Reading', 'Work', 'Child', 'Beta', 'Alpha'])
  const beta = tree.getByText('Beta', { exact: true }).locator('xpath=ancestor::div[contains(@class,"q-item")][1]')
  await tree.getByText('Child', { exact: true }).dragTo(beta, { targetPosition: { x: 60, y: 2 } })
  await expect(titles).toHaveText(['Reading', 'Work', 'Child', 'Beta', 'Alpha'])
  const childRow = tree.getByText('Child', { exact: true }).locator('xpath=ancestor::div[contains(@class,"tag-row")][1]')
  await tree.getByText('Alpha', { exact: true }).dragTo(childRow, { targetPosition: { x: 60, y: (await childRow.boundingBox()).height - 2 } })
  await expect(titles).toHaveText(['Reading', 'Work', 'Child', 'Alpha', 'Beta'])
  const list = page.getByLabel('Unclassified documents', { exact: true })
  await list.getByText('Delta', { exact: true }).dragTo(list.getByText('Gamma', { exact: true }).locator('xpath=ancestor::div[contains(@class,"q-item")][1]'), { targetPosition: { x: 60, y: 2 } })
  await expect(list.locator('.q-item__label > span.ellipsis')).toHaveText(['Delta', 'Gamma'])
  expect(moves.at(-1)).toMatchObject({ list_only: true, node: { kind: 'document', id: 'delta' }, anchor: { kind: 'document', id: 'gamma' }, after: false })
  fail = true
  await tree.getByText('Alpha', { exact: true }).dragTo(beta, { targetPosition: { x: 60, y: 2 } })
  await expect(page.getByText('Unable to update your classification.', { exact: true })).toBeVisible()
  await expect(titles).toHaveText(['Reading', 'Work', 'Child', 'Alpha', 'Beta'])
  await open()
  await page.getByText('Work', { exact: true }).click()
  await expect(titles).toHaveText(['Reading', 'Work', 'Child', 'Alpha', 'Beta'])
  await expect(list.locator('.q-item__label > span.ellipsis')).toHaveText(['Delta', 'Gamma'])
  await page.screenshot({ path: testInfo.outputPath('ordered-document-tree.png'), animations: 'disabled' })
  for (const [label, documents] of [['Sort by name (Z → A)', ['Beta', 'Alpha']], ['Sort by name (A → Z)', ['Alpha', 'Beta']]]) {
    await folderAction(page, 'Work', 'Actions for folder Work')
    await page.getByText(label, { exact: true }).click()
    await expect(titles).toHaveText(['Reading', 'Work', 'Child', ...documents])
  }
  sortFailure = true
  await folderAction(page, 'Work', 'Actions for folder Work')
  await page.getByText('Sort by name (Z → A)', { exact: true }).click()
  await expect(page.getByText('Unable to update your classification.', { exact: true })).toBeVisible()
  await expect(titles).toHaveText(['Reading', 'Work', 'Child', 'Alpha', 'Beta'])
  sortFailure = false
  await folderAction(page, 'Work', 'Actions for folder Work')
  await page.getByText('Sort by name (Z → A)', { exact: true }).click()
  await expect(titles).toHaveText(['Reading', 'Work', 'Child', 'Beta', 'Alpha'])
  await open()
  await page.getByText('Work', { exact: true }).click()
  await expect(titles).toHaveText(['Reading', 'Work', 'Child', 'Beta', 'Alpha'])
  branchReads.length = 0
  await folderAction(page, 'Work', 'Actions for folder Work')
  await page.getByText('Expand all in this folder', { exact: true }).click()
  await expect(titles).toHaveText(['Reading', 'Work', 'Child', 'Child notes', 'Beta', 'Alpha'])
  expect(branchReads).toEqual(['child'])
  await folderAction(page, 'Work', 'Actions for folder Work')
  await page.getByText('Collapse all in this folder', { exact: true }).click()
  await expect(titles).toHaveText(['Reading', 'Work'])
  await page.getByText('Work', { exact: true }).click()
  await expect(titles).toHaveText(['Reading', 'Work', 'Child', 'Beta', 'Alpha'])
  expect(branchReads).toEqual(['child'])
  await folderAction(page, 'Work', 'Actions for folder Work')
  await page.locator('.q-menu').screenshot({ path: testInfo.outputPath('folder-actions-menu.png'), animations: 'disabled' })
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Filters', exact: true }).click()
  await expect(page.getByLabel('Created from', { exact: true })).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('document-filters.png'), animations: 'disabled' })
  await page.keyboard.press('Escape')
  await expect(page.getByRole('switch', { name: 'Unclassified', exact: true })).toHaveCount(0)
  await page.evaluate(() => window.testApp.dark(true))
  await page.setViewportSize({ width: 390, height: 844 })
  await page.getByRole('button', { name: 'Filters', exact: true }).click()
  await expect(page.getByLabel('Created from', { exact: true })).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('document-filters-mobile-dark.png'), animations: 'disabled' })
})
