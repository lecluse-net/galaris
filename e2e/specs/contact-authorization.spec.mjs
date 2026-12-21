import { fixtureClient, seedAccount } from '../account.mjs'
import { test, expect } from '@playwright/test'
import { collectPageErrors } from '../page-errors.mjs'
import { notificationPrompt } from '../notification-prompt.mjs'
import { withSidebarDismissal } from '../sidebar.mjs'

for (const [provider, service] of [['Telegram', 'telegram'], ['Matrix', 'matrix']]) {
test(`${provider} setup creates the actual Service and preserves its configuration on reopening`, async ({ page, request }, testInfo) => {
  const errors = collectPageErrors(page)
  const fixture = await seedAccount()
  const matrixHomeserver = `https://matrix-${fixture.agent_id}.example.test`
  const refreshed = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
  await page.goto('/user/login')
  await refreshed
  await page.locator('input[type=email]').fill(fixture.email)
  await page.locator('input[type=password]').fill(fixture.password)
  const authenticated = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
  await page.locator('button[type=submit]').click()
  const session = await (await authenticated).json()
  const headers = { Authorization: `Bearer ${session.access_token}` }
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  await errors.settle()
  await page.goto('/params/messaging')
  await page.getByRole('tab', { name: provider, exact: true }).click()
  if (service === 'matrix') {
    const homeserver = page.getByRole('textbox', { name: 'URL du homeserver Matrix', exact: true })
    const saved = page.waitForResponse(response => response.url().endsWith('/api/params/MESSENGER_MATRIX_HOMESERVER') && response.request().method() === 'PUT')
    await homeserver.fill(matrixHomeserver)
    await homeserver.press('Tab')
    const savedResult = await saved
    expect(savedResult.ok(), await savedResult.text()).toBeTruthy()
  }
  const inactive = page.getByRole('switch', { name: 'Inactive', exact: true })
  if (await inactive.isVisible()) await inactive.click()
  await expect(page.getByRole('switch', { name: 'Active', exact: true })).toBeChecked()
  const guide = page.getByRole('region', { name: 'Guide de configuration', exact: true })
  const created = page.waitForResponse(response => response.url().endsWith('/api/services') && response.request().method() === 'POST')
  await page.getByRole('button', { name: `Créer le service ${provider}`, exact: true }).click()
  const result = await created
  expect(result.ok(), await result.text()).toBeTruthy()
  const tool = await result.json()
  expect(tool).toMatchObject({ code: service, label: provider,
    messenger_config: { service, settings: service === 'matrix' ? { homeserver: matrixHomeserver } : {}, param_map: { token: 'token' } },
    connection_schema: { params: { token: { type: 'password', required: service === 'telegram', default: '' } } } })
  if (service === 'matrix') expect(tool).toMatchObject({
    messenger_config: { param_map: { user_id: 'user_id', token: 'token', password: 'password' } },
    connection_schema: { params: {
      user_id: { type: 'string', required: true, default: '' },
      password: { type: 'password', required: false, default: '' },
    } },
  })
  await expect(guide.getByRole('link', { name: 'Ouvrir les services et connexions', exact: true })).toBeVisible()
  // This agent has Chat, but no connection to this provider: no transport is tested.
  const reception = page.waitForResponse(response => response.url().endsWith(`/api/messenger/configuration/test?provider=${service}`))
  await page.getByRole('button', { name: 'Tester la réception', exact: true }).click()
  const receptionResult = await reception
  expect(receptionResult.ok(), await receptionResult.text()).toBeTruthy()
  expect(await receptionResult.json()).toEqual({ provider: service, ok: false, connections: [] })
  await expect(page.getByText('Aucun test lancé', { exact: true })).toBeVisible()
  if (service === 'matrix') {
    // The API error contract is exercised here in the assembled page; the real
    // bridge and its filtered homeserver request are covered by backend tests.
    const detail = 'Les salons Matrix chiffrés ne sont pas pris en charge par Galaris (détectés : 1). Leurs messages ne peuvent pas être déchiffrés et ne créent aucun round. Utilisez un salon non chiffré.'
    await page.route('**/api/messenger/configuration/test?provider=matrix', route => route.fulfill({ json: {
      provider: service, ok: false, connections: [{ connection_id: 91, agent_id: fixture.agent_id, provider: service,
        ok: false, receiving: true, last_received_at: null, detail }],
    } }))
    await page.getByRole('button', { name: 'Tester la réception', exact: true }).click()
    await expect(page.getByRole('alert').filter({ hasText: detail })).toBeVisible()
    await page.screenshot({ path: testInfo.outputPath('matrix-encryption-error-desktop.png'), fullPage: true, animations: 'disabled' })
    await page.unroute('**/api/messenger/configuration/test?provider=matrix')
  }
  await page.screenshot({ path: testInfo.outputPath(`${service}-setup-desktop.png`), fullPage: true, animations: 'disabled' })
  await page.setViewportSize({ width: 390, height: 1000 })
  await page.reload()
  // Authentication restores the shell asynchronously after a full reload.
  await expect(page.getByRole('tab', { name: provider, exact: true })).toBeVisible()
  const checked = page.waitForResponse(response => response.url().endsWith('/api/services') && response.request().method() === 'GET')
  await withSidebarDismissal(page, () => page.getByRole('tab', { name: provider, exact: true }).click())
  await expect(guide.getByRole('link', { name: 'Ouvrir les services et connexions', exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: `Créer le service ${provider}`, exact: true })).toHaveCount(0)
  const checkedResponse = await checked
  expect(checkedResponse.ok(), await checkedResponse.text()).toBeTruthy()
  const stored = await checkedResponse.json()
  expect(stored.filter(candidate => candidate.messenger_config?.service === service)).toHaveLength(1)
  await page.screenshot({ path: testInfo.outputPath(`${service}-setup-mobile.png`), fullPage: true, animations: 'disabled' })
  await guide.getByRole('link', { name: 'Configurer les comptes des agents', exact: true }).click()
  await expect(page).toHaveURL(/\/services\?tab=connections$/)
  await expect(page.getByRole('tab', { name: 'Connexions', exact: true })).toHaveAttribute('aria-selected', 'true')
  await errors.settle()
  expect(errors()).toEqual([])
  const removed = await request.delete(`/api/services/${tool.id}`, { headers })
  expect(removed.status(), await removed.text()).toBe(204)
})
}

