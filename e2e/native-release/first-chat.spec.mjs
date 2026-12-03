import { expect, test } from '@playwright/test'
import { email, label, password, receive, rooms, textAgentCode } from './journey.mjs'

const registrationStatus = '/api/auth/registration-status'

async function configureProvider(request, accessToken) {
  const response = await request.put('/api/llm-providers/catalog/openrouter', {
    headers: { Authorization: `Bearer ${accessToken}` },
    data: { api_key: 'synthetic-native-release-openrouter-key', is_active: true },
  })
  expect(response.status(), 'the real built-in OpenRouter configuration must succeed').toBe(200)
  return response.status()
}

async function prepareTextAgent(request, accessToken, assistant) {
  const headers = { Authorization: `Bearer ${accessToken}` }
  for (const name of ['CONTACT_CAPTURE_ENABLED', 'MEMORY_CAPTURE_ENABLED', 'MEMORY_CONTEXT_ENABLED']) {
    const saved = await request.put(`/api/params/${name}`, { headers, data: { value: 'false' } })
    expect(saved.status(), `native parameter ${name} must be saved by the public API`).toBe(200)
  }
  const profilesResponse = await request.get('/api/llm-profiles', { headers })
  expect(profilesResponse.status()).toBe(200)
  const catalogue = await profilesResponse.json()
  const preset = catalogue.profiles.find(row => row.id === catalogue.current_profile_id)
  expect(preset).toMatchObject({
    text_low_llm_id: expect.any(Number), text_low_reasoning_effort: 'low', decision_llm_id: expect.any(Number),
  })
  // The installation preset also nominates a separate decision model, which
  // the narrowly qualified native text policy does not execute. Give the new
  // Agent a dedicated text-only profile through the actual editor API.
  const createdProfile = await request.post('/api/llm-profiles', { headers, data: { label: 'Synthetic first Chat text' } })
  expect(createdProfile.status()).toBe(201)
  const { id: profileId } = await createdProfile.json()
  const selection = { text_low_llm_id: preset.text_low_llm_id, text_low_reasoning_effort: preset.text_low_reasoning_effort }
  const updatedProfile = await request.put(`/api/llm-profiles/${profileId}`, { headers, data: selection })
  expect(updatedProfile.status()).toBe(200)
  expect(await updatedProfile.json()).toMatchObject({ ...selection, decision_llm_id: null })
  const builtIn = await request.get(`/api/agents/${assistant.agent_id}`, { headers })
  expect(builtIn.status()).toBe(200)
  const agent = await request.post('/api/agents', { headers, data: {
    title_id: (await builtIn.json()).title_id,
    first_name: 'Synthetic Greenhouse', last_name: 'Observer', code: textAgentCode,
    profile_id: profileId, agent_driver: 'internal',
  } })
  expect(agent.status(), 'the limited text Agent must be created through the public API').toBe(201)
  const { id } = await agent.json()
  expect(id).toEqual(expect.any(Number))

  const providerConfigurationStatus = await configureProvider(request, accessToken)
  const skills = await request.get('/api/skills', { headers })
  expect(skills.status()).toBe(200)
  const inherited = (await skills.json()).find(skill => skill.code === 'galaris')
  expect(inherited).toMatchObject({ id: expect.any(Number) })
  const override = await request.put(`/api/skills/${inherited.id}/authorization/agents/${id}`, {
    headers, data: { state: 'disabled' },
  })
  expect(override.status(), 'the first administrator must be able to disable this Agent’s inherited Skill').toBe(200)
  return { id, providerConfigurationStatus, skillOverrideStatus: override.status() }
}

