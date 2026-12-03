import { expect, test } from '@playwright/test'
import { createDocument } from '../documents.mjs'
import { collectPageErrors } from '../page-errors.mjs'
import { signIn, watchApi } from './fixture.mjs'

const initialTitle = 'Synthetic draft for combined save'
const title = 'Carnet synthétique — version révisée'
const keywords = ['équipe de revue', 'contrôle local']
const text = 'Carnet synthétique — vérification locale & témoin.'
const html = '<p>Carnet synthétique — vérification locale &amp; témoin.</p>'
const matches = (method, path) => response => response.request().method() === method
  && new URL(response.url()).pathname === path
const auth = token => ({ Authorization: `Bearer ${token}` })

async function loginHeaders(page, seen) {
  const loggedIn = page.waitForResponse(matches('POST', '/api/auth/login-json'))
  await signIn(page, seen)
  return auth((await (await loggedIn).json()).access_token)
}

async function privateToOwner(request, path, headers) {
  const denied = await request.get(path, { headers })
  expect(denied.status()).toBe(403)
  const payload = await denied.json()
  expect(payload).not.toHaveProperty('item')
  for (const privateValue of [initialTitle, title, ...keywords, text]) {
    expect(JSON.stringify(payload)).not.toContain(privateValue)
  }
}

test('one Text editor autosave preserves title, keywords and content across a new browser session', async ({ page, browser, request, baseURL }, info) => {
  const seen = watchApi(page)
  const errors = collectPageErrors(page)
  const writes = []
  let reopened
  try {
    const owner = await loginHeaders(page, seen)
    const roster = await request.get('/api/agents', { headers: owner })
    expect(roster.status(), await roster.text()).toBe(200)
    const agent = (await roster.json()).find(item => item.code === 'synthetic-document-navigation-editor')
    expect(agent).toMatchObject({ id: expect.any(Number) })
    const created = await createDocument(request, { headers: owner, data: { owner_agent_id: agent.id, title: initialTitle } })
    expect(created.status(), await created.text()).toBe(201)
    const document = await created.json()
    expect(document).toMatchObject({ id: expect.any(String), revision: 1, lock_version: 1, title: initialTitle, keywords: [] })
    const path = `/api/documents/${document.id}`
    const href = `/documents?document_id=${document.id}`

    const login = await request.post('/api/auth/login-json', { data: {
      email: 'native-chat-owner@example.com', password: process.env.NATIVE_CHAT_TEST_PASSWORD,
    } })
    expect(login.status()).toBe(200)
    const outsider = auth((await login.json()).access_token)
    await privateToOwner(request, path, outsider)

    await page.goto(href)
    const titleInput = page.getByRole('textbox', { name: 'Title', exact: true })
    const keywordInput = page.getByRole('combobox', { name: 'Keywords', exact: true })
    const body = page.locator('[data-editor-surface]')
    await expect(titleInput).toHaveValue(initialTitle)
    await expect(titleInput).toBeEditable()
    await expect(keywordInput).toBeEditable()
    await expect(body).toBeEditable()

    page.on('request', sent => {
      if (sent.method() === 'PATCH' && new URL(sent.url()).pathname === path) writes.push(sent.postDataJSON())
    })
    const autosaved = page.waitForResponse(matches('PATCH', path))
    // Keep a single edit burst deterministic. Only Chromium's clock pauses;
    // the UI handles actual typing and the PATCH is never intercepted.
    await page.clock.install()
    await page.clock.pauseAt(new Date())
    await titleInput.fill(title)
    for (const keyword of keywords) {
      await keywordInput.fill(keyword)
      await keywordInput.press('Enter')
    }
    await body.fill(text)
    await page.clock.resume()

    const saved = await autosaved
    expect(saved.status(), await saved.text()).toBe(200)
    const sent = saved.request()
    expect(await sent.headerValue('x-editorial-profile-version')).toBe('1')
    expect(new URL(sent.url()).searchParams.get('actor_agent_id')).toBe(String(agent.id))
    expect(writes).toEqual([{
      expected_revision: 1, expected_lock_version: 1, title, keywords, payload: { text: html }, media_type: 'text/html',
    }])
    const current = { id: document.id, title, keywords, revision: 2, lock_version: 2 }
    expect(await saved.json()).toMatchObject(current)

    const read = await request.get(path, { headers: owner })
    expect(read.status(), await read.text()).toBe(200)
    const restored = { ...current, payload: { text: html } }
    expect((await read.json()).item).toMatchObject(restored)
    await privateToOwner(request, path, outsider)

    // Use a clean browser context, so a kept session draft cannot supply the
    // saved fields. Assert both the server projection and the rendered editor.
    reopened = await browser.newContext({ baseURL, locale: 'en-US', serviceWorkers: 'block' })
    const fresh = await reopened.newPage()
    const freshSeen = watchApi(fresh)
    const freshErrors = collectPageErrors(fresh)
    await loginHeaders(fresh, freshSeen)
    const detail = fresh.waitForResponse(matches('GET', path))
    await fresh.goto(href)
    const after = await detail
    expect(after.status()).toBe(200)
    expect((await after.json()).item).toMatchObject(restored)
    await expect(fresh.getByRole('textbox', { name: 'Title', exact: true })).toHaveValue(title)
    for (const keyword of keywords) {
      await expect(fresh.locator('.document-editor-keywords-field').getByText(keyword, { exact: true })).toBeVisible()
    }
    await expect(fresh.locator('[data-editor-surface]')).toHaveText(text)
    expect(writes).toHaveLength(1)
    expect([...freshSeen, ...seen].filter(response => response.path.startsWith('/api/__test'))).toEqual([])
    expect([...freshErrors(), ...errors()]).toEqual([])
  } finally {
    await info.attach('document-text-save-receipts', {
      contentType: 'application/json', body: JSON.stringify({ seen, writes }),
    })
    await reopened?.close()
  }
})
