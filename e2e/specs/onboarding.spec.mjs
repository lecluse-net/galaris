import { test, expect } from '@playwright/test'
import { fixtureClient, seedAccount } from '../account.mjs'
import { collectPageErrors } from '../page-errors.mjs'
import { withSidebarDismissal } from '../sidebar.mjs'

const welcomeTest = test.extend({
  fixture: async ({}, use) => {
    const account = await seedAccount()
    // The Rust browser stack has already exercised Chat with two test providers.
    // Keep the default OpenRouter entry visible, without any configured model.
    const db = fixtureClient()
    await db.connect()
    try {
      const { rows } = await db.query(`UPDATE llm_providers SET is_active=false
        WHERE base_url='http://agent-ui:9108/v1' AND is_active RETURNING id`)
      try {
        await use(account)
      } finally {
        await db.query('UPDATE llm_providers SET is_active=true WHERE id=ANY($1::int[])', [rows.map(row => row.id)])
      }
    } finally {
      await db.end()
    }
  },
  languageSetting: async ({ request }, use) => {
    let previous
    let headers
    await use(async accessToken => {
      headers = { Authorization: `Bearer ${accessToken}` }
      const response = await request.get('/api/params', { headers })
      expect(response.ok()).toBeTruthy()
      previous = (await response.json()).params.find(param => param.name === 'DEFAULT_LANGUAGE').value
      const cleared = await request.put('/api/params/DEFAULT_LANGUAGE', { headers, data: { value: '' } })
      expect(cleared.ok()).toBeTruthy()
    })
    if (headers) {
      const clearedKey = await request.put('/api/llm-providers/catalog/openrouter', { headers, data: { api_key: null } })
      expect(clearedKey.ok(), await clearedKey.text()).toBeTruthy()
      const restored = await request.put('/api/params/DEFAULT_LANGUAGE', { headers, data: { value: previous } })
      expect(restored.ok()).toBeTruthy()
    }
  },
})

