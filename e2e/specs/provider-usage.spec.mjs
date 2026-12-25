import { seedAccount } from '../account.mjs'
import { test, expect } from '../provider-usage.mjs'
import { collectPageErrors } from '../page-errors.mjs'

async function signIn(page, request) {
  // Provider changes abort quota reads; the assertions below await each visible
  // result. Keep observing their errors without waiting on an abandoned read.
  const pageErrors = collectPageErrors(page, {
    waitForRequest: outgoing => !new URL(outgoing.url()).pathname.endsWith('/quota'),
  })
  const fixture = await seedAccount()
  const refresh = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
  await pageErrors.settle()
  await page.goto('/user/login')
  await refresh
  await page.locator('input[type=email]').fill(fixture.email)
  await page.locator('input[type=password]').fill(fixture.password)
  const login = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
  await page.locator('button[type=submit]').click()
  const session = await (await login).json()
  await expect(page.locator('.user-menu-wrapper').first()).toBeVisible()
  // The installation ships an unconfigured OpenRouter connection. Keep the
  // journey on the synthetic service rather than trying its external catalog.
  expect((await request.put('/api/llm-providers/catalog/openrouter', {
    headers: { Authorization: `Bearer ${session.access_token}` }, data: { is_active: false },
  })).ok()).toBeTruthy()
  const failures = []
  page.on('response', response => {
    if (new URL(response.url()).pathname.startsWith('/api/') && response.status() >= 400
        && !response.url().endsWith('/quota')) failures.push(`${response.status()} ${response.url()}`)
  })
  return { failures, pageErrors, session }
}

test('provider credits open, refresh, recover and reopen in the assembled application', async ({ page, request, upstream }, testInfo) => {
  const { failures, pageErrors, session } = await signIn(page, request)
  const configured = await request.put('/api/llm-providers/catalog/elevenlabs', {
    headers: { Authorization: `Bearer ${session.access_token}` },
    data: { api_key: 'synthetic-e2e-quota-key', is_active: true },
  })
  expect(configured.ok(), await configured.text()).toBeTruthy()
  await upstream.connect('elevenlabs', (await configured.json()).id)
  for (const width of [1440, 390]) {
    await page.setViewportSize({ width, height: 1100 })
    upstream.usage(2500, 200)
    await pageErrors.settle()
    await page.goto('/llm?tab=providers')
    if (width < 1024) {
      await page.addLocatorHandler(page.locator('.q-drawer__backdrop'), async backdrop => {
        await backdrop.click({ position: { x: width - 10, y: 200 } })
      }, { times: 1 })
    }
    await page.locator('.provider-list-panel').getByText('ElevenLabs', { exact: true }).click()
    const panel = page.locator('.provider-config-panel')
    await expect(panel.getByText('25 % utilisés', { exact: true })).toBeVisible()
    await expect(panel.getByText(/^Restants :.*7.*500.*crédits$/)).toBeVisible()
    await expect(panel.getByText(/^Réinitialisation :/)).toBeVisible()
    await panel.screenshot({ path: testInfo.outputPath(`provider-credits-${width}.png`) })
    upstream.usage(10000, 200)
    const reload = panel.getByRole('button', { name: 'Actualiser les limites' })
    await reload.focus()
    await page.keyboard.press('Enter')
    await expect(panel.getByText('100 % utilisés', { exact: true })).toBeVisible()
    await expect(panel.getByText('Restants : 0 crédits', { exact: true })).toBeVisible()
    upstream.usage(10000, 503)
    await reload.click()
    await expect(panel.getByRole('alert').filter({ hasText: 'Limites indisponibles' })).toBeVisible()
    upstream.usage(5000, 200)
    await reload.click()
    await expect(panel.getByText('50 % utilisés', { exact: true })).toBeVisible()
    await page.locator('.provider-list-panel').getByText('DeepSeek', { exact: true }).click()
    await expect(panel.getByText('Consommation et crédits', { exact: true })).toHaveCount(0)
    await page.locator('.provider-list-panel').getByText('ElevenLabs', { exact: true }).click()
    await expect(panel.getByText('50 % utilisés', { exact: true })).toBeVisible()
  }
  expect([...failures, ...pageErrors()]).toEqual([])
})

