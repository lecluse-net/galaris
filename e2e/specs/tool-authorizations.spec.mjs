import { seedAccount } from '../account.mjs'
import { notificationPrompt } from '../notification-prompt.mjs'
import { randomUUID } from 'node:crypto'
import { test, expect } from '@playwright/test'
import { collectPageErrors } from '../page-errors.mjs'
import { selectOption } from '../select-option.mjs'

for (const width of [390, 1440]) {
  test(`human approval protects the exact action and survives reopening at ${width}px`, async ({ page, request }) => {
    test.setTimeout(90_000)
    await page.setViewportSize({ width, height: 900 })
    const errors = collectPageErrors(page)
    await page.addLocatorHandler(notificationPrompt(page), async prompt => {
      await prompt.getByRole('button', { name: 'Plus tard', exact: true }).click()
    })
    const fixture = await seedAccount()
    const refresh = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
    await page.goto('/user/login')
    await refresh
    await page.locator('input[type=email]').fill(fixture.email)
    await page.locator('input[type=password]').fill(fixture.password)
    const login = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
    await page.locator('button[type=submit]').click()
    const session = await (await login).json()
    const headers = { Authorization: `Bearer ${session.access_token}` }
    const prefix = `/api/__test/agent-admin/${fixture.agent_id}`
    const setup = await (await request.post(`${prefix}/setup`)).json()
    const targetResponse = await request.post('/api/agents', {
      headers: { ...headers, 'X-Editorial-Profile-Version': '1' },
      data: { user_id: setup.user_id, title_id: setup.title_id, code: `approval-target-${fixture.agent_id}`,
        first_name: 'Synthetic', last_name: `Approval target ${fixture.agent_id}` },
    })
    expect(targetResponse.ok(), await targetResponse.text()).toBeTruthy()
    const target = await targetResponse.json()
    const operator = await (await request.get(`/api/agents/${fixture.agent_id}`, { headers })).json()
    const setMode = state => request.put(`/api/connections/${setup.connection_id}/functions/agent_update`, { headers, data: { state } })
    expect((await setMode('ask')).ok()).toBeTruthy()
    const read = async () => (await request.get(`/api/agents/${target.id}`, { headers })).json()
    const original = await read()
    const invoke = async (operation, title, continuation) => {
      const query = new URLSearchParams({ operation_id: operation })
      if (continuation) query.set('continuation', continuation)
      const response = await request.post(`${prefix}/call/agent_update?${query}`, {
        data: { agent_id: target.id, changes: { job_title: title } },
      })
      expect(response.ok(), await response.text()).toBeTruthy()
      return response.json()
    }
    for (const allowed of [false, true]) {
      const operation = randomUUID()
      const title = `Synthetic ${allowed ? 'approved' : 'denied'} ${fixture.agent_id}`
      const pending = await invoke(operation, title)
      const control = pending.meta['galaris.authorization/v1']
      expect(control.disposition).toBe('authorization_required')
      expect((await read()).job_title).toBe(original.job_title)
      const path = `/connection/permissions?request=${control.request_id}`
      await errors.settle()
      await page.goto(path)
      await expect(page.getByRole('dialog')).toContainText(title)
      await page.getByRole('dialog').getByRole('button', { name: 'Annuler', exact: true }).first().click()
      await expect(page.getByRole('dialog')).toHaveCount(0)
      await errors.settle()
      await page.goto('/agent')
      await expect(page.getByRole('heading', { name: 'Agents', exact: true })).toBeVisible()
      await errors.settle()
      await page.goto(path)
      const dialog = page.getByRole('dialog')
      const choice = dialog.getByRole('button', { name: allowed ? 'Autoriser cette action' : 'Refuser cette action', exact: true })
      const answer = page.waitForResponse(response => response.url().endsWith(`/action-authorizations/${control.request_id}/answer`))
      await choice.focus()
      await page.keyboard.press('Enter')
      expect((await answer).ok()).toBeTruthy()
      await expect(choice).toHaveAttribute('aria-pressed', 'true')
      await expect(choice).toBeDisabled()
      const continued = await invoke(operation, title, control.continuation)
      expect(continued.is_error).toBe(!allowed)
      expect((await read()).job_title).toBe(allowed ? title : original.job_title)
      const replay = await invoke(operation, title, control.continuation)
      expect(replay.is_error).toBe(true)
      expect(replay.meta['galaris.authorization/v1'].status).toBe(allowed ? 'completed' : 'denied')
    }
    const permanentRequest = await invoke(randomUUID(), 'Synthetic permanent denial')
    const permanentControl = permanentRequest.meta['galaris.authorization/v1']
    expect(permanentControl.disposition).toBe('authorization_required')
    await errors.settle()
    await page.goto(`/connection/permissions?request=${permanentControl.request_id}`)
    const denyAlways = page.getByRole('dialog').getByRole('button', { name: 'Toujours interdire cette fonction', exact: true })
    await denyAlways.focus()
    await page.keyboard.press('Enter')
    await expect(denyAlways).toBeDisabled()
    await expect(denyAlways).toHaveAttribute('aria-pressed', 'true')
    await page.getByRole('dialog').getByRole('button', { name: 'Annuler', exact: true }).first().click()
    await expect(page.getByRole('dialog')).toHaveCount(0)
    if (width < 1024 && await page.locator('.q-drawer__backdrop').isVisible()) {
      await page.locator('.q-drawer__backdrop').click({ position: { x: width - 10, y: 200 } })
    }
    if (width >= 1024) {
      await page.getByRole('complementary', { name: 'Service', exact: true }).getByRole('button', { name: 'AgentAdmin', exact: true }).click()
      const scope = page.getByRole('group', { name: 'Périmètre de AgentAdmin (services.management_scope)', exact: true })
      await expect(scope.getByRole('button', { name: "Gestion pour l'agent uniquement", exact: true })).toHaveCount(0)
      await scope.getByRole('button', { name: 'Gestion de niveau équipe', exact: true }).click()
      await expect(scope.getByRole('button', { name: 'Gestion de niveau équipe', exact: true })).toHaveAttribute('aria-pressed', 'true')
      const saved = await request.get(`/api/connections/${setup.connection_id}/params`, { headers })
      expect((await saved.json()).params['services.management_scope']).toBe('team')
      await scope.getByRole('button', { name: 'Gestion globale sans restriction', exact: true }).click()
      await expect(scope.getByRole('button', { name: 'Gestion globale sans restriction', exact: true })).toHaveAttribute('aria-pressed', 'true')
    }
    expect((await invoke(randomUUID(), 'Blocked synthetic mutation')).is_error).toBe(true)
    expect((await read()).job_title).toBe(`Synthetic approved ${fixture.agent_id}`)
    const functionPanel = page.getByRole('region', { name: 'Fonctions et prompts des services', exact: true })
    await functionPanel.getByRole('complementary', { name: 'Service', exact: true }).getByRole('button', { name: 'AgentAdmin', exact: true }).click()
    await expect(functionPanel.getByText('browser_open', { exact: true })).toHaveCount(0)
    const decision = width < 1024 ? functionPanel.getByRole('article', { name: 'agent_update', exact: true }) : functionPanel.locator('tr').filter({ hasText: 'agent_update' })
    await expect(decision).toContainText('Interdits')
    await decision.getByRole('button', { name: 'Sur demande', exact: true }).click()
    await expect(decision).toContainText('Sur demande')
    const waiting = await invoke(randomUUID(), 'Human approval required')
    expect(waiting.meta['galaris.authorization/v1'].disposition).toBe('authorization_required')
    expect((await read()).job_title).toBe(`Synthetic approved ${fixture.agent_id}`)

    // Configure function policies through the real UI/API/DB while one response
    // is delayed. Each click remains usable and its effects persist in order.
    // Put the target beyond the initially rendered virtual options even when
    // this spec runs alone, rather than relying on earlier tests' agents.
    for (let index = 0; index < 45; index++) {
      const created = await request.post('/api/agents', {
        headers: { ...headers, 'X-Editorial-Profile-Version': '1' },
        data: {
          user_id: setup.user_id, title_id: setup.title_id,
          code: `authorization-option-${fixture.agent_id}-${index}`,
          first_name: 'Synthetic', last_name: `Option ${fixture.agent_id} ${index}`,
        },
      })
      expect(created.ok(), await created.text()).toBeTruthy()
    }
    await errors.settle()
    await page.goto('/services')
    if (width < 1024) {
      await page.addLocatorHandler(page.locator('.q-drawer__backdrop'), async backdrop => {
        await backdrop.click({ position: { x: width - 10, y: 200 } })
      }, { times: 1 })
    }
    await page.getByRole('tab', { name: 'Autorisations', exact: true }).click()
    await selectOption(page, page.getByRole('combobox', { name: 'Filtrer par agent', exact: true }), `${operator.first_name} ${operator.last_name}`)
    await selectOption(page, page.getByRole('combobox', { name: 'Filtrer par service', exact: true }), 'AgentAdmin')
    await page.getByRole('textbox', { name: 'Rechercher une fonction', exact: true }).fill('agent_update')
    const global = page.getByRole('group', { name: 'Global (tous): agent_update', exact: true })
    const local = page.getByRole('group', { name: 'Cette connexion: agent_update', exact: true })
    const writes = []
    let releaseFirst, reportPersisted
    const firstResponse = new Promise(resolve => { releaseFirst = resolve })
    const persisted = new Promise(resolve => { reportPersisted = resolve })
    await page.route(`**/api/connections/${setup.connection_id}/capabilities`, async route => {
      writes.push(route.request().postDataJSON())
      const response = await route.fetch()
      expect(response.ok(), await response.text()).toBeTruthy()
      if (writes.length === 1) {
        reportPersisted()
        await firstResponse
      }
      await route.fulfill({ response })
    })
    try {
      await global.getByRole('button', { name: 'Désactivé', exact: true }).click()
      await persisted
      expect((await invoke(randomUUID(), 'Globally blocked synthetic mutation')).is_error).toBe(true)
      for (const state of ['Sur demande', 'Désactivé', 'Activé']) {
        await local.getByRole('button', { name: state, exact: true }).click()
        await expect(local.getByRole('button', { name: state, exact: true })).toHaveAttribute('aria-pressed', 'true')
      }
      expect(writes).toHaveLength(1)
      releaseFirst()
      await expect(local).toHaveAttribute('aria-busy', 'false')
      expect(writes.map(write => write.state)).toEqual(['disabled', 'ask', 'disabled', 'enabled'])
      const functions = await (await request.get(`/api/connections/${setup.connection_id}/functions`, { headers })).json()
      expect(functions.functions.find(item => item.name === 'agent_update')).toMatchObject({
        connection_state: 'enabled', global_state: 'disabled', effective_state: 'enabled',
      })
      expect((await invoke(randomUUID(), 'UI allowed synthetic mutation')).is_error).toBe(false)
      await page.getByRole('tab', { name: 'Services', exact: true }).click()
      await page.getByRole('tab', { name: 'Autorisations', exact: true }).click()
      await expect(local.getByRole('button', { name: 'Activé', exact: true })).toHaveAttribute('aria-pressed', 'true')
    } finally { releaseFirst() }
    expect(errors()).toEqual([])
  })
}