welcomeTest('welcome persists the default language and opens configuration pages in the assembled app', async ({ page, request, languageSetting, fixture }, testInfo) => {
  const pageErrors = collectPageErrors(page)
  const refresh = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
  await pageErrors.settle()
  await page.goto('/user/login')
  await refresh
  await page.locator('input[type=email]').fill(fixture.email)
  await page.locator('input[type=password]').fill(fixture.password)
  const login = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
  await page.locator('button[type=submit]').click()
  const session = await (await login).json()
  await expect(page.locator('.home-page, .welcome-page')).toBeVisible()
  await pageErrors.settle()
  await languageSetting(session.access_token)
  await expect(page.locator('.user-menu-wrapper').first()).toBeVisible()
  const overview = await request.get('/api/onboarding/overview', { headers: { Authorization: `Bearer ${session.access_token}` } })
  expect(overview.ok()).toBeTruthy()
  expect(await overview.json()).toMatchObject({
    language_configured: false,
    llm_provider: { has_data: false },
    agents: { has_data: true },
  })
  // The profile is already French; missing instance language must still open Welcome.
  await pageErrors.settle()
  await page.goto('/')

  // Default OpenRouter activation alone must lead to provider setup.
  await page.getByRole('button', { name: /Configurer un LLM/ }).click()
  const llmStep = page.getByRole('article', { name: 'Configurer un LLM', exact: true })
  await expect(llmStep.getByText('À configurer', { exact: true })).toBeVisible()
  await llmStep.screenshot({ path: testInfo.outputPath('llm-missing-key.png') })
  await llmStep.getByRole('link').click()
  await expect(page).toHaveURL(/\/llm\?tab=providers$/)
  const configured = await request.put('/api/llm-providers/catalog/openrouter', {
    headers: { Authorization: `Bearer ${session.access_token}` },
    data: { api_key: 'synthetic-e2e-inference-key', is_active: true },
  })
  expect(configured.ok(), await configured.text()).toBeTruthy()
  const ready = await request.get('/api/onboarding/overview', {
    headers: { Authorization: `Bearer ${session.access_token}` },
  })
  expect(ready.ok()).toBeTruthy()
  expect(await ready.json()).toMatchObject({ llm_provider: { has_data: true } })
  await pageErrors.settle()
  await page.goto('/')

  const errors = []
  page.on('response', response => {
    if (new URL(response.url()).pathname.startsWith('/api/') && response.status() >= 400) {
      errors.push(`${response.status()} ${response.request().method()} ${response.url()}`)
    }
  })
  const language = page.getByRole('combobox', { name: 'Langue par défaut' })
  await expect(language).toBeVisible()
  await language.click()
  const saved = page.waitForResponse(response => response.url().endsWith('/api/params/DEFAULT_LANGUAGE') && response.request().method() === 'PUT')
  await page.getByRole('option', { name: 'Français', exact: true }).click()
  expect((await saved).ok()).toBeTruthy()
  await expect(page.locator('.welcome-page')).toBeVisible()
  await pageErrors.settle()
  await page.reload()
  await expect(page.getByRole('heading', { name: 'Bienvenue sur Galaris' })).toBeVisible()
  const confirmation = page.getByRole('button', { name: 'Configuration terminée — ouvrir l’accueil', exact: true })
  await expect(confirmation).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('welcome-confirmation.png'), fullPage: true })
  // Explicit confirmation mounts Home's independent panels. Wait for their reads
  // before reloading to verify the account's persisted choice.
  const homeLoaded = Promise.all([
    '/api/chat/rooms', '/api/work/recent', '/api/processes/runs',
    '/api/memory/recent', '/api/incidents/recent', '/api/dashboard',
  ].map(path => page.waitForResponse(response => new URL(response.url()).pathname === path)
    .then(response => response.finished())))
  const dismissed = page.waitForResponse(response => response.url().endsWith('/api/auth/me/help-dismissals/onboarding.welcome') && response.request().method() === 'PUT')
  await confirmation.press('Enter')
  expect((await dismissed).status()).toBe(204)
  await expect(page.locator('.home-page')).toBeVisible()
  await homeLoaded
  await pageErrors.settle()
  await page.reload()
  await expect(page.locator('.home-page')).toBeVisible()
  await expect(language).toHaveCount(0)
  await pageErrors.settle()
  await page.goto('/welcome')
  const languageStep = page.getByRole('article', { name: 'Langue par défaut' })
  await expect(languageStep.getByRole('status')).toContainText('Français')
  await expect(language).toHaveCount(0)
  await expect(languageStep.getByRole('link')).toHaveCount(0)

  for (const width of [1440, 390]) {
    await page.setViewportSize({ width, height: 1000 })
    await pageErrors.settle()
    await page.goto('/welcome')
    await expect(languageStep).toBeVisible()
    if (width < 1024) {
      const backdrop = page.locator('.q-drawer__backdrop')
      // Resizing and route changes can already close the mobile drawer.
      // Open it explicitly to exercise dismissal regardless of that timing.
      if (!await backdrop.isVisible()) {
        await page.locator('.mobile-taskbar').getByRole('button', { name: 'Déployer la sidebar' }).click()
      }
      await expect(backdrop).toBeVisible()
      await backdrop.click({ position: { x: width - 10, y: 200 } })
      await expect(backdrop).toBeHidden()
    }
    const journey = page.getByRole('region', { name: 'Parcours de configuration' })
    const agent = journey.getByRole('button', { name: /Créer votre premier agent/ })
    await expect(agent).toBeVisible()
    await expect.poll(() => journey.locator('.q-stepper__header').evaluate(header => header.scrollWidth <= header.clientWidth)).toBe(true)
    await journey.screenshot({ path: testInfo.outputPath(`journey-fr-${width}.png`) })
    await agent.focus()
    await page.keyboard.press('Enter')
    const content = page.getByRole('article', { name: 'Créer votre premier agent' })
    await expect(content).toBeVisible()
    await content.getByRole('link').click()
    await expect(page).toHaveURL(/\/agent$/)
    await expect(page.getByRole('heading', { name: 'Agents', exact: true })).toBeVisible()
  }
  expect([...errors, ...pageErrors()]).toEqual([])
})