test('a fresh native installation registers its first administrator and reopens their first Chat', async ({ context, page, request }, info) => {
  const statuses = []
  const testApiRequests = []
  const pageErrors = []
  const setup = process.env.NATIVE_RELEASE_WITH_RESPONSE === '1'
  const standardChat = process.env.NATIVE_RELEASE_WITH_STANDARD_CHAT === '1'
  page.on('request', request => {
    const path = new URL(request.url()).pathname
    if (path === '/api/__test' || path.startsWith('/api/__test/')) testApiRequests.push(path)
  })
  page.on('response', response => {
    const path = new URL(response.url()).pathname
    if (path.startsWith('/api/')) statuses.push({ method: response.request().method(), path, status: response.status() })
  })
  page.on('pageerror', error => pageErrors.push(error.message))

  try {
    const open = receive(page, 'GET', registrationStatus)
    await page.goto('/user/login')
    const initial = await open
    expect(initial.status()).toBe(200)
    expect(await initial.json()).toEqual({ registration_open: true, initial_admin_required: true })
    await page.getByRole('link', { name: 'Sign up', exact: true }).click()
    await expect(page).toHaveURL(/\/user\/register$/)
    await page.getByLabel('Email', { exact: true }).fill(email)
    await page.getByLabel('Password', { exact: true }).fill(password)
    await page.getByLabel('Confirm password', { exact: true }).fill(password)

    const registered = receive(page, 'POST', '/api/auth/register')
    const login = receive(page, 'POST', '/api/auth/login-json')
    const currentUser = receive(page, 'GET', '/api/auth/me')
    await page.getByRole('button', { name: 'Sign up', exact: true }).click()
    const registration = await registered
    expect(registration.status(), 'the real form must create the initial account').toBe(201)
    const user = await registration.json()
    expect(user).toMatchObject({ id: expect.any(Number), email, is_active: true })
    const session = await login
    expect(session.status(), 'signup must sign the account in through the browser API').toBe(200)
    const accessToken = setup || standardChat ? (await session.json()).access_token : null
    const me = await currentUser
    expect(me.status()).toBe(200)
    expect(await me.json()).toMatchObject({ id: user.id, email })
    expect((await context.cookies()).find(cookie => cookie.name === 'galaris_refresh')).toMatchObject({
      httpOnly: true, sameSite: 'Lax', path: '/api/auth',
    })
    await expect(page).not.toHaveURL(/\/user\/register$/)

    const closed = await request.get(registrationStatus)
    expect(closed.status()).toBe(200)
    expect(await closed.json()).toEqual({ registration_open: false, initial_admin_required: false })

    const catalogue = receive(page, 'GET', '/api/chat/recipients')
    await page.goto('/chat')
    const selection = await catalogue
    expect(selection.status(), 'the Chat page must load the installed assistant').toBe(200)
    const { agents } = await selection.json()
    let assistant = agents.find(agent => agent.code === 'galaris')
    expect(assistant).toMatchObject({ agent_id: expect.any(Number), display_name: expect.any(String), active: true })
    if (standardChat) {
      const providerConfigurationStatus = await configureProvider(request, accessToken)
      await info.attach('standard-provider-configuration', { contentType: 'application/json',
        body: JSON.stringify({ agent: assistant.agent_id, providerConfigurationStatus }) })
    }
    if (setup) {
      const receipt = await prepareTextAgent(request, accessToken, assistant)
      await info.attach('first-response-setup', { contentType: 'application/json', body: JSON.stringify(receipt) })
      const updated = receive(page, 'GET', '/api/chat/recipients')
      await page.reload()
      const response = await updated
      expect(response.status()).toBe(200)
      assistant = (await response.json()).agents.find(agent => agent.agent_id === receipt.id)
      expect(assistant).toMatchObject({ code: textAgentCode, display_name: expect.any(String), active: true })
    }
    await page.getByRole('button', { name: `New conversation with ${assistant.display_name}`, exact: true }).click()
    const dialog = page.getByRole('dialog').filter({ hasText: 'New conversation with an agent' })
    await dialog.getByRole('textbox', { name: 'Conversation name', exact: true }).fill(label)
    const created = receive(page, 'POST', rooms)
    await dialog.getByRole('button', { name: 'Chat', exact: true }).click()
    const published = await created
    expect(published.status(), 'the actual form must create the private room').toBe(201)
    const room = await published.json()
    const privateRoom = { agent_id: assistant.agent_id, label, role: 'owner', kind: 'direct', conversation_type: 'text' }
    expect(room).toMatchObject(privateRoom)
    expect(room.members).toHaveLength(2)
    expect(room.members).toEqual(expect.arrayContaining([
      expect.objectContaining({ external_id: `agent:${assistant.agent_id}`, is_ai: true, role: 'member' }),
      expect.objectContaining({ external_id: `user:${user.id}`, is_ai: false, role: 'owner' }),
    ]))

    const roomPath = `${rooms}/${room.id}`
    const emptyConversation = page.locator('.message-timeline').getByText('No messages', { exact: true })
    await expect(page).toHaveURL(new RegExp(`[?&]room=${room.id}(?:&|$)`))
    await expect(emptyConversation).toBeVisible()
    const refresh = receive(page, 'POST', '/api/auth/refresh')
    const reopening = receive(page, 'GET', roomPath)
    const messages = receive(page, 'GET', `${roomPath}/messages`)
    await page.reload()
    expect((await refresh).status(), 'reload must restore the real refresh-cookie session').toBe(200)
    const reopened = await reopening
    expect(reopened.status()).toBe(200)
    expect(await reopened.json()).toMatchObject({ ...privateRoom, id: room.id, external_id: room.external_id })
    expect((await messages).status()).toBe(200)
    await expect(emptyConversation).toBeVisible()
    expect(statuses.filter(item => item.path === rooms && item.method === 'POST')).toEqual([
      { method: 'POST', path: rooms, status: 201 },
    ])
    expect(testApiRequests).toEqual([])
    expect(pageErrors).toEqual([])
  } finally {
    await info.attach('public-api-statuses', { contentType: 'application/json', body: JSON.stringify(statuses) })
  }
})
