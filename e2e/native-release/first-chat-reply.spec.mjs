import { expect, test } from '@playwright/test'
import { answer, email, label, password, provider, question, receive, rooms } from './journey.mjs'

const unconfigured = process.env.NATIVE_RELEASE_PHASE === 'closed-tools'

async function closeConversationTools(request, accessToken, agent) {
  const headers = { Authorization: `Bearer ${accessToken}` }
  const options = await request.get('/api/connections/permission-options', { headers, params: { limit: 500 } })
  expect(options.status()).toBe(200)
  const accounts = (await options.json()).filter(account => account.agent_id === agent)
  expect(accounts.map(account => account.service_code)).toEqual(expect.arrayContaining(['document', 'file_sharing']))
  const receipt = { tools: {}, unavailable: [] }
  for (const account of accounts) {
    const path = `/api/connections/${account.id}`
    const catalogue = await request.get(`${path}/functions`, { headers })
    if (catalogue.status() === 501) {
      // Some installed Services do not publish function configuration here.
      // The independent readback must still prove there are no open Chat tools.
      receipt.unavailable.push(account.service_code)
      continue
    }
    expect(catalogue.status(), `${account.service_code} function catalogue`).toBe(200)
    const functions = (await catalogue.json()).functions.filter(tool => tool.capability_kind === 'tool' && tool.conversation_enabled)
    for (const { name } of functions) {
      const saved = await request.put(`${path}/capabilities`, { headers, data: {
        state: 'disabled', capability_kind: 'tool', function_name: name,
      } })
      expect(saved.status(), `${account.service_code} capability write for ${name}`).toBe(200)
      expect(await saved.json()).toMatchObject({ connection_state: 'disabled', effective_state: 'disabled' })
    }
    receipt.tools[account.service_code] = functions.length
  }
  return receipt
}