welcomeTest('the member home opens an authorized agent profile while platform setup is incomplete', async ({ page, request, fixture }, testInfo) => {
  const checked = async response => {
    expect(response.ok(), await response.text()).toBeTruthy()
    return response.status() === 204 ? undefined : response.json()
  }
  const session = await checked(await request.post('/api/auth/login-json', {
    data: { email: fixture.email, password: fixture.password },
  }))
  const headers = { Authorization: `Bearer ${session.access_token}`, 'X-Editorial-Profile-Version': '1' }
  const credentials = { email: `synthetic-member-${fixture.agent_id}@example.com`, password: 'Synthetic-member-home-123' }
  const member = await checked(await request.post('/api/auth/users', {
    headers, data: { ...credentials, display_name: 'Synthetic member', language: 'en' },
  }))
  const role = await checked(await request.post('/api/authorize/roles', {
    headers, data: { code: `member-home-${fixture.agent_id}` },
  }))
  const catalogue = await checked(await request.get('/api/authorize/privileges', { headers }))
  await checked(await request.post(`/api/authorize/roles/${role.id}/privileges`, {
    headers, data: { privilege_ids: catalogue.filter(item => ['CHAT_ACCESS', 'CHAT_SEND', 'DOCUMENT_ACCESS'].includes(item.code)).map(item => item.id) },
  }))
  await checked(await request.post('/api/authorize/assignments', { headers,
    data: { user_id: member.id, role_id: role.id, is_default: true } }))
  const manager = await checked(await request.get('/api/auth/me', { headers }))
  const team = await checked(await request.post('/api/teams', { headers, data: {
    name: `Synthetic research team ${fixture.agent_id}`, manager_user_id: manager.id,
  } }))
  await checked(await request.put(`/api/teams/${team.id}/humans/${member.id}`, { headers, data: { present: true } }))
  await checked(await request.put(`/api/agents/teams/${team.id}/members/${fixture.agent_id}`, { headers, data: { present: true } }))
  const agent = await checked(await request.put(`/api/agents/${fixture.agent_id}`, { headers, data: {
    job_title: 'Research analyst', job_description: '<p>Prepare research briefs.</p>', personality: '<p>Curious and precise.</p>',
  } }))

  const pageErrors = collectPageErrors(page)
  const onboardingRequests = []
  page.on('request', request => {
    if (new URL(request.url()).pathname === '/api/onboarding/overview') onboardingRequests.push(request.url())
  })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto('/user/login')
  await page.locator('input[type=email]').fill(credentials.email)
  await page.locator('input[type=password]').fill(credentials.password)
  await page.locator('button[type=submit]').click()
  await expect(page.getByRole('region', { name: 'Your teams' })).toContainText(team.name)
  const uses = page.getByRole('region', { name: 'What you can do' })
  await expect(uses.getByRole('link', { name: 'Open Documents' })).toHaveAttribute('href', '/documents')
  await expect(uses.getByRole('link', { name: 'Open Processes' })).toHaveCount(0)
  await page.screenshot({ path: testInfo.outputPath('member-home-desktop.png') })

  await page.setViewportSize({ width: 390, height: 900 })
  const name = `${agent.first_name} ${agent.last_name}`
  await withSidebarDismissal(page, () => page.getByRole('button', { name }).click())
  const profile = page.getByRole('dialog', { name })
  await expect(profile).toContainText('Research analyst')
  await expect(profile).toContainText('Prepare research briefs.')
  await expect(profile).toContainText('Curious and precise.')
  await expect(profile).toContainText('No external tools connected.')
  await page.screenshot({ path: testInfo.outputPath('member-profile-mobile.png') })
  await page.keyboard.press('Escape')
  await expect(profile).toHaveCount(0)
  expect(onboardingRequests).toEqual([])
  await pageErrors.settle()
  expect(pageErrors()).toEqual([])
})
