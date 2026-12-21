import { seedAccount } from '../account.mjs'
import { providePortraits, setupAgentAdministration } from '../agent-administration.mjs'
import { randomUUID } from 'node:crypto'
import { notificationPrompt } from '../notification-prompt.mjs'
import { test, expect } from '@playwright/test'
import { collectPageErrors } from '../page-errors.mjs'
import { consultTeamAgents, consultTeamConnections, northAgent, southAgent, teamConnector, teamProfile } from '../agent-team-consultation.mjs'

test('agent consultation shows agents from each of the user’s teams', async ({ page, request }) => {
  const read = async response => {
    expect(response.ok(), await response.text()).toBeTruthy()
    return response.json()
  }
  const fixture = await seedAccount()
  const admin = await read(await request.post('/api/auth/login-json', { data: { email: fixture.email, password: fixture.password } }))
  const headers = { Authorization: `Bearer ${admin.access_token}`, 'X-Editorial-Profile-Version': '1' }
  const unique = randomUUID()
  const credentials = { email: `agent-reader-${unique}@example.com`, password: 'Synthetic-agent-reader-123!' }
  const user = await read(await request.post('/api/auth/users', { headers, data: { ...credentials, language: 'en' } }))
  const privileges = await read(await request.get('/api/authorize/privileges', { headers }))
  const role = await read(await request.post('/api/authorize/roles', { headers, data: { code: `agent-reader-${unique}` } }))
  await read(await request.post(`/api/authorize/roles/${role.id}/privileges`, {
    headers, data: { privilege_ids: ['AGENT_ACCESS', 'CONNECTION_ACCESS'].map(code => privileges.find(privilege => privilege.code === code).id) },
  }))
  await read(await request.post('/api/authorize/assignments', { headers, data: { user_id: user.id, role_id: role.id, is_default: true } }))
  const basis = await read(await request.get(`/api/agents/${fixture.agent_id}`, { headers }))
  const service = await read(await request.post('/api/services', { headers, data: {
    code: `team-connector-${unique}`, label: teamConnector,
  } }))

  const teamNames = [`Synthetic North ${fixture.agent_id}`, `Synthetic South ${fixture.agent_id}`]
  for (const [index, name] of teamNames.entries()) {
    const team = await read(await request.post('/api/teams', { headers, data: { name, manager_user_id: basis.user_id } }))
    const membership = await request.put(`/api/teams/${team.id}/humans/${user.id}`, { headers, data: { present: true } })
    expect(membership.ok(), await membership.text()).toBeTruthy()
    const agent = await read(await request.post('/api/agents', { headers, data: {
      code: `team-reader-${index}-${unique}`, title_id: basis.title_id, team_ids: [team.id],
      first_name: index === 0 ? northAgent : southAgent,
      job_description: `<p>${teamProfile}</p>`,
    } }))
    if (index === 0) await read(await request.post('/api/connections', { headers, data: {
      service_id: service.id, agent_id: agent.id, active: true,
    } }))
  }

  const session = await read(await page.request.post('/api/auth/login-json', { data: credentials }))
  await page.addInitScript(token => localStorage.setItem('access_token', token), session.access_token)
  const errors = collectPageErrors(page)
  await consultTeamAgents(page, teamNames[1])
  await consultTeamConnections(page)
  expect(errors()).toEqual([])
})

async function signInAdministrator(page, request) {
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
  // Resolve optional onboarding before opening the growing agent catalogue.
  // Its locator handler would otherwise run inside the portrait assertions.
  await pageErrors.settle()
  const promptToDismiss = notificationPrompt(page)
  if (await promptToDismiss.isVisible()) {
    await promptToDismiss.getByRole('button', { name: 'Plus tard', exact: true }).click()
    await expect(promptToDismiss).toBeHidden()
  }
  await page.addLocatorHandler(notificationPrompt(page), async prompt => {
    await prompt.getByRole('button', { name: 'Plus tard', exact: true }).click()
  })
  const headers = { Authorization: `Bearer ${session.access_token}` }
  return { fixture, headers, pageErrors }
}