test('Fireworks shows no credit balance after reopening', async ({ page, request, upstream }, testInfo) => {
  const { failures, pageErrors, session } = await signIn(page, request)
  const configured = await request.put('/api/llm-providers/catalog/fireworks', {
    headers: { Authorization: `Bearer ${session.access_token}` },
    data: { api_key: 'synthetic-e2e-fireworks-key', is_active: false, configuration: {} },
  })
  expect(configured.ok(), await configured.text()).toBeTruthy()
  await upstream.connect('fireworks', (await configured.json()).id)
  for (const width of [1440, 390]) {
    await page.setViewportSize({ width, height: 1100 })
    await pageErrors.settle()
    await page.goto('/llm?tab=providers')
    if (width < 1024) {
      await page.addLocatorHandler(page.locator('.q-drawer__backdrop'), async backdrop => {
        await backdrop.click({ position: { x: width - 10, y: 200 } })
      }, { times: 1 })
    }
    await page.locator('.provider-list-panel').getByText('Fireworks AI', { exact: true }).click()
    const panel = page.locator('.provider-config-panel')
    const key = panel.getByLabel('Jeton / clé API', { exact: true })
    await expect(key).toBeVisible()
    await key.focus()
    await expect(key).toBeFocused()
    await expect(panel.getByText('Solde disponible', { exact: true })).toHaveCount(0)
    await expect(panel.getByRole('link', { name: 'Voir mon solde Fireworks' })).toHaveCount(0)
    await expect(panel.getByRole('progressbar')).toHaveCount(0)
    await expect(panel.getByText(/^Restants :/)).toHaveCount(0)
    await page.locator('.provider-list-panel').getByText('DeepSeek', { exact: true }).click()
    await page.locator('.provider-list-panel').getByText('Fireworks AI', { exact: true }).click()
    await expect(key).toBeVisible()
    await expect(panel.getByText('Solde disponible', { exact: true })).toHaveCount(0)
    await expect(panel.getByRole('progressbar')).toHaveCount(0)
    await expect(panel.getByText(/^Restants :/)).toHaveCount(0)
    await panel.screenshot({ path: testInfo.outputPath(`fireworks-config-${width}.png`) })
  }
  expect([...failures, ...pageErrors()]).toEqual([])
})

