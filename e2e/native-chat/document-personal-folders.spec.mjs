import { expect, test } from '@playwright/test'
import { collectPageErrors } from '../page-errors.mjs'
import { signIn, watchApi } from './fixture.mjs'

const parent = { id: 'd99d5a77-1d3b-4ada-8c8a-6b9c0500a001', name: 'Archives boréales privées', parent_id: null }
const child = { id: 'd99d5a77-1d3b-4ada-8c8a-6b9c0500a002', name: 'Relevés du cap', parent_id: parent.id }
const doc = { id: 'd99d5a77-1d3b-4ada-8c8a-6b9c0500a003', title: 'Rapport sous scellé' }
const paragraph = 'La note synthétique du cap reste privée.'
const tagsPath = '/api/documents/tags'
const libraryPath = '/api/documents/library'
const detailPath = `/api/documents/${doc.id}`
const matches = (method, path) => response => response.request().method() === method
  && new URL(response.url()).pathname === path
const branch = (classification, tag_id = null) => response => matches('POST', libraryPath)(response)
  && response.request().postDataJSON().classification === classification
  && response.request().postDataJSON().include_tree_ranges === true
  && (response.request().postDataJSON().tag_id ?? null) === tag_id
const byText = (page, label) => page.getByText(label, { exact: true })

async function json(response, status = 200) {
  expect(response.status(), `${response.url()}: ${await response.text()}`).toBe(status)
  return response.json()
}

test('a private personal folder opens its Text Document and moving it to the owner root remains private', async ({ page, browser, request, baseURL }, info) => {
  const ownerSeen = watchApi(page)
  const ownerErrors = collectPageErrors(page)
  let strangerContext
  let strangerSeen = []
  try {
    await signIn(page, ownerSeen)
    const catalogue = page.waitForResponse(matches('GET', tagsPath))
    await page.goto('/documents')
    const initialCatalogue = await catalogue
    expect(await json(initialCatalogue)).toMatchObject({
      tags: expect.arrayContaining([expect.objectContaining(parent), expect.objectContaining(child)]),
    })
    expect(await initialCatalogue.headerValue('cache-control')).toBe('private, no-store')
    const tree = page.getByRole('tree')
    await expect(byText(tree, parent.name)).toBeVisible()
    await byText(tree, parent.name).click()
    const childFolder = byText(tree, child.name)
    await expect(childFolder).toBeVisible()

    // Explicitly show the folder as a list first. On desktop simply expanding
    // a folder can already auto-select its first entry before a later click.
    await childFolder.click({ button: 'right' })
    const folderMenu = page.getByRole('menu', { name: `Actions du dossier ${child.name}`, exact: true })
    await folderMenu.getByRole('menuitem', { name: 'Afficher en liste', exact: true }).click()
    const folderList = page.getByRole('region', { name: child.name, exact: true })
    const folderLink = folderList.getByRole('link', { name: doc.title, exact: true })
    await expect(folderLink).toBeVisible()
    const listing = page.waitForResponse(branch('classified', child.id))
    await childFolder.click()
    const items = await json(await listing)
    expect(items.entries.map(({ item }) => item.id)).toEqual([doc.id])
    expect(items.entries[0].item).toMatchObject(doc)
    expect(items.entries[0].item).not.toHaveProperty('payload')
    const folderBranch = page.getByLabel(`Documents du dossier ${child.name}`, { exact: true })
    const folderRow = byText(folderBranch, doc.title)
    await expect(folderRow).toBeVisible()

    const opening = page.waitForResponse(matches('GET', detailPath))
    await folderLink.click()
    expect((await json(await opening)).item).toMatchObject({ ...doc, payload: { text: `<p>${paragraph}</p>` } })
    await expect(page.locator('[data-editor-surface]')).toHaveText(paragraph)

    strangerContext = await browser.newContext({ baseURL, locale: 'fr-FR', serviceWorkers: 'block' })
    const stranger = await strangerContext.newPage()
    const strangerErrors = collectPageErrors(stranger)
    strangerSeen = watchApi(stranger)
    const login = stranger.waitForResponse(matches('POST', '/api/auth/login-json'))
    await stranger.goto('/user/login')
    await stranger.locator('input[type=email]').fill('native-chat-owner@example.com')
    await stranger.locator('input[type=password]').fill(process.env.NATIVE_CHAT_TEST_PASSWORD)
    await stranger.getByRole('button', { name: /^(Log in|Se connecter)$/ }).click()
    const headers = { Authorization: `Bearer ${(await json(await login)).access_token}` }
    await expect(stranger.locator('input[type=password]')).toHaveCount(0)
    async function readAsStranger(reload = false) {
      const scopedFolders = stranger.waitForResponse(matches('GET', tagsPath))
      const scopedRoot = stranger.waitForResponse(branch('root'))
      if (reload) await stranger.reload()
      else await stranger.goto('/documents')
      const otherResult = JSON.stringify([await json(await scopedFolders), await json(await scopedRoot)])
      for (const secret of [parent.id, parent.name, child.id, child.name, doc.id, doc.title, paragraph]) {
        expect(otherResult).not.toContain(secret)
      }
      for (const label of [parent.name, child.name, doc.title]) await expect(byText(stranger, label)).toHaveCount(0)
      const denied = await request.get(detailPath, { headers })
      expect(denied.status(), await denied.text()).toBe(403)
      expect(await denied.text()).not.toContain(doc.title)
    }
    await readAsStranger()
    const missing = await request.post(libraryPath, { headers, data: { tag_id: child.id } })
    expect(missing.status(), await missing.text()).toBe(404)

    // Drop onto the real tree root. Moving into another folder or moving the
    // folder hierarchy itself are not this operation.
    await page.bringToFront()
    const placement = page.waitForResponse(matches('PUT', `${detailPath}/tags`))
    const draggable = folderBranch.locator('[draggable=true]').filter({ hasText: doc.title })
    await draggable.dragTo(page.getByRole('group', { name: 'Racine', exact: true }), { targetPosition: { x: 20, y: 10 } })
    const moved = await placement
    expect(moved.request().postDataJSON()).toEqual({ tag_id: null, at_root: true })
    expect(moved.status(), await moved.text()).toBe(204)

    const reloadedRoot = page.waitForResponse(branch('root'))
    await page.reload()
    const fromRoot = await json(await reloadedRoot)
    expect(fromRoot.entries.map(({ item }) => item.id)).toContain(doc.id)
    const rootRow = byText(page.getByLabel('Racine', { exact: true }).filter({ hasText: doc.title }), doc.title)
    await expect(rootRow).toBeVisible()
    await expect(folderRow).toHaveCount(0)
    await rootRow.click()
    await expect(page.locator('[data-editor-surface]')).toHaveText(paragraph)

    await readAsStranger(true)
    expect([...strangerSeen, ...ownerSeen].filter(response => response.path.startsWith('/api/__test'))).toEqual([])
    expect([...strangerErrors(), ...ownerErrors()]).toEqual([])
  } finally {
    await info.attach('document-personal-folders-http', {
      contentType: 'application/json', body: JSON.stringify({ ownerSeen, strangerSeen }),
    })
    await strangerContext?.close()
  }
})