const portraitTest = test.extend({
  portrait: async ({ page, request }, use) => {
    const { fixture, headers, pageErrors } = await signInAdministrator(page, request)
    const setup = await setupAgentAdministration(request, headers, fixture.agent_id)
    const team = await request.post('/api/teams', { headers, data: {
      name: `Synthetic portrait team ${fixture.agent_id}`, manager_user_id: setup.user_id,
    } })
    expect(team.ok(), await team.text()).toBeTruthy()
    // These portraits belong to unassigned agents, even when other teams exist.
    const unassigned = page.locator('body:not(:has([role="dialog"]:visible))')
      .getByRole('tab', { name: /^(No team|Sans équipe)$/, exact: true }).and(page.locator('[aria-selected="false"]'))
    await page.addLocatorHandler(unassigned, tab => tab.click())
    await providePortraits(page, request, headers, fixture.agent_id, profile_id =>
      use({ fixture, setup: { ...setup, profile_id }, headers, invoke: setup.invokeWithApproval, pageErrors }))
  },
})

test('the agent form keeps the combined internal harness after reopening', async ({ page, request }) => {
  const { fixture, pageErrors } = await signInAdministrator(page, request)
  await page.goto('/agent')
  await page.getByRole('button', { name: 'Nouvel Agent', exact: true }).click()
  const dialog = page.getByRole('dialog').filter({ has: page.getByLabel('Prénom *', { exact: true }) })
  const harness = dialog.getByRole('combobox', { name: 'Harnais', exact: true })
  const internalHarness = 'Harnais interne + Claude Agent'
  const name = `Embedded harness ${fixture.agent_id}`
  await dialog.getByLabel("Code de l'agent", { exact: true }).fill(`embedded-${fixture.agent_id}`)
  await dialog.getByLabel('Prénom *', { exact: true }).fill(name)
  await dialog.getByRole('combobox', { name: 'Civilité *', exact: true }).click()
  await page.getByRole('option', { name: 'Monsieur (M)', exact: true }).click()
  await expect(harness).toHaveValue(internalHarness)
  const creation = page.waitForResponse(response => new URL(response.url()).pathname === '/api/agents' && response.request().method() === 'POST')
  await dialog.getByRole('button', { name: 'Créer', exact: true }).click()
  const created = await creation
  expect(created.status(), await created.text()).toBe(201)
  const saved = await created.json()
  expect(saved).toMatchObject({ agent_driver: 'internal', work_harness_id: null })
  await expect(dialog).toHaveCount(0)

  const card = page.locator('.agent-card').filter({ has: page.getByText(name, { exact: true }) })
  await expect(card.getByText(internalHarness, { exact: true })).toBeVisible()
  const open = card.getByRole('button', { name: /Modifier l.agent/ })
  await open.click()
  await expect(harness).toHaveValue(internalHarness)
  expect(pageErrors()).toEqual([])
})