test('OpenRouter separates management and inference credits', async ({ page, request, upstream }, testInfo) => {
  const { failures, pageErrors, session } = await signIn(page, request)
  expect((await request.put('/api/llm-providers/catalog/openrouter', {
    headers: { Authorization: `Bearer ${session.access_token}` },
    data: { api_key: 'synthetic-e2e-inference-key', is_active: true },
  })).ok()).toBeTruthy()
  for (const width of [1440, 390]) {
    await page.setViewportSize({ width, height: 1100 })
    upstream.usage(0, 200)
    await pageErrors.settle()
    await page.goto('/llm?tab=providers')
    if (width < 1024) {
      await page.addLocatorHandler(page.locator('.q-drawer__backdrop'), async backdrop => {
        await backdrop.click({ position: { x: width - 10, y: 200 } })
      }, { times: 1 })
    }
    await page.locator('.provider-list-panel').getByText('OpenRouter', { exact: true }).click()
    const panel = page.locator('.provider-config-panel')
    const key = panel.getByLabel('Clé de gestion (facultative)', { exact: true })
    const inferenceKey = panel.getByLabel('Jeton / clé API', { exact: true })
    await expect(inferenceKey).toHaveValue('')
    await expect(inferenceKey).toHaveAttribute('type', 'password')
    await expect(inferenceKey).toHaveAttribute('placeholder', '**********')
    await expect(panel.getByText('Jeton / clé API', { exact: true })).toBeVisible()
    await expect(key).toHaveValue('')
    await expect(key).toHaveAttribute('type', 'password')
    await expect(panel.getByText(/^Restants : 6,00\s+\$$/)).toBeVisible()
    await expect(panel.getByRole('progressbar')).toHaveCount(0)
    await expect(panel.getByText(/^Plafond :|^Consommés :|% utilisés$/)).toHaveCount(0)
    await expect(panel.getByRole('link', { name: 'Créer une clé de gestion OpenRouter' }))
      .toHaveAttribute('href', 'https://openrouter.ai/settings/management-keys')
    const saved = page.waitForResponse(response => response.url().endsWith('/api/llm-providers/catalog/openrouter')
      && response.request().method() === 'PUT')
    await key.fill('synthetic-e2e-management-key')
    const response = await saved
    expect(response.ok()).toBeTruthy()
    expect(await response.text()).not.toContain('synthetic-e2e-management-key')
    await expect(panel.getByText(/^Restants : 75,00\s+\$$/)).toBeVisible()
    await expect(panel.getByRole('progressbar')).toHaveCount(0)
    await expect(panel.getByText(/^Plafond :|^Consommés :|% utilisés$/)).toHaveCount(0)
    await expect(panel.getByText(/Consommation et plafond de la clé API configurée/)).toHaveCount(0)
    await page.locator('.provider-list-panel').getByText('DeepSeek', { exact: true }).click()
    await page.locator('.provider-list-panel').getByText('OpenRouter', { exact: true }).click()
    await expect(key).toHaveValue('')
    await expect(panel.getByText(/Une clé de gestion est enregistrée et chiffrée/)).toBeVisible()
    await expect(key).toHaveAttribute('placeholder', '**********')
    await expect(panel.getByText('Clé de gestion (facultative)', { exact: true })).toBeVisible()
    await expect(panel.getByText(/^Restants : 75,00\s+\$$/)).toBeVisible()
    await expect(panel.getByRole('progressbar')).toHaveCount(0)
    await panel.screenshot({ path: testInfo.outputPath(`openrouter-management-${width}.png`) })
    upstream.usage(0, 503)
    const reload = panel.getByRole('button', { name: 'Actualiser les limites' })
    await reload.focus()
    await page.keyboard.press('Enter')
    await expect(panel.getByRole('alert').filter({ hasText: 'Limites indisponibles' })).toBeVisible()
    upstream.usage(0, 200)
    await reload.click()
    await expect(panel.getByText(/^Restants : 75,00\s+\$$/)).toBeVisible()
    await panel.getByRole('button', { name: 'Supprimer la clé de gestion', exact: true }).click()
    await page.getByRole('dialog').getByRole('button', { name: 'Supprimer', exact: true }).click()
    await expect(panel.getByText(/^Restants : 6,00\s+\$$/)).toBeVisible()
    await expect(panel.getByRole('progressbar')).toHaveCount(0)
    await expect(panel.getByText(/Consommation et plafond de la clé API configurée/)).toBeVisible()
    await panel.getByRole('button', { name: 'Supprimer la clé API', exact: true }).click()
    const removal = page.waitForResponse(response => response.url().endsWith('/api/llm-providers/catalog/openrouter')
      && response.request().method() === 'PUT')
    await page.getByRole('dialog').getByRole('button', { name: 'Supprimer', exact: true }).click()
    const removed = await removal
    expect(removed.ok()).toBeTruthy()
    expect((await removed.json()).api_key_configured).toBe(false)
    await expect(panel.getByRole('switch')).not.toBeChecked()
    await expect(panel.getByRole('button', { name: 'Supprimer la clé API', exact: true })).toHaveCount(0)
    await expect(inferenceKey).toHaveValue('')
    // Restore the synthetic inference connection for the next viewport.
    await inferenceKey.fill('synthetic-e2e-inference-key')
    await panel.getByRole('button', { name: 'Enregistrer', exact: true }).click()
    await panel.getByRole('switch').click()
    await expect(panel.getByText(/^Restants : 6,00\s+\$$/)).toBeVisible()
  }
  expect([...failures, ...pageErrors()]).toEqual([])
})