// Resume a journaled OneBot receipt after its transport has disconnected.
// The server must create the paused round and the manager's actionable request.
async function seedContact(use) {
  const fixture = await seedAccount()
  const db = fixtureClient()
  await db.connect()
  try {
    await db.query('BEGIN')
    const one = async (sql, args = []) => {
      const { rows } = await db.query(sql, args)
      expect(rows).toHaveLength(1)
      return rows[0]
    }
    const channels = await one(`SELECT value FROM params WHERE name='MESSENGER_ENABLED_CHANNELS'
        AND current_database()='rust_test' AND current_user='rust_test' FOR UPDATE`)
    const enabled = new Set([...(JSON.parse(channels.value || '[]') ?? []), 'internal', 'one_bot'])
    await db.query(`UPDATE params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'`,
      [JSON.stringify([...enabled])])
    const service = await one(`INSERT INTO services(code,label,description,connection_schema,messenger_config)
      VALUES ($1,$2,'','{"params":{}}','{"service":"one_bot"}') RETURNING id`,
      [`contact-${fixture.agent_id}`, `Synthetic contact ${fixture.agent_id}`])
    const connection = await one(`INSERT INTO connections(agent_id,service_id,active)
      VALUES ($1,$2,true) RETURNING id`, [fixture.agent_id, service.id])
    const sender = await one(`INSERT INTO messenger_users(id,service_id,external_id,display_name,is_ai)
      VALUES (gen_random_uuid(),$1,'424200','Synthetic sender',false) RETURNING id`, [service.id])
    const bot = await one(`INSERT INTO messenger_users(id,service_id,external_id,display_name,is_ai,agent_id)
      VALUES (gen_random_uuid(),$1,'507','Synthetic bot',true,$2) RETURNING id`, [service.id, fixture.agent_id])
    const room = await one(`INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
      VALUES (gen_random_uuid(),$1,'direct:424200','Synthetic room','direct','text') RETURNING id`, [connection.id])
    await db.query(`INSERT INTO messenger_room_users(room_id,user_id,role)
      VALUES ($1,$2,'owner'),($1,$3,'member')`, [room.id, sender.id, bot.id])
    await db.query(`INSERT INTO messenger_messages(id,connection_id,service_id,platform,remote_message_id,
      direction,messenger_room_id,messenger_user_id,sender_messenger_user_id,room_id,user_id,text,status,metadata)
      VALUES (gen_random_uuid(),$1,$2,'one_bot','101','inbound',$3,$4,$4,'direct:424200','424200',
      'Synthetic external message awaiting manager consent','received',
      '{"rust_external_observation":true,"awaiting_one_bot_receipt":true,"recipient_id":"507",
        "sender_profile":{"username":"synthetic_external_person"}}')`, [connection.id, service.id, room.id, sender.id])
    await db.query(`SELECT pg_notify('galaris_realtime','{"name":"chat.wake","room":null,"data":null}')`)
    await db.query('COMMIT')
    try {
      await expect.poll(async () => (await db.query(`SELECT status FROM conversation_rounds WHERE room_id=$1`,
        [room.id])).rows).toEqual([{ status: 'PAUSED' }])
      await use({ ...fixture, external_service_id: service.id })
    } finally {
      await db.query(`UPDATE params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'`, [channels.value])
    }
  } finally {
    await db.end()
  }
}