portraitTest('AgentAdmin creates an agent and generated portraits remain visible after reopening and replacement', async ({ page, request, portrait: context }) => {
  test.setTimeout(90_000)
  const { fixture, setup, headers, invoke, pageErrors } = context
  const created = await invoke('agent_create', { configuration: {
    user_id: setup.user_id, title_id: setup.title_id,
    code: `portrait-${fixture.agent_id}`, first_name: 'Lyra', last_name: `Qualification ${fixture.agent_id}`,
    personality: '<p>Observatrice patiente.</p>', job_title: 'Astronome',
  } })
  expect(created.isError).toBe(false)
  const target = created.structuredContent
  const catalogue = await invoke('agent_service_list', { agent_id: target.id, search: 'browser', limit: 500 })
  expect(catalogue.isError).toBe(false)
  expect(catalogue.structuredContent.items.some(tool => tool.service_code === 'browser')).toBe(true)
  const errors = []
  let directoryReads = 0
  page.on('request', request => {
    const url = new URL(request.url())
    if (request.method() === 'GET' && url.pathname === '/api/agents' && !Number(url.searchParams.get('skip'))) directoryReads++
  })
  page.on('response', response => {
    const path = new URL(response.url()).pathname
    if (path.startsWith('/api/') && response.status() >= 400) errors.push(`${response.status()} ${path}`)
  })
  await pageErrors.settle()
  await page.goto('/agent')
  await expect(page.getByText(`Lyra Qualification ${fixture.agent_id}`, { exact: true })).toBeVisible()
  await pageErrors.settle()
  expect(directoryReads).toBe(1)
  const portrait = page.getByRole('img', { name: `Lyra Qualification ${fixture.agent_id}`, exact: true })
  const pixel = () => portrait.evaluate(img => {
    if (!img.complete || !img.naturalWidth) return null
    const canvas = document.createElement('canvas')
    canvas.width = canvas.height = 1
    const context = canvas.getContext('2d')
    context.drawImage(img, 0, 0, 1, 1)
    return [...context.getImageData(0, 0, 1, 1).data].slice(0, 3)
  })
  for (const [instructions, expected] of [['blue backdrop', [0, 0, 255]], ['green backdrop', [0, 128, 0]]]) {
    const before = directoryReads
    await page.locator('a[href="/params"]').first().click()
    await expect(page).toHaveURL(/\/params$/)
    const generation = await invoke('agent_avatar_generate', { agent_id: target.id, instructions })
    expect(generation.isError).toBe(false)
    expect(generation.structuredContent.registered).toBe(true)
    expect(generation.structuredContent.status).toBe('success')
    await page.locator('a[href="/agent"]').first().click()
    await expect(portrait).toBeVisible()
    await expect.poll(() => portrait.evaluate(img => [img.naturalWidth, img.naturalHeight])).toEqual([500, 313])
    await expect.poll(async () => {
      const rgb = await pixel()
      return rgb !== null && rgb.every((value, index) => Math.abs(value - expected[index]) <= 3)
    }).toBe(true)
    await pageErrors.settle()
    expect(directoryReads).toBe(before + 1)
    await page.locator('a[href="/params"]').first().click()
    await page.locator('a[href="/agent"]').first().click()
    await expect.poll(async () => {
      const rgb = await pixel()
      return rgb !== null && rgb.every((value, index) => Math.abs(value - expected[index]) <= 3)
    }).toBe(true)
  }
  const read = await (await request.get(`/api/agents/${target.id}`, { headers })).json()
  expect(read.has_avatar).toBe(true)
  expect(read.personality).toBe('<p>Observatrice patiente.</p>')
  const revoked = await request.patch(`/api/connections/${setup.connection_id}`, {
    headers, data: { params: { 'services.management_scope': 'usage' } },
  })
  expect(revoked.ok(), await revoked.text()).toBeTruthy()
  expect((await invoke('agent_service_list', { agent_id: target.id })).isError).toBe(true)
  expect((await invoke('agent_update', { agent_id: target.id, changes: { job_title: 'Refusé' } })).isError).toBe(true)
  expect((await (await request.get(`/api/agents/${target.id}`, { headers })).json()).job_title).toBe('Astronome')
  expect([...errors, ...pageErrors()]).toEqual([])
  expect((await request.delete(`/api/agents/${target.id}`, { headers })).status()).toBe(204)
})

test('AgentAdmin title changes refresh the reference catalogue after reopening', async ({ page, request }) => {
  test.setTimeout(90_000)
  const { fixture, headers, pageErrors } = await signInAdministrator(page, request)
  const { invokeWithApproval: invoke } = await setupAgentAdministration(request, headers, fixture.agent_id)
  // Shared references must refresh after an external administration operation.
  await page.goto('/agent')
  await page.locator('a[href="/params"]').first().click()
  const originalLabel = `Civilité synthétique ${fixture.agent_id}`
  const renamedLabel = `Civilité renommée ${fixture.agent_id}`
  const title = await invoke('agent_title_create', { configuration: { label: originalLabel, gender: 'F' } })
  expect(title.isError).toBe(false)
  await page.locator('a[href="/agent"]').first().click()
  await page.getByRole('tab', { name: 'Civilités', exact: true }).click()
  // Browse the reference catalogue through its supported pagination controls.
  const pageSize = page.locator('.q-table__bottom .q-select')
  await pageSize.click()
  await page.getByRole('option', { name: '500', exact: true }).click()
  await expect(page.getByText(originalLabel, { exact: true })).toBeVisible()
  await page.locator('a[href="/params"]').first().click()
  expect((await invoke('agent_title_update', { title_id: title.structuredContent.id, changes: { label: renamedLabel } })).isError).toBe(false)
  // Switching tabs while the directory loads must not cancel the shared read.
  let release
  const opened = new Promise(resolve => { release = resolve })
  await page.route('**/api/agents/titles?*', async route => {
    const response = await route.fetch()
    await opened
    await route.fulfill({ response })
  }, { times: 1 })
  try {
    await page.locator('a[href="/agent"]').first().click()
    await page.getByRole('tab', { name: 'Civilités', exact: true }).click()
    await expect(pageSize).toBeVisible()
  } finally { release() }
  await pageSize.click()
  await page.getByRole('option', { name: '500', exact: true }).click()
  await expect(page.getByText(renamedLabel, { exact: true })).toBeVisible()
  await expect(page.getByText(originalLabel, { exact: true })).toHaveCount(0)
  expect((await request.delete(`/api/agents/titles/${title.structuredContent.id}`, { headers })).status()).toBe(204)
  expect(pageErrors()).toEqual([])
})