test('ChatGPT additional credits remain distinct from subscription windows', async ({ page, request, upstream }, testInfo) => {
  await page.clock.install()
  const pageErrors = collectPageErrors(page, {
    waitForRequest: outgoing => !new URL(outgoing.url()).pathname.endsWith('/quota'),
  })
  const fixture = await seedAccount()
  const refresh = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
  await pageErrors.settle()
  await page.goto('/user/login')
  await refresh
  await page.locator('input[type=email]').fill(fixture.email)
  await page.locator('input[type=password]').fill(fixture.password)
  const login = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
  await page.locator('button[type=submit]').click()
  const session = await (await login).json()
  const headers = { Authorization: `Bearer ${session.access_token}` }
  await expect(page.locator('.user-menu-wrapper').first()).toBeVisible()
  const owner = await request.get('/api/auth/me', { headers })
  expect(owner.ok()).toBeTruthy()
  // This journey must also run alone: the initial selection otherwise reads
  // the unconfigured OpenRouter catalog before opening ChatGPT.
  expect((await request.put('/api/llm-providers/catalog/openrouter', {
    headers, data: { is_active: false },
  })).ok()).toBeTruthy()
  const configured = await request.put('/api/llm-providers/catalog/openai-chatgpt', {
    headers, data: { is_active: false, subscription_acknowledged: true, user_id: (await owner.json()).id },
  })
  expect(configured.ok(), await configured.text()).toBeTruthy()
  await upstream.connectCodex((await configured.json()).id, (await owner.json()).id)
  const failures = []
  page.on('response', response => {
    if (new URL(response.url()).pathname.startsWith('/api/') && response.status() >= 400
        && !response.url().endsWith('/quota')) failures.push(`${response.status()} ${response.url()}`)
  })
  for (const width of [1440, 390]) {
    await page.setViewportSize({ width, height: 1100 })
    upstream.usage(125.5)
    await pageErrors.settle()
    await page.goto('/llm?tab=providers')
    if (width < 1024) {
      await page.addLocatorHandler(page.locator('.q-drawer__backdrop'), async backdrop => {
        await backdrop.click({ position: { x: width - 10, y: 200 } })
      }, { times: 1 })
    }
    await page.locator('.provider-list-panel').getByText('OpenAI — ChatGPT', { exact: true }).click()
    const panel = page.locator('.provider-config-panel')
    await expect(panel.getByText('37 % utilisés', { exact: true })).toBeVisible()
    await expect(panel.getByText('0 % utilisés', { exact: true })).toBeVisible()
    await expect(panel.getByText('125,5 crédits', { exact: true })).toBeVisible()
    await expect(panel.getByRole('progressbar')).toHaveCount(2)
    await expect(panel.getByText(/^Plafond :|^Consommés :/)).toHaveCount(0)
    await panel.screenshot({ path: testInfo.outputPath(`chatgpt-credits-${width}.png`) })
    upstream.usage(0)
    const reload = panel.getByRole('button', { name: 'Actualiser les limites' })
    await reload.focus()
    await page.keyboard.press('Enter')
    await expect(panel.getByText('0 crédits', { exact: true })).toBeVisible()
    upstream.usage(0, 503)
    await reload.press('Enter')
    await expect(panel.getByRole('alert').filter({ hasText: 'Limites ChatGPT temporairement indisponibles' })).toBeVisible()
    await expect(panel.getByText(/^[0-9,]+ crédits$/)).toHaveCount(0)
    upstream.usage(75)
    await reload.press('Enter')
    await expect(panel.getByText('75 crédits', { exact: true })).toBeVisible()
    await page.locator('.provider-list-panel').getByText('DeepSeek', { exact: true }).click()
    await page.locator('.provider-list-panel').getByText('OpenAI — ChatGPT', { exact: true }).click()
    await expect(panel.getByText('75 crédits', { exact: true })).toBeVisible()
    await expect(panel.getByRole('progressbar')).toHaveCount(2)
    let quotaReads = 0
    const countQuotaReads = outgoing => {
      if (outgoing.url().endsWith('/quota')) quotaReads += 1
    }
    page.on('request', countQuotaReads)
    upstream.usage(50)
    await page.clock.fastForward('05:00')
    await expect(panel.getByText('50 crédits', { exact: true })).toBeVisible()
    expect(quotaReads).toBe(1)
    await page.getByRole('tab', { name: 'Modèles disponibles', exact: true }).click()
    await expect(panel).toBeHidden()
    await page.clock.fastForward('05:00')
    expect(quotaReads).toBe(1)
    await page.getByRole('tab', { name: 'Fournisseurs', exact: true }).click()
    await expect(panel).toBeVisible()
    upstream.usage(25)
    await page.clock.fastForward('05:00')
    await expect(panel.getByText('25 crédits', { exact: true })).toBeVisible()
    expect(quotaReads).toBe(2)
    page.off('request', countQuotaReads)
  }
  expect([...failures, ...pageErrors()]).toEqual([])
})
