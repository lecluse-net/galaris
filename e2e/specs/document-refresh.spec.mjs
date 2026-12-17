import { seedAccount } from '../account.mjs'
import { createDocument } from '../documents.mjs'
import { test, expect } from '@playwright/test'
import { collectPageErrors } from '../page-errors.mjs'

test('remote changes and sharing updates reconcile documents without removing accessible rows or the editor', async ({ page, request }) => {
  const pageErrors = collectPageErrors(page)
  const fixture = await seedAccount()
  const refresh = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
  await pageErrors.settle()
  await page.goto('/user/login')
  await refresh
  await page.locator('input[type=email]').fill(fixture.email)
  await page.locator('input[type=password]').fill(fixture.password)
  const authentication = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
  await page.locator('button[type=submit]').click()
  const session = await (await authentication).json()
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  const headers = { Authorization: `Bearer ${session.access_token}`, 'X-Editorial-Profile-Version': '1' }
  const documents = []
  const prefix = `Refresh ${fixture.agent_id}`
  const folderTitle = `${prefix} Folder report`
  const rootTitle = `${prefix} Root report`
  const updatedTitle = `${prefix} Updated folder report`
  const folderName = `Reports ${fixture.agent_id}`
  for (const title of [folderTitle, rootTitle]) {
    const response = await createDocument(request, { headers, data: {
      owner_agent_id: fixture.agent_id, title, node_kind: 'document',
      media_type: 'text/html', payload: { text: '<p>Synthetic report</p>' },
    } })
    expect(response.ok(), await response.text()).toBeTruthy()
    documents.push(await response.json())
  }
  const created = await request.post('/api/documents/tags', { headers, data: { name: folderName, parent_id: null } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const folder = await created.json()
  const filed = await request.put(`/api/documents/${documents[0].id}/tags`, { headers, data: { tag_id: folder.id } })
  expect(filed.ok(), await filed.text()).toBeTruthy()
  await pageErrors.settle()
  await page.goto(`/memory/documents?document_id=${documents[1].id}`)
  await expect(page).toHaveURL(url => url.pathname === '/documents' && url.searchParams.get('document_id') === documents[1].id)
  await page.getByText(folderName, { exact: true }).click()
  const searched = page.waitForResponse(response => new URL(response.url()).pathname === '/api/documents/library'
    && response.request().postDataJSON()?.query === prefix)
  await page.getByRole('textbox', { name: 'Rechercher dans les titres et le contenu des documents', exact: true }).fill(prefix)
  expect((await searched).ok()).toBe(true)
  await pageErrors.settle()
  await page.getByRole('button', { name: 'Filtres', exact: true }).click()
  await page.getByRole('switch', { name: 'Non classés', exact: true }).click()
  await page.keyboard.press('Escape')
  const list = page.getByLabel('Tous les documents', { exact: true })
  const tree = page.getByLabel(`Documents du dossier ${folderName}`, { exact: true })
  await expect(list.getByText(folderTitle, { exact: true })).toBeVisible()
  await expect(tree.getByText(folderTitle, { exact: true })).toBeVisible()
  await expect(list.getByText(rootTitle, { exact: true })).toBeVisible()
  const listRow = await list.getByText(folderTitle, { exact: true }).elementHandle()
  const treeRow = await tree.getByText(folderTitle, { exact: true }).elementHandle()
  const rootRow = await list.getByText(rootTitle, { exact: true }).elementHandle()
  let release
  const gate = new Promise(resolve => { release = resolve })
  let readGate = gate
  const requests = []
  await page.route('**/api/documents/library', async route => {
    requests.push(route.request().postDataJSON().tag_id ?? null)
    await readGate
    await route.continue()
  })
  const updated = await request.patch(`/api/documents/${documents[0].id}?actor_agent_id=${fixture.agent_id}`, {
    headers, data: { title: updatedTitle, expected_revision: documents[0].revision },
  })
  expect(updated.ok(), await updated.text()).toBeTruthy()
  // The shared library also refreshes its root branch alongside the list and folder.
  await expect.poll(() => new Set(requests)).toEqual(new Set([null, folder.id]))
  await expect(list.getByText(folderTitle, { exact: true })).toBeVisible()
  await expect(tree.getByText(folderTitle, { exact: true })).toBeVisible()
  release()
  await expect(list.getByText(updatedTitle, { exact: true })).toBeVisible()
  await expect(tree.getByText(updatedTitle, { exact: true })).toBeVisible()
  for (const row of [listRow, treeRow, rootRow]) expect(await row.evaluate(element => element.isConnected)).toBe(true)

  const editor = page.locator('[data-editor-surface]')
  await expect(editor).toContainText('Synthetic report')
  const editorNode = await editor.elementHandle()
  readGate = new Promise(resolve => { release = resolve })
  requests.length = 0
  let documentReads = 0
  await page.route(new RegExp(`/api/documents/${documents[1].id}(?:\\?|$)`), async route => {
    documentReads++
    await readGate
    await route.continue()
  })
  await page.getByRole('combobox', { name: 'Partage', exact: true }).click()
  await page.getByRole('button', { name: 'Public : Lecture', exact: true }).click()
  await page.keyboard.press('Escape')
  await expect.poll(() => requests.length).toBeGreaterThanOrEqual(2)
  await expect.poll(() => documentReads).toBeGreaterThanOrEqual(1)
  for (const row of [listRow, treeRow, rootRow, editorNode]) expect(await row.evaluate(element => element.isConnected)).toBe(true)
  await expect(editor).toContainText('Synthetic report')
  const refreshed = page.waitForResponse(response => new URL(response.url()).pathname === `/api/documents/${documents[1].id}`)
  release()
  expect((await refreshed).ok()).toBe(true)
  await expect(page.getByRole('button', { name: 'Basculer lecture / écriture pour Public', exact: true })).toHaveAttribute('aria-pressed', 'false')
  for (const row of [listRow, treeRow, rootRow, editorNode]) expect(await row.evaluate(element => element.isConnected)).toBe(true)
  expect(pageErrors()).toEqual([])
})
