import { expect, test } from '@playwright/test'
import { createDocument } from '../documents.mjs'
import { collectPageErrors } from '../page-errors.mjs'
import { signIn, watchApi } from './fixture.mjs'

const target = 'Rapport boréal — inventaire Saphir'
const unrelated = 'Carnet littoral — relevé Quartz'
const paragraph = 'Témoin confidentiel au césium noir.'
const markup = `<p>${paragraph}</p>`
const searchLabel = 'Rechercher dans les titres et le contenu des documents'
const emptyResult = 'Aucun document ne correspond à cette recherche.'
const screen = { width: 390, height: 844 }
const auth = token => ({ Authorization: `Bearer ${token}` })
const path = response => new URL(response.url()).pathname
const list = page => page.getByLabel(/^(Tous les documents|Documents non classés)$/)

const libraryMatch = query => response => {
  if (path(response) !== '/api/documents/library' || response.request().method() !== 'POST') return false
  const filters = response.request().postDataJSON()
  return (filters?.query ?? '') === query && (query !== '' || filters?.include_owners === true)
}

async function libraryResponse(pending, receipts, actor) {
  const response = await pending
  const filters = response.request().postDataJSON()
  receipts.push({ actor, query: filters.query ?? '', status: response.status() })
  expect(response.status(), `POST Bibliothèque (${actor}): ${await response.text()}`).toBe(200)
  expect(await response.headerValue('cache-control')).toBe('private, no-store')
  const result = await response.json()
  expect(JSON.stringify(result)).not.toContain(paragraph)
  for (const { item } of result.entries) {
    expect(item).not.toHaveProperty('content')
    expect(item).not.toHaveProperty('payload')
  }
  return result
}

async function search(page, query, receipts, actor) {
  const response = page.waitForResponse(libraryMatch(query))
  await page.getByRole('textbox', { name: searchLabel, exact: true }).fill(query)
  return libraryResponse(response, receipts, actor)
}

test('French mobile Document library filters private titles and opens content only for its owner', async ({ page, browser, request, baseURL }, info) => {
  const ownerSeen = watchApi(page)
  const ownerErrors = collectPageErrors(page)
  const receipts = []
  let outsider
  let outsiderSeen = []
  try {
    await page.setViewportSize(screen)
    const login = page.waitForResponse(response => path(response) === '/api/auth/login-json' && response.request().method() === 'POST')
    await signIn(page, ownerSeen)
    const owner = auth((await (await login).json()).access_token)
    const agents = await request.get('/api/agents', { headers: owner })
    expect(agents.status(), await agents.text()).toBe(200)
    const agent = (await agents.json()).find(item => item.code === 'synthetic-document-navigation-editor')
    expect(agent).toMatchObject({ id: expect.any(Number) })

    const documents = []
    for (const title of [target, unrelated]) {
      const create = await createDocument(request, { headers: owner, data: { owner_agent_id: agent.id, title } })
      expect(create.status(), await create.text()).toBe(201)
      documents.push(await create.json())
    }
    const [selected, other] = documents
    const detailPath = `/api/documents/${selected.id}`
    const fixture = await request.patch(`${detailPath}?actor_agent_id=${agent.id}`, {
      headers: { ...owner, 'X-Editorial-Profile-Version': '1' },
      data: { expected_revision: selected.revision, expected_lock_version: selected.lock_version,
        media_type: 'text/html', payload: { text: markup } },
    })
    expect(fixture.status(), await fixture.text()).toBe(200)

    const first = page.waitForResponse(libraryMatch(''))
    await page.goto('/documents')
    const initial = await libraryResponse(first, receipts, 'owner')
    expect(initial.entries.map(({ item }) => item.id).sort()).toEqual([selected.id, other.id].sort())
    await expect(list(page).getByText(target, { exact: true })).toBeVisible()
    await expect(list(page).getByText(unrelated, { exact: true })).toBeVisible()
    await expect(page.locator('[data-editor-surface]')).toHaveCount(0)
    for (const query of ['BORÉAL', 'césium']) {
      const found = await search(page, query, receipts, 'owner')
      expect(found.total).toBe(1)
      expect(found.entries.map(({ item }) => item.id)).toEqual([selected.id])
      await expect(list(page).getByText(target, { exact: true })).toBeVisible()
      await expect(list(page).getByText(unrelated, { exact: true })).toHaveCount(0)
    }

    const opened = page.waitForResponse(response => response.request().method() === 'GET' && path(response) === detailPath)
    await list(page).getByText(target, { exact: true }).click()
    const detail = await opened
    expect(detail.status()).toBe(200)
    expect((await detail.json()).item).toMatchObject({ id: selected.id, title: target, payload: { text: markup } })
    await expect(page.getByRole('dialog').locator('[data-editor-surface]')).toHaveText(paragraph)

    outsider = await browser.newContext({ baseURL, locale: 'fr-FR', viewport: screen, serviceWorkers: 'block' })
    const stranger = await outsider.newPage()
    outsiderSeen = watchApi(stranger)
    const outsiderErrors = collectPageErrors(stranger)
    const outsiderLogin = stranger.waitForResponse(response => path(response) === '/api/auth/login-json' && response.request().method() === 'POST')
    await stranger.goto('/user/login')
    await stranger.locator('input[type=email]').fill('native-chat-owner@example.com')
    await stranger.locator('input[type=password]').fill(process.env.NATIVE_CHAT_TEST_PASSWORD)
    await stranger.getByRole('button', { name: /^(Log in|Se connecter)$/ }).click()
    const outsiderSession = await outsiderLogin
    expect(outsiderSession.status()).toBe(200)
    await expect(stranger.locator('input[type=password]')).toHaveCount(0)
    const outsiderHeaders = auth((await outsiderSession.json()).access_token)
    const outsiderListing = stranger.waitForResponse(libraryMatch(''))
    await stranger.goto('/documents')
    // The original bootstrap user can have unrelated documents of its own.
    // Its unfiltered request must hide our private items, not its own library.
    const outsiderInitial = await libraryResponse(outsiderListing, receipts, 'reader')
    const outsiderSearches = []
    for (const query of ['BORÉAL', 'césium']) {
      const filtered = await search(stranger, query, receipts, 'reader')
      expect(filtered).toMatchObject({ entries: [], total: 0 })
      outsiderSearches.push(filtered)
    }
    for (const view of [outsiderInitial, ...outsiderSearches]) {
      for (const secret of [selected.id, other.id, target, unrelated, paragraph]) {
        expect(JSON.stringify(view)).not.toContain(secret)
      }
    }
    await expect(list(stranger).getByText(emptyResult, { exact: true })).toBeVisible()
    await expect(stranger.getByText(target, { exact: true })).toHaveCount(0)
    await expect(stranger.getByText(unrelated, { exact: true })).toHaveCount(0)
    expect(outsiderSeen.some(response => response.path.includes(selected.id) || response.path.includes(other.id))).toBe(false)
    const denied = await request.get(detailPath, { headers: outsiderHeaders })
    expect(denied.status()).toBe(403)
    expect(await denied.text()).not.toContain(target)
    expect([...ownerSeen, ...outsiderSeen].filter(response => response.path.startsWith('/api/__test'))).toEqual([])
    expect([...ownerErrors(), ...outsiderErrors()]).toEqual([])
  } finally {
    await info.attach('document-library-ui-http', {
      contentType: 'application/json', body: JSON.stringify({ receipts, ownerSeen, outsiderSeen }),
    })
    await outsider?.close()
  }
})
