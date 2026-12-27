import { createHmac } from 'node:crypto'
import { fixtureClient, seedAccount } from '../account.mjs'
import { notificationPrompt } from '../notification-prompt.mjs'
import { test, expect, chatRounds } from '../progressive-chat.mjs'

async function login(page, fixture) {
  await page.addLocatorHandler(notificationPrompt(page), prompt => prompt.getByRole('button', { name: /^(Plus tard|Later)$/ }).click())
  const refresh = page.waitForResponse(r => r.url().endsWith('/api/auth/refresh'))
  await page.goto('/user/login')
  await refresh
  await page.locator('input[type=email]').fill(fixture.email)
  await page.locator('input[type=password]').fill(fixture.password)
  await page.locator('button[type=submit]').click()
}

// Exercise the real enrollment flow with a disposable authenticator.
async function enroll(request, { email, password }) {
  const session = await request.post('/api/auth/login-json', { data: { email, password } })
  expect(session.status()).toBe(200)
  const headers = { Authorization: `Bearer ${(await session.json()).access_token}` }
  const setup = await request.post('/api/auth/mfa/setup', { headers })
  expect(setup.status()).toBe(200)
  const { secret } = await setup.json()
  const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567'
  const bits = Array.from(secret, c => alphabet.indexOf(c).toString(2).padStart(5, '0')).join('')
  const key = Buffer.from(bits.match(/.{8}/g).map(byte => parseInt(byte, 2)))
  function code(counter) {
    const time = Buffer.alloc(8)
    time.writeBigUInt64BE(BigInt(counter))
    const digest = createHmac('sha1', key).update(time).digest()
    return String((digest.readUInt32BE(digest[19] & 15) & 0x7fffffff) % 1_000_000).padStart(6, '0')
  }
  const now = () => Math.floor(Date.now() / 30_000)
  const confirmed = now()
  const response = await request.post('/api/auth/mfa/confirm', { headers, data: { code: code(confirmed) } })
  expect(response.status()).toBe(200)
  // Enrollment consumes the current step. The server allows one step of clock skew.
  return () => code(Math.max(now(), confirmed + 1))
}

test('MFA rejects an invalid code, accepts the second factor and restores the session', async ({ page, request }) => {
  const fixture = await seedAccount()
  const nextCode = await enroll(request, fixture)
  await login(page, fixture)
  const otp = page.locator('input[autocomplete="one-time-code"]')
  await expect(otp).toBeVisible()
  await otp.fill('invalid')
  await expect(otp).toHaveValue('invalid')
  const denied = page.waitForResponse(r => r.url().includes('/api/auth/login'))
  await otp.press('Enter')
  const rejected = await denied
  expect(rejected.status()).toBe(401)
  expect((await rejected.json()).detail.code).toBe('invalid_mfa_code')
  await expect(otp).toBeVisible()
  await otp.fill(nextCode())
  const accepted = page.waitForResponse('**/api/auth/login-json')
  await otp.press('Enter')
  expect((await accepted).status()).toBe(200)
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  const refresh = page.waitForResponse(r => r.url().endsWith('/api/auth/refresh'))
  await page.reload()
  expect((await refresh).status()).toBe(200)
  await expect(page.locator('.user-menu-wrapper').first()).toBeVisible()
  await expect(page.locator('input[type=password]')).toHaveCount(0)
})

