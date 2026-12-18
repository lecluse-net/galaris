import { once } from 'node:events'
import { createServer } from 'node:http'
import { test, expect } from '@playwright/test'
import { seedAccount } from '../account.mjs'
import { collectPageErrors } from '../page-errors.mjs'

test('a remote decision model without a catalog can be added, tested and used by a profile', async ({ page, request }, testInfo) => {
  test.setTimeout(120_000)
  const account = await seedAccount()
  const providerName = `Synthetic remote ${account.agent_id}`
  const model = `synthetic-choice-${account.agent_id}`
  const errors = collectPageErrors(page)
  const calls = []
  const server = createServer(async (req, res) => {
    res.setHeader('content-type', 'application/json')
    if (req.method !== 'POST' || req.url !== '/remote/v1/systemone') {
      res.writeHead(404)
      return res.end('{}')
    }
    let data = ''
    for await (const chunk of req) data += chunk
    const body = JSON.parse(data)
    calls.push({ body, authenticated: Boolean(req.headers.authorization) })
    const answers = Object.fromEntries(Object.entries(body.questions).map(([name, question]) =>
      [name, { type: 'choice', choice: Object.keys(question.criteria)[0] }]))
    res.end(JSON.stringify({ model, answers, usage: { input_tokens: 7, output_tokens: 1 } }))
  })
  // Each browser uses a separate endpoint on the isolated UI network interface.
  server.listen(0, '0.0.0.0')
  await once(server, 'listening')
  try {
    const refresh = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
    await page.goto('/user/login')
    await refresh
    await page.locator('input[type=email]').fill(account.email)
    await page.locator('input[type=password]').fill(account.password)
    const login = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
    await page.locator('button[type=submit]').click()
    const session = await (await login).json()
    const headers = { Authorization: `Bearer ${session.access_token}` }
    await expect(page.locator('.user-menu-wrapper').first()).toBeVisible()
    const created = await request.post('/api/llm-profiles', { headers, data: { label: `Synthetic choices ${account.agent_id}` } })
    expect(created.ok()).toBeTruthy()
    const profile = await created.json()
    const { profiles } = await (await request.get('/api/llm-profiles', { headers })).json()
    const survey = profiles.find(row => row.code === 'synthetic-survey')
    const existing = {
      text_low_llm_id: survey.text_low_llm_id,
      text_standard_llm_id: survey.text_standard_llm_id,
      decision_fallback_policy: 'disabled',
    }
    const configured = await request.put(`/api/llm-profiles/${profile.id}`, { headers, data: existing })
    expect(configured.ok()).toBeTruthy()

    await page.getByRole('complementary').getByRole('link', { name: 'Fournisseurs & modèles' }).click()
    const add = page.getByRole('button', { name: 'Nouveau fournisseur personnalisé' })
    await add.click()
    const dialog = page.getByRole('dialog')
    const decision = dialog.getByText('Décisionnel', { exact: true })
    await decision.click()
    await dialog.getByLabel(/Nom du fournisseur/).fill(providerName)
    await dialog.getByLabel(/URL de l.API/).fill(`http://agent-ui:${server.address().port}/remote`)
    for (const width of [390, 1440]) {
      await page.setViewportSize({ width, height: 1000 })
      await expect(decision).toBeVisible()
      await page.screenshot({ path: testInfo.outputPath(`provider-${width}.png`), animations: 'disabled' })
    }
    await dialog.getByRole('button', { name: 'Créer', exact: true }).click()
    await expect(dialog).toHaveCount(0)
    const testButton = page.getByRole('button', { name: 'Tester la décision' })
    await expect(testButton).toBeVisible()
    const manual = page.getByLabel('Identifiant absent de la liste')
    await manual.fill(model)
    await manual.press('Enter')
    await expect(dialog).toContainText(providerName)
    await dialog.getByRole('button', { name: 'Enregistrer', exact: true }).click()
    await expect(dialog).toHaveCount(0)
    await page.getByRole('tab', { name: 'Fournisseurs', exact: true }).click()
    await page.getByText(providerName, { exact: true }).first().click()
    await expect(testButton).toBeVisible()
    expect(calls).toHaveLength(0)
    await testButton.click()
    await expect(page.getByText(`Décision valide reçue de ${model}.`).first()).toBeVisible()
    expect(calls).toHaveLength(1)
    expect(calls[0].authenticated).toBe(false)
    expect(calls[0].body.model).toBe(model)

    await page.getByRole('tab', { name: 'Modèles utilisés' }).click()
    const profilePicker = page.getByRole('combobox', { name: 'Profil affiché' })
    await profilePicker.press('ArrowDown')
    await page.getByRole('option', { name: profile.label }).click()
    await expect(page.locator('.usage-profile-select')).toContainText(profile.code)
    const picker = page.getByRole('combobox', { name: /Modèle de décision/ })
    await picker.press('ArrowDown')
    const saved = page.waitForResponse(r => r.url().endsWith(`/api/llm-profiles/${profile.id}`) && r.request().method() === 'PUT')
    await page.getByRole('option', { name: model }).click()
    const updated = await saved
    expect(updated.ok()).toBeTruthy()
    expect(await updated.json()).toMatchObject({ ...existing, decision_llm_id: expect.any(Number) })
    const result = await request.post('/api/profile/decisions', { headers, data: {
      model: `${profile.code}/decision/default`, prompt: 'Choose a route.',
      questions: { route: { instructions: 'Pick one.', criteria: { go: 'Proceed', wait: 'Wait' } } },
    } })
    expect(await result.json()).toMatchObject({ source: 'specialized', answers: { route: { choice: 'go' } } })
    expect(calls).toHaveLength(2)
    expect(calls[1].body).toMatchObject({ model, questions: { route: { type: 'choice' } } })
    await errors.settle()
    expect(errors()).toEqual([])
  } finally {
    server.closeAllConnections()
    server.close()
  }
})
