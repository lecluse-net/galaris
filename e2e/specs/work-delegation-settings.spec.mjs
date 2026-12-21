import { fixtureClient, seedAccount } from '../account.mjs'
import { test, expect } from '@playwright/test'
import { notificationPrompt } from '../notification-prompt.mjs'
import { collectPageErrors } from '../page-errors.mjs'
import { selectOption } from '../select-option.mjs'

test('Work connection settings separate delegation from management', async ({ page, request }) => {
  const errors = collectPageErrors(page)
  const checked = async response => {
    expect(response.ok(), await response.text()).toBeTruthy()
    return response.json()
  }
  const fixture = await seedAccount()
  const db = fixtureClient()
  await db.connect()
  try {
    await db.query(`INSERT INTO connections(service_id,agent_id,active,singleton_key)
      SELECT id,$1,true,0 FROM services WHERE code='work'`, [fixture.agent_id])
  } finally {
    await db.end()
  }
  await page.addLocatorHandler(notificationPrompt(page), prompt =>
    prompt.getByRole('button', { name: 'Plus tard', exact: true }).click())
  await page.goto('/user/login')
  await page.locator('input[type=email]').fill(fixture.email)
  await page.locator('input[type=password]').fill(fixture.password)
  const login = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
  await page.locator('button[type=submit]').click()
  const session = await checked(await login)
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  const headers = { Authorization: `Bearer ${session.access_token}` }
  const agent = await checked(await request.get(`/api/agents/${fixture.agent_id}`, { headers }))
  const services = await checked(await request.get('/api/services', { headers }))
  const work = services.find(service => service.code === 'work')
  expect(work).toBeTruthy()
  const connections = await checked(await request.get(`/api/connections?service_id=${work.id}&agent_id=${agent.id}`, { headers }))
  expect(connections).toHaveLength(1)

  await page.goto('/services?tab=connections')
  await selectOption(page, page.getByRole('combobox', { name: 'Filtrer par agent', exact: true }), `${agent.first_name} ${agent.last_name}`)
  const open = page.getByRole('row', { name: /\bTravaux\b/ }).getByRole('button', { name: 'Permissions', exact: true })
  await expect(open).toBeVisible()
  await open.click()
  const dialog = page.getByRole('dialog')
  const management = dialog.getByRole('group', { name: `Périmètre de Travaux (services.management_scope)`, exact: true })
  const delegation = dialog.getByRole('group', { name: 'Délégation de travaux', exact: true })
  const agentOnly = delegation.getByRole('button', { name: 'Agent seul', exact: true })
  await expect(management.getByRole('button', { name: 'Valeur par défaut : Personnel', exact: true })).toHaveAttribute('aria-pressed', 'true')
  await expect(delegation.getByRole('button', { name: 'Valeur par défaut : Équipe', exact: true })).toHaveAttribute('aria-pressed', 'true')
  await agentOnly.click()
  await expect(agentOnly).toHaveAttribute('aria-pressed', 'true')
  await dialog.getByRole('button', { name: 'Fermer', exact: true }).click()
  await open.click()
  await expect(agentOnly).toHaveAttribute('aria-pressed', 'true')
  const catalogue = await checked(await request.get(`/api/services/agents/${agent.id}/permissions?connection_id=${connections[0].id}`, { headers }))
  expect(catalogue.connections[0].management_scope).toMatchObject({ configured: null, value: 'personal' })
  expect(catalogue.connections[0].work_delegation_scope.configured).toBe('personal')
  expect(catalogue.capabilities.find(capability => capability.name === 'work_run')).toMatchObject({
    connection_state: 'default', default_state: 'enabled', effective_state: 'enabled',
  })
  expect(errors()).toEqual([])
})