portraitTest('the avatar button uses the default image profile and refreshes the portrait after reopening', async ({ page, request, portrait: context }, testInfo) => {
  test.setTimeout(90_000)
  const { fixture, setup, headers, invoke, pageErrors } = context
  const activated = await request.post(`/api/llm-profiles/${setup.profile_id}/use`, { headers })
  expect(activated.ok(), await activated.text()).toBeTruthy()
  const created = await invoke('agent_create', { configuration: {
    user_id: setup.user_id, title_id: setup.title_id,
    code: `button-portrait-${fixture.agent_id}`, first_name: 'Lyra', last_name: `Portrait ${fixture.agent_id}`,
    personality: '<p>Observatrice patiente.</p>', job_title: 'Astronome', job_description: '<p>Étudier les galaxies.</p>',
  } })
  expect(created.isError).toBe(false)
  const target = created.structuredContent
  await page.goto('/agent')
  const card = page.locator('.agent-card').filter({ has: page.getByText(`Lyra Portrait ${fixture.agent_id}`, { exact: true }) })
  const open = card.getByRole('button', { name: /Modifier l.agent/ })
  await open.click()
  const dialog = page.getByRole('dialog').filter({ has: page.getByLabel('Prénom *', { exact: true }) })
  const generate = dialog.getByRole('button', { name: 'Générer un avatar', exact: true })
  await expect(generate).toBeEnabled()
  await dialog.getByLabel('Prénom *', { exact: true }).fill('Brouillon')
  await expect(generate).toBeDisabled()
  await dialog.getByLabel('Prénom *', { exact: true }).fill('Lyra')
  await generate.click()
  const generationDialog = page.getByRole('dialog').filter({ has: page.getByLabel('Consignes de génération (facultatif)', { exact: true }) })
  await generationDialog.getByLabel('Consignes de génération (facultatif)', { exact: true }).fill('Portrait humain réaliste, cheveux argentés, veste verte et lunettes.')
  await generationDialog.getByRole('button', { name: 'Générer un avatar', exact: true }).click()
  await expect(page.getByText('Avatar généré avec succès', { exact: true })).toBeVisible()
  await expect(dialog.locator('.agent-dialog-avatar img')).toHaveJSProperty('naturalWidth', 500)
  await testInfo.attach('generated-avatar', { body: await dialog.screenshot(), contentType: 'image/png' })
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)
  await open.click()
  await expect(dialog.locator('.agent-dialog-avatar img')).toHaveJSProperty('naturalWidth', 500)
  await page.keyboard.press('Escape')
  const removed = await request.put(`/api/llm-profiles/${setup.profile_id}`, { headers, data: { image_llm_id: null } })
  expect(removed.ok(), await removed.text()).toBeTruthy()
  await open.click()
  await expect(generate).toHaveCount(0)
  await expect(dialog.locator('.agent-dialog-avatar img')).toHaveJSProperty('naturalWidth', 500)
  await page.keyboard.press('Escape')
  const saved = await (await request.get(`/api/agents/${target.id}`, { headers })).json()
  expect(saved.has_avatar).toBe(true)
  expect(saved.first_name).toBe('Lyra')
  expect(pageErrors()).toEqual([])
})