test(unconfigured ? 'the first message fails closed before dispatch with unconfigured tools'
  : 'one first message survives a reload during its provider request and delivers exactly one response', async ({ context, page, request }, info) => {
  const seen = []
  page.on('response', response => {
    const path = new URL(response.url()).pathname
    if (path.startsWith('/api/')) seen.push({ path, method: response.request().method(), status: response.status() })
  })
  const providerState = async () => {
    const response = await request.get(`${provider}/fixture/state`)
    expect(response.status()).toBe(200)
    return response.json()
  }

  try {
    await page.goto('/user/login')
    await page.getByLabel('Email', { exact: true }).fill(email)
    await page.getByLabel('Password', { exact: true }).fill(password)
    const login = receive(page, 'POST', '/api/auth/login-json')
    await page.getByRole('button', { name: 'Log in', exact: true }).click()
    const session = await login
    expect(session.status()).toBe(200)
    const accessToken = unconfigured ? (await session.json()).access_token : null
    await expect(page).not.toHaveURL(/\/user\/login$/)
    await page.goto('/chat')
    const opened = unconfigured ? page.waitForResponse(response =>
      response.request().method() === 'GET' && /\/api\/chat\/rooms\/[0-9a-f-]{36}$/.test(new URL(response.url()).pathname),
    ) : null
    await page.getByText(label, { exact: true }).click()
    await expect(page).toHaveURL(/[?&]room=[0-9a-f-]{36}(?:&|$)/)
    const roomId = new URL(page.url()).searchParams.get('room')
    const room = `${rooms}/${roomId}`
    const messages = `${room}/messages`
    const composer = page.getByPlaceholder('Write a message…', { exact: true })
    // The reply row also quotes the question. Count only the signed-in
    // user's actual message, not that rendered reference.
    const incoming = page.locator('.message-row--sent').filter({ hasText: question })
    const outgoing = page.locator('.message-row').filter({ hasText: answer })
    await expect(composer).toBeEditable()
    expect(await providerState()).toEqual({ calls: 0, accepted: 0, completed: 0 })

    const admission = receive(page, 'POST', messages)
    await composer.fill(question)
    await composer.press('Enter')
    const posted = await admission
    await info.attach('first-message-status', { contentType: 'application/json', body: JSON.stringify({
      status: posted.status(), ...(posted.ok() ? {} : { detail: (await posted.json()).detail }),
    }) })
    if (unconfigured) {
      expect(posted.status(), 'the provider-bound message must be refused while other tools are not disabled').toBe(501)
      expect(await providerState()).toEqual({ calls: 0, accepted: 0, completed: 0 })
      await expect(incoming).toHaveCount(0)
      const details = await opened
      expect(details.status()).toBe(200)
      const { agent_id } = await details.json()
      const receipt = await closeConversationTools(request, accessToken, agent_id)
      await info.attach('public-tool-configuration', { contentType: 'application/json', body: JSON.stringify(receipt) })
      return
    }
    expect(posted.status(), `native Chat admission returned ${posted.status()}`).toBe(201)
    const original = await posted.json()
    expect(original).toMatchObject({ room_id: roomId, text: question, direction: 'inbound', status: 'admitted' })
    expect(original.external_id).toBe(posted.request().postDataJSON().client_message_id)
    await expect.poll(providerState).toEqual({ calls: 1, accepted: 1, completed: 0 })
    await expect(incoming).toHaveCount(1)
    await expect(outgoing).toHaveCount(0)

    async function reloadHistory() {
      const refresh = receive(page, 'POST', '/api/auth/refresh')
      const history = receive(page, 'GET', messages)
      await page.reload()
      expect((await refresh).status()).toBe(200)
      const response = await history
      expect(response.status()).toBe(200)
      const { items } = await response.json()
      expect(items.filter(item => item.direction === 'inbound')).toEqual([
        expect.objectContaining({ id: original.id, external_id: original.external_id, text: question }),
      ])
      await expect(incoming).toHaveCount(1)
      await expect(incoming).toHaveAttribute('data-message-id', original.id)
      return items.filter(item => item.direction === 'outbound')
    }

    expect(await reloadHistory()).toEqual([])
    expect(await providerState()).toEqual({ calls: 1, accepted: 1, completed: 0 })
    const durable = page.waitForResponse(async response => {
      if (new URL(response.url()).pathname !== messages || response.request().method() !== 'GET' || response.status() !== 200) return false
      const data = await response.json().catch(() => null)
      return data?.items.some(item => item.direction === 'outbound' && item.text === answer)
    })
    expect((await request.post(`${provider}/fixture/release`)).status()).toBe(204)
    const final = (await (await durable).json()).items.filter(item => item.direction === 'outbound')
    expect(final).toEqual([expect.objectContaining({ text: answer, reply_to: original.external_id })])
    await expect(outgoing).toHaveCount(1)
    await expect(outgoing).toHaveAttribute('data-message-id', final[0].id)
    expect(await reloadHistory()).toEqual([expect.objectContaining({ id: final[0].id, text: answer, reply_to: original.external_id })])
    await expect(outgoing).toHaveCount(1)
    await expect(outgoing).toHaveAttribute('data-message-id', final[0].id)
    expect(await providerState()).toEqual({ calls: 1, accepted: 1, completed: 1 })
    expect((await context.cookies()).find(cookie => cookie.name === 'galaris_refresh')?.httpOnly).toBe(true)
    expect(seen.filter(item => item.path === messages && item.method === 'POST')).toEqual([
      { path: messages, method: 'POST', status: 201 },
    ])
    expect(seen.filter(item => item.path === '/api/__test' || item.path.startsWith('/api/__test/'))).toEqual([])
  } finally {
    if (!unconfigured) await request.post(`${provider}/fixture/release`).catch(() => undefined)
    await info.attach('public-api-statuses', { contentType: 'application/json', body: JSON.stringify(seen) })
    const state = await providerState().catch(() => null)
    await info.attach('external-provider-state', { contentType: 'application/json', body: JSON.stringify(state) })
  }
})
