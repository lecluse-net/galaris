import { seedAccount } from '../account.mjs'
import { openCustomService, addServiceProtocol } from '../services.mjs'
import { test, expect } from '@playwright/test'
import { collectPageErrors } from '../page-errors.mjs'
import { selectOption } from '../select-option.mjs'

test('REST Service configuration persists with connection credentials kept write-only', async ({ page, request }, testInfo) => {
  const pageErrors = collectPageErrors(page)
  const fixture = await seedAccount()
  const refresh = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
  await page.goto('/user/login')
  await refresh
  await page.locator('input[type=email]').fill(fixture.email)
  await page.locator('input[type=password]').fill(fixture.password)
  const login = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
  await page.locator('button[type=submit]').click()
  const session = await (await login).json()
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  const headers = { Authorization: `Bearer ${session.access_token}` }
  const failures = []
  page.on('response', response => {
    if (new URL(response.url()).pathname.startsWith('/api/') && response.status() >= 400) {
      failures.push(`${response.status()} ${new URL(response.url()).pathname}`)
    }
  })
  await pageErrors.settle()
  await page.goto('/services')
  await openCustomService(page)
  const editor = page.getByRole('dialog')
  const code = `synthetic_rest_${fixture.agent_id}`
  const toolLabel = `Synthetic REST service ${fixture.agent_id}`
  await editor.getByLabel('Nom technique *', { exact: true }).fill(code)
  await editor.getByLabel('Libellé *', { exact: true }).fill(toolLabel)
  await expect(editor.getByRole('button', { name: 'Créer', exact: true })).toBeDisabled()

  await addServiceProtocol(page, 'REST')
  await expect(editor.getByRole('button', { name: 'Créer', exact: true })).toBeEnabled()
  const authentication = editor.getByRole('combobox', { name: 'Authentification API', exact: true })
  await expect(authentication).toHaveValue('Aucune authentification')
  await expect(editor.getByLabel('Paramètre secret du token API', { exact: true })).toHaveCount(0)
  await expect(editor.getByRole('group', { name: /^Paramètre / })).toHaveCount(0)
  await expect(editor.getByLabel('Adresse de base de l’API', { exact: true })).toHaveValue('')
  await editor.getByLabel('Adresse de base de l’API', { exact: true }).fill('https://api.example.test/v1')
  await selectOption(page, authentication, 'Token Bearer')
  await editor.getByLabel('Paramètre secret du token API', { exact: true }).press('ArrowDown')
  await page.getByRole('option', { name: 'Nouveau paramètre…', exact: true }).click()
  await expect(editor.getByText('token', { exact: true })).toBeVisible()
  await editor.getByRole('group', { name: 'Paramètre token', exact: true }).getByRole('button', { name: 'Supprimer', exact: true }).click()
  const parameterConfirmation = page.getByRole('dialog').filter({ hasText: 'Supprimer le paramètre' })
  await expect(parameterConfirmation).toContainText('API REST')
  await parameterConfirmation.getByRole('button', { name: 'Annuler', exact: true }).click()
  await expect(parameterConfirmation).toHaveCount(0)
  await expect(editor.getByText('token', { exact: true })).toBeVisible()
  const create = page.waitForResponse(response => response.url().endsWith('/api/services') && response.request().method() === 'POST')
  await editor.getByRole('button', { name: 'Créer', exact: true }).click()
  const createdResponse = await create
  expect(createdResponse.ok(), await createdResponse.text()).toBe(true)
  const tool = await createdResponse.json()
  await expect(editor).toHaveCount(0)
  await expect(page.getByRole('article', { name: toolLabel, exact: true })).toBeVisible()
  expect(tool.has_api).toBe(true)
  expect(tool.rest_config.base_url).toBe('https://api.example.test/v1')
  expect(tool.rest_config.auth.param).toBe('token')
  expect(Object.keys(tool.connection_schema.params)).toEqual(['token'])
  expect(tool.connection_schema.params.token.type).toBe('password')
  // Older definitions include Basic defaults even when Bearer is selected.
  const legacy = await request.put(`/api/services/${tool.id}`, { headers, data: {
    rest_config: { ...tool.rest_config, auth: { type: 'bearer', param: 'token' } },
  } })
  expect(legacy.ok(), await legacy.text()).toBe(true)
  expect(Object.keys((await legacy.json()).connection_schema.params)).toEqual(['token'])
  const token = 'synthetic-rest-connection-token'
  const agent = await (await request.get(`/api/agents/${fixture.agent_id}`, { headers })).json()
  await page.getByRole('tab', { name: 'Connexions', exact: true }).click()
  await page.getByRole('button', { name: 'Nouvelle Connexion', exact: true }).click()
  const connectionEditor = page.getByRole('dialog')
  await selectOption(page, connectionEditor.getByRole('combobox', { name: 'Agent', exact: true }), `${agent.first_name} ${agent.last_name}`)
  const toolSelect = connectionEditor.getByRole('combobox', { name: 'Service', exact: true })
  async function chooseGroupedTool(field, screenshot) {
    await expect(field).toBeEnabled()
    await field.press('ArrowDown')
    const popup = page.getByRole('listbox')
    await expect(popup).toHaveCount(1)
    await expect(popup.locator('[role="presentation"]').filter({ hasText: /^Galaris$/ })).toBeVisible()
    const customGroup = popup.locator('[role="presentation"]').filter({ hasText: /^Personnalisé$/ })
    await page.mouse.move(0, 0)
    // Group headers can be outside the currently rendered virtual slice.
    await expect.poll(async () => {
      if (await customGroup.isVisible()) return true
      await field.press('PageDown')
      return customGroup.isVisible()
    }, { intervals: [50] }).toBe(true)
    await page.screenshot({ path: testInfo.outputPath(screenshot), animations: 'disabled' })
    await selectOption(page, field, toolLabel)
  }
  await chooseGroupedTool(toolSelect, 'grouped-connection-tools.png')
  await expect(connectionEditor.locator('input[type="password"]')).toHaveCount(1)
  await connectionEditor.getByLabel('Paramètre secret du token API *', { exact: true }).fill(token)
  const connectionCreated = page.waitForResponse(response => response.url().endsWith('/api/connections') && response.request().method() === 'POST')
  await connectionEditor.getByRole('button', { name: 'Créer', exact: true }).click()
  const connectionResponse = await connectionCreated
  expect(connectionResponse.ok(), await connectionResponse.text()).toBe(true)
  const connection = await connectionResponse.json()
  await expect(connectionEditor).toHaveCount(0)
  const globals = await request.put(`/api/services/${tool.id}/global-params`, { headers, data: { params: {
    token: { value: token },
  } } })
  expect(globals.ok(), await globals.text()).toBe(true)
  expect(await globals.text()).not.toContain(token)
  const projection = await request.get(`/api/connections/${connection.id}/params`, { headers })
  expect(projection.ok(), await projection.text()).toBe(true)
  expect(await projection.text()).not.toContain(token)
  const exported = await request.get(`/api/services/${tool.id}/export`, { headers })
  expect(await exported.text()).not.toContain(token)
  for (const tab of ['connections', 'authorizations']) {
    await pageErrors.settle()
    const optionsLoaded = page.waitForResponse(response => new URL(response.url()).pathname === (tab === 'connections'
      ? '/api/connections/service-options' : '/api/connections/permission-options'))
    await page.goto(`/tools?tab=${tab}`)
    expect((await optionsLoaded).ok()).toBe(true)
    await pageErrors.settle()
    const filter = page.getByRole('combobox', { name: 'Filtrer par service', exact: true })
    await chooseGroupedTool(filter, `${tab}-tool-groups.png`)
    await expect(page.getByRole('option', { name: toolLabel, exact: true })).toHaveCount(0)
    if (tab === 'connections') {
      await expect(page.getByRole('row').filter({ hasText: toolLabel })).toContainText('Personnalisé')
    } else {
      await expect(page.getByRole('status').filter({ hasText: 'Personnalisé' })).toBeVisible()
    }
  }
  await pageErrors.settle()
  await page.goto('/services')
  // Services share one catalogue of cards.
  const row = page.getByRole('article', { name: toolLabel, exact: true })
  await row.getByRole('button', { name: "Modifier le service", exact: true }).click()
  await editor.getByRole('tab', { name: 'REST', exact: true }).click()
  await expect(editor.getByLabel('Adresse de base de l’API', { exact: true })).toHaveValue('https://api.example.test/v1')
  await expect(editor.getByText('token', { exact: true })).toBeVisible()
  await editor.getByRole('button', { name: 'Supprimer le protocole', exact: true }).click()
  await page.getByRole('dialog').filter({ hasText: 'Supprimer le protocole REST de ce service' }).getByRole('button', { name: 'Supprimer', exact: true }).click()
  const save = page.waitForResponse(response => response.url().endsWith(`/api/services/${tool.id}`) && response.request().method() === 'PUT')
  await editor.getByRole('button', { name: 'Enregistrer', exact: true }).click()
  const updated = await save
  expect(updated.ok(), await updated.text()).toBe(true)
  expect((await updated.json()).rest_config).toBeNull()
  await expect(editor).toHaveCount(0)
  // Prime the kept-alive Connections view before deleting the shared Service.
  await page.getByRole('tab', { name: 'Connexions', exact: true }).click()
  await expect(row).toBeHidden()
  await expect(page.getByRole('row').filter({ hasText: toolLabel })).toBeVisible()
  await page.getByRole('tab', { name: 'Services', exact: true }).click()
  // Services share one catalogue of cards.
  await row.getByRole('button', { name: 'Supprimer', exact: true }).click()
  const deletion = page.getByRole('dialog')
  await expect(deletion).toContainText('Connexions des agents : 1')
  await expect(deletion).toContainText('Paramètres locaux et partagés')
  await deletion.getByRole('button', { name: 'Annuler', exact: true }).click()
  await expect(deletion).toHaveCount(0)
  await expect(row).toBeVisible()
  await row.getByRole('button', { name: 'Supprimer', exact: true }).click()
  await expect(deletion).toContainText('Connexions des agents : 1')
  await page.screenshot({ path: testInfo.outputPath('tool-deletion-impact.png'), animations: 'disabled' })
  const removal = page.waitForResponse(response => response.request().method() === 'DELETE' && new URL(response.url()).pathname === `/api/services/${tool.id}`)
  await deletion.getByRole('button', { name: 'Supprimer', exact: true }).click()
  expect((await removal).status()).toBe(204)
  await expect(deletion).toHaveCount(0)
  await expect(row).toHaveCount(0)
  const remaining = await request.get(`/api/connections?service_id=${tool.id}`, { headers })
  expect(await remaining.json()).toEqual([])
  await page.getByRole('tab', { name: 'Connexions', exact: true }).click()
  await expect(page.getByRole('row').filter({ hasText: toolLabel })).toHaveCount(0)
  expect(failures).toEqual([])
  expect(pageErrors()).toEqual([])
})
