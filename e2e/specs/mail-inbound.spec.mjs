import { randomUUID, createHmac } from 'node:crypto'
import { test, expect } from '@playwright/test'
import { fixtureClient } from '../account.mjs'
import { mailAgent, requestMailConsent } from '../mail-fixture.mjs'
import { collectPageErrors } from '../page-errors.mjs'
import { notificationPrompt } from '../notification-prompt.mjs'

// Allow one server-directed login retry on the shared browser IP.
test.describe.configure({ timeout: 125_000 })

for (const width of [390, 1440]) {
  test(`a header alone cannot create a mail Work at ${width}px`, async ({ page, request }) => {
    await page.setViewportSize({ width, height: 1000 })
    const agent = await mailAgent(page, request)
    const errors = collectPageErrors(page)
    let receipt, permission
    const db = fixtureClient()
    await db.connect()
    try {
      const { id, ref } = await observe(db, request, agent, false)
      receipt = id
      permission = await requestMailConsent(db, request, agent, 'mail_get', { message_ref: ref })
    } finally {
      await db.end()
    }
    await page.addLocatorHandler(notificationPrompt(page), popup => popup.getByRole('button', { name: 'Plus tard' }).click())
    await page.goto('/connection/mail?from=bookmark#inbox')
    await expect(page).toHaveURL('/mail?from=bookmark#inbox')
    await expect(page.getByRole('combobox', { name: 'Compte', exact: true })).toBeVisible()
    const url = `/api/mail/inbound/${receipt}`
    const state = async () => {
      const result = await request.get(url, { headers: agent.headers })
      expect(result.status()).toBe(200)
      return result.json()
    }
    expect(await state()).toMatchObject({ status: 'received', content: null, work_uri: null })
    const denied = await request.post(`${url}/admit`, { headers: agent.headers, data: { paused: true } })
    expect(denied.status()).toBe(404)
    expect(await state()).toMatchObject({ status: 'received', content: null, work_uri: null })
    await page.goto(`/permissions?request=${permission}`)
    const dialog = page.getByRole('dialog')
    await expect(dialog).toContainText('Synthetic private mail')
    await expect(dialog).toContainText('external@example.test')
    const allow = dialog.getByRole('button', { name: 'Autoriser cette action', exact: true })
    await allow.focus()
    await page.keyboard.press('Enter')
    const review = async () => (await request.get(`/api/services/action-authorizations/${permission}`, { headers: agent.headers })).json()
    await expect.poll(review).toMatchObject({ status: 'approved' })
    expect(await state()).toMatchObject({ content: null, work_uri: null })
    await errors.settle()
    expect(errors()).toEqual([])
  })
}

// Import synthetic receipts as persisted by a preceding IMAP session. The
// disposable Compose key and fixture account are the only supported inputs.
async function observe(db, request, agent, authorized) {
  const services = await request.get('/api/services', { headers: agent.headers })
  const { code, mail_config, connection_schema } = (await services.json()).find(item => item.code === agent.service.code)
  const snapshot = {
    tool: {
      code, can_disable: true, mcp: null, rest: null, listener: null, calendar: null, work: null,
      file_share: { service: 'mail', base_url: '', param_map: {} },
      messenger: { service: 'mail', settings: {}, param_map: {} },
      mail: mail_config, connection: connection_schema, has_api: false, has_mail: true, has_calendar: false,
    },
    params: { email: 'sender@example.test', password: 'synthetic-password' },
    classification: 'ask', reason: 'Email processing requires consent unless its sender is already a contact',
  }
  const canonical = JSON.stringify(snapshot, (_, value) => value && typeof value === 'object' && !Array.isArray(value)
    ? Object.fromEntries(Object.keys(value).sort().map(key => [key, value[key]])) : value)
  const fingerprint = createHmac('sha256', 'synthetic legacy master passphrase 01')
    .update('galaris-action-v1:').update(canonical).digest('hex')
  const id = randomUUID()
  const ref = 'm1_' + Buffer.from(JSON.stringify({ mailbox: 'INBOX', uid_validity: 701, uid: 23 })).toString('base64url')
  const summary = { ref, from_address: 'external@example.test', subject: 'Synthetic private mail', to_addresses: ['sender@example.test'] }
  const content = authorized ? { ...summary, body: 'Synthetic body', body_start: 0, body_end: 14 } : null
  await db.query(`INSERT INTO mail_inbound_receipts
    (id,connection_id,agent_id,agent_label,message_ref,sender_address,subject,summary,
    known_contact,dispatch_requested,status,waiting_contexts,configuration_fingerprint,content,authorized_at,read_at)
    VALUES($1,$2,$3,'Synthetic agent',$4,$5,$6,$7,$8,false,$9,'[]',$10,$11,
    CASE WHEN $8 THEN now() END, CASE WHEN $8 THEN now() END)`,
  [id, agent.connection, agent.agent_id, ref, summary.from_address, summary.subject, summary, authorized,
    authorized ? 'authorized' : 'received', fingerprint, content])
  return { id, ref }
}

test('explicit admission of an authorized message creates a single paused Work', async ({ page, request }) => {
  const agent = await mailAgent(page, request)
  const db = fixtureClient()
  await db.connect()
  try {
    const { id } = await observe(db, request, agent, true)
    const url = `/api/mail/inbound/${id}`
    const admit = () => request.post(`${url}/admit`, { headers: agent.headers, data: { paused: true } })
    const created = await admit()
    expect(created.status(), await created.text()).toBe(201)
    const replay = await admit()
    expect(replay.status()).toBe(200)
    expect(await replay.json()).toEqual(await created.json())
    const { work_uri } = await created.json()
    const workId = work_uri.slice('galaris://work/'.length)
    const work = await request.get(`/api/work/${workId}`, { headers: agent.headers })
    expect(await work.json()).toMatchObject({ id: workId, paused: true })
    expect(await (await request.get(url, { headers: agent.headers })).json()).toMatchObject({ status: 'admitted', work_uri, content: { body: 'Synthetic body' } })
  } finally {
    await db.end()
  }
})
