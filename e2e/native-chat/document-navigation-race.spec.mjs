import { expect, test } from '@playwright/test'
import { createDocument } from '../documents.mjs'
import { globalChatNotifications, leaveLoadingDocument, observeSubscriptions } from '../document-subscription-race.mjs'
import { collectPageErrors } from '../page-errors.mjs'
import { signIn, watchApi } from './fixture.mjs'

const title = 'Synthetic pending document'
const nativeBackground = ['user_avatar.self', ...globalChatNotifications]

test('a late read of a newly created private Text Document does not restore its abandoned subscription', async ({ page, request }, info) => {
  const subscriptions = observeSubscriptions(page)
  const responses = watchApi(page)
  const errors = collectPageErrors(page)
  const api = (path, method = 'GET') => response => new URL(response.url()).pathname === path
    && response.request().method() === method
  const headersFor = token => ({ Authorization: `Bearer ${token}`, 'X-Editorial-Profile-Version': '1' })
  try {
    const login = page.waitForResponse(api('/api/auth/login-json', 'POST'))
    await signIn(page, responses)
    const headers = headersFor((await (await login).json()).access_token)
    const roster = await request.get('/api/agents', { headers })
    expect(roster.status(), await roster.text()).toBe(200)
    const agent = (await roster.json()).find(item => item.code === 'synthetic-document-navigation-editor')
    expect(agent).toMatchObject({ id: expect.any(Number) })
    const created = await createDocument(request, { headers, data: { owner_agent_id: agent.id, title } })
    expect(created.status(), await created.text()).toBe(201)
    const document = await created.json()
    expect(document).toMatchObject({ id: expect.any(String), revision: 1, title })
    const documentPath = `/api/documents/${document.id}`

    const outsider = await request.post('/api/auth/login-json', { data: {
      email: 'native-chat-owner@example.com', password: process.env.NATIVE_CHAT_TEST_PASSWORD,
    } })
    expect(outsider.status()).toBe(200)
    const denied = await request.get(documentPath, {
      headers: headersFor((await outsider.json()).access_token),
    })
    expect(denied.status(), await denied.text()).toBe(403)

    // The packaged shell also subscribes to the signed-in user's own avatar.
    // Establish the exact Settings baseline before mounting this Document.
    await page.goto('/params')
    await expect.poll(subscriptions.ready).toBe(true)
    await expect.poll(subscriptions).toEqual(nativeBackground)

    // Counterexample for the negative assertion below: a normally mounted
    // editor really does subscribe on Chromium's live native transport.
    const opened = page.waitForResponse(api(documentPath))
    await page.goto(`/documents?document_id=${document.id}`)
    const response = await opened
    expect(response.status()).toBe(200)
    expect((await response.json()).item).toMatchObject({ id: document.id, title, revision: 1, document_format: 'text', format_version: 1 })
    await expect(page.getByRole('textbox', { name: 'Title', exact: true })).toHaveValue(title)
    await expect.poll(subscriptions.ready).toBe(true)
    await expect.poll(subscriptions).toContain('document.invalidate')
    const catalogue = await request.get('/api/documents/formats', { headers })
    expect(catalogue.status()).toBe(200)
    expect(await catalogue.json(), 'The real formats catalogue must contain its built-in Text editor')
      .toContainEqual(expect.objectContaining({ code: 'text', version: 1, provider: 'galaris' }))
    await expect(page.locator('[data-editor-surface]')).toBeVisible()
    await page.locator('a[href="/params"]').first().click()
    await expect.poll(subscriptions).toEqual(nativeBackground)

    await leaveLoadingDocument(page, document.id, subscriptions, nativeBackground)
    await expect(page).toHaveURL(/\/params(?:[?#].*)?$/)
    await expect(page.locator('[data-editor-surface]')).toHaveCount(0)
    expect(responses.filter(response => response.path.startsWith('/api/__test'))).toEqual([])
    expect(responses.filter(response => response.path === documentPath && response.method === 'PATCH')).toEqual([])
    expect(errors()).toEqual([])
  } finally {
    await info.attach('document-navigation-http-and-subscriptions', {
      contentType: 'application/json',
      body: JSON.stringify({ responses, subscriptions: subscriptions.history() }),
    })
  }
})