async function notifications(round, seed = false) {
  const db = fixtureClient()
  await db.connect()
  try {
    if (seed) {
      const result = await db.query(`WITH origin AS (
        SELECT c.agent_id,c.service_id FROM conversation_rounds r JOIN messenger_rooms m ON m.id=r.room_id
        JOIN connections c ON c.id=m.connection_id WHERE r.id=$1 AND r.status='SUCCEEDED'
      ), job AS (
        INSERT INTO work(id,agent_id,label,status,ai,cost)
        SELECT gen_random_uuid(),agent_id,'Synthetic delivery','SUCCESS',true,0 FROM origin RETURNING id
      ), sharing AS (
        INSERT INTO share_configs(id,resource_kind) VALUES(gen_random_uuid(),'process') RETURNING id
      ), definition AS (
        INSERT INTO process_definitions(agent_id,service_id,engine_process_id,label,code,share_id,share_kind)
        SELECT agent_id,service_id,gen_random_uuid()::text,'Synthetic delivery',gen_random_uuid()::text,id,'process'
        FROM origin CROSS JOIN sharing RETURNING id
      ), run AS (
        INSERT INTO process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,callback_token,status,error_message)
        SELECT gen_random_uuid(),id,agent_id,'galaris',gen_random_uuid()::text,gen_random_uuid()::text,'error','Preserved'
        FROM definition CROSS JOIN origin RETURNING id
      ), linked AS (
        INSERT INTO conversation_work_links(id,round_id,work_id,action_key,notification_state,notification_attempt_count)
        SELECT gen_random_uuid(),$1,id,'e2e-work','UNKNOWN',1 FROM job
      ) INSERT INTO conversation_process_links(id,round_id,process_run_id,action_key,notification_state,notification_attempt_count)
        SELECT gen_random_uuid(),$1,id,'e2e-process','UNKNOWN',1 FROM run`, [round])
      expect(result.rowCount).toBe(1)
    }
    const { rows } = await db.query(`SELECT ARRAY[w.notification_state,p.notification_state] AS states,
        ARRAY[j.status::text,r.status::text] AS work_states,
        ARRAY(SELECT evidence FROM conversation_notification_resolutions
              WHERE work_link_id=w.id OR process_link_id=p.id ORDER BY id) AS evidence,
        (SELECT count(*) FROM messenger_messages WHERE messenger_room_id=t.room_id) AS messages
      FROM conversation_rounds t JOIN conversation_work_links w ON w.round_id=t.id JOIN work j ON j.id=w.work_id
      JOIN conversation_process_links p ON p.round_id=t.id JOIN process_runs r ON r.id=p.process_run_id
      WHERE t.id=$1`, [round])
    expect(rows).toHaveLength(1)
    return rows[0]
  } finally {
    await db.end()
  }
}

test('keyboard resolution preserves work and message counts after reopening', async ({ page, progressiveChat }) => {
  const fixture = await progressiveChat.seed()
  await login(page, fixture)
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  await page.goto(`/chat?room=${fixture.rooms[0]}`)
  const composer = page.locator('.composer-fields textarea')
  await expect(composer).toBeVisible()
  const marker = `Notification verification ${fixture.agent_id}`
  await composer.fill(marker)
  await composer.press('Enter')
  await expect(page.locator('.message-timeline')).toContainText('Réponse progressive', { timeout: 40_000 })
  progressiveChat.release()
  await expect.poll(async () => (await chatRounds(fixture.rooms[0]))[0]?.status).toBe('SUCCEEDED')
  const [round] = await chatRounds(fixture.rooms[0])
  const initial = await notifications(round.id, true)
  expect(initial.states).toEqual(['UNKNOWN', 'UNKNOWN'])
  expect(initial.work_states).toEqual(['SUCCESS', 'error'])
  await page.goto('/work?tab=conversations')
  const row = page.locator('.conversation-message-row').filter({ hasText: marker })
  await expect(row).toHaveCount(1)
  await row.focus()
  await page.keyboard.press('Enter')
  await expect(page.getByRole('button', { name: 'Résoudre la livraison', exact: true })).toHaveCount(2)
  const evidence = ['OK', 'Vérification E2E sans renvoi de message'.repeat(60)]
  for (let i = 0; i < 2; i++) {
    const open = page.getByRole('button', { name: 'Résoudre la livraison', exact: true }).first()
    await open.focus()
    await page.keyboard.press('Enter')
    const dialog = page.getByRole('dialog').last()
    await expect(dialog.locator('textarea')).toBeVisible()
    await dialog.locator('textarea').fill('   ')
    await expect(dialog.getByRole('button', { name: 'Enregistrer', exact: true })).toBeDisabled()
    await dialog.locator('textarea').fill(evidence[i])
    if (i === 0) {
      // Dismissal must preserve the unresolved state and return focus to its trigger.
      await page.keyboard.press('Escape')
      await expect(open).toBeFocused()
      await page.keyboard.press('Enter')
    }
    await dialog.getByRole('button', { name: 'Enregistrer', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Résoudre la livraison', exact: true })).toHaveCount(1 - i)
  }
  const final = await notifications(round.id)
  expect(final.states).toEqual(['DELIVERED', 'DELIVERED'])
  expect(final.work_states).toEqual(initial.work_states)
  expect(final.messages).toBe(initial.messages)
  expect(final.evidence).toHaveLength(2)
  expect(final.evidence).toEqual(expect.arrayContaining(evidence))
  await page.keyboard.press('Escape')
  await page.reload()
  await row.focus()
  await page.keyboard.press('Enter')
  await expect(page.getByRole('dialog')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Résoudre la livraison', exact: true })).toHaveCount(0)
  const persisted = await notifications(round.id)
  expect(persisted).toEqual(final)
})