const contactTest = test.extend({ fixture: async ({}, use) => seedContact(use) })
for (const width of [390, 1440]) contactTest(`external reception is visible and the manager can deny from Permissions at ${width}px`, async ({ page, request, fixture }, testInfo) => {
  await page.setViewportSize({ width, height: 1000 })
  const errors = collectPageErrors(page)
  await page.addLocatorHandler(notificationPrompt(page), prompt => prompt.getByRole('button', { name: 'Plus tard', exact: true }).click())
  const refreshed = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
  await page.goto('/user/login')
  await refreshed
  await page.locator('input[type=email]').fill(fixture.email)
  await page.locator('input[type=password]').fill(fixture.password)
  const authenticated = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
  await page.locator('button[type=submit]').click()
  const session = await (await authenticated).json()
  const headers = { Authorization: `Bearer ${session.access_token}` }
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  await errors.settle()
  await page.goto('/work?tab=conversations')
  await withSidebarDismissal(page, () => page.getByText('Synthetic external message awaiting manager consent', { exact: true }).first().click())
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByText('424200', { exact: true })).toBeVisible()
  await expect(dialog.getByText('synthetic_external_person', { exact: true })).toBeVisible()
  await expect(dialog).toContainText('Réponse en pause')
  await page.screenshot({ path: testInfo.outputPath('external-contact-paused.png'), fullPage: true, animations: 'disabled' })
  await dialog.getByRole('link', { name: 'Ouvrir les permissions', exact: true }).click()
  await expect(page).toHaveURL(new RegExp(`/permissions\\?agent_id=${fixture.agent_id}`))
  const question = page.getByText(/répondre au contact OneBot/).first()
  await expect(question).toContainText('424200')
  const deny = page.getByRole('button', { name: 'Refuser et mémoriser', exact: true }).first()
  await expect(deny).toBeEnabled()
  await deny.focus()
  await page.keyboard.press('Enter')
  await expect(page.getByRole('button', { name: 'Refuser et mémoriser', exact: true })).toHaveCount(0)
  await errors.settle()
  await page.goto('/work?tab=conversations')
  await withSidebarDismissal(page, () => page.getByText('Synthetic external message awaiting manager consent', { exact: true }).first().click())
  await expect(dialog).toContainText('Le manager a refusé les échanges avec cette personne.')
  await page.screenshot({ path: testInfo.outputPath('external-contact-denied.png'), fullPage: true, animations: 'disabled' })
  await errors.settle()
  expect(errors()).toEqual([])
  // Remove only this scenario's synthetic transport and its dependent conversation.
  const impact = await request.get(`/api/services/${fixture.external_service_id}/deletion-impact`, { headers })
  expect(impact.ok(), await impact.text()).toBeTruthy()
  const { version } = await impact.json()
  const removed = await request.delete(`/api/services/${fixture.external_service_id}?cascade=true&expected_version=${encodeURIComponent(version)}`, { headers })
  expect(removed.status(), await removed.text()).toBe(204)
})
