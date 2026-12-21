import { randomUUID } from 'node:crypto'
import { test, expect } from '@playwright/test'
import { fixtureClient } from '../account.mjs'
import { mailAgent, requestMailConsent } from '../mail-fixture.mjs'
import { notificationPrompt } from '../notification-prompt.mjs'
import { collectPageErrors } from '../page-errors.mjs'
import { withSidebarDismissal } from '../sidebar.mjs'

// Allow one server-directed login retry (up to 61 seconds) on the shared browser IP.
test.describe.configure({ timeout: 125_000 })

const subject = 'Synthetic meeting notes'

async function prepare(db, request, agent, historical) {
  if (historical) {
    const { rows: [actor] } = await db.query('SELECT user_id FROM agents WHERE id=$1', [agent.agent_id])
    // Pre-existing standalone decisions have a single SMTP claim. The transport
    // is deliberately offline, so approval must never produce a sent receipt.
    const id = randomUUID()
    await db.query(`INSERT INTO mail_outbound_deliveries(id,connection_id,agent_id,approver_user_id,
      sender_address,to_addresses,cc_addresses,subject,body,attachment_metadata,idempotency_key,
      payload_fingerprint,rfc_message_id,ai_disclosure_version,status,approval_required,
      raw_message,accepted_recipients,rejected_recipients)
      VALUES($1,$2,$3,$4,'sender@example.test','["recipient@example.test"]','["archive@example.test"]',
      $5,'Synthetic delivery','[{"filename":"report.txt","size":12}]',$6,'fixture','synthetic@example.test',
      '1','pending_approval',true,convert_to('Synthetic MIME','UTF8'),0,0)`,
    [id, agent.connection, agent.agent_id, actor.user_id, subject, randomUUID()])
    return id
  }
  const authorizationId = await requestMailConsent(db, request, agent, 'mail_send', {
    to: ['recipient@example.test'], cc: ['archive@example.test'],
    subject, body: 'Synthetic delivery', idempotency_key: randomUUID(),
  })
  const delivery = await db.query('SELECT id FROM mail_outbound_deliveries WHERE authorization_id=$1', [authorizationId])
  return delivery.rows[0].id
}

for (const channel of ['journal', 'permissions', 'chat', 'standalone']) {
  for (const approve of [false, true]) {
    test(`mail approval via ${channel} records ${approve ? 'approval' : 'refusal'} once`, async ({ page, request }) => {
      if (!approve) await page.setViewportSize({ width: 390, height: 844 })
      const agent = await mailAgent(page, request)
      const errors = collectPageErrors(page)
      const historical = channel === 'standalone'
      const db = fixtureClient()
      await db.connect()
      try {
        const id = await prepare(db, request, agent, historical)
        const url = `/api/mail/outbound/${id}`
        const receipt = async () => {
          const reply = await request.get(url, { headers: agent.headers })
          expect(reply.status()).toBe(200)
          return reply.json()
        }
        const pending = await receipt()
        expect(pending).toMatchObject({ subject, status: 'pending_approval', can_review: true })
        const action = approve ? 'approve' : 'reject'
        const decide = name => request.post(`${url}/${name}`, {
          headers: agent.headers, data: name === 'reject' ? { reason: 'Rejected for testing' } : undefined,
        })
        await page.addLocatorHandler(notificationPrompt(page), popup => popup.getByRole('button', { name: 'Plus tard' }).click())
        const room = async () => (await db.query(`SELECT room_id FROM messenger_interactions
          WHERE agent_id=$1 AND (metadata->>'delivery_id'=$2 OR metadata->>'authorization_request_id'=$3)`,
        [agent.agent_id, id, pending.authorization_id])).rows[0]?.room_id
        await expect.poll(room, { timeout: 38000 }).toBeTruthy()
        const chat = `/chat?room=${await room()}`
        await page.goto(chat)
        const timeline = page.locator('.message-timeline')
        await expect(timeline).toContainText(subject)
        await expect(timeline).toContainText('recipient@example.test')
        await expect(timeline).toContainText('archive@example.test')
        if (historical) await expect(timeline).toContainText('report.txt')
        const labels = historical ? ['Refuser', 'Autoriser l’envoi'] : ['Refuser une fois', 'Autoriser une fois']
        const button = page.getByRole('button', { name: labels[Number(approve)], exact: true })
        await expect(button).toBeEnabled()
        if (channel === 'journal') {
          const reply = await decide(action)
          expect(reply.status(), await reply.text()).toBe(200)
        } else if (channel === 'permissions') {
          await page.goto(`/permissions?agent_id=${agent.agent_id}`)
          const review = page.getByRole('button', { name: 'Examiner la demande', exact: true })
          await withSidebarDismissal(page, () => review.click())
          const dialog = page.getByRole('dialog')
          await expect(dialog).toContainText(subject)
          await expect(dialog).toContainText('recipient@example.test')
          const answer = dialog.getByRole('button', { name: approve ? 'Autoriser cette action' : 'Refuser cette action', exact: true })
          await answer.click()
          await expect(answer).toBeDisabled()
          await dialog.getByRole('button', { name: 'Annuler', exact: true }).first().click()
          await expect(dialog).toHaveCount(0)
          await expect(review).toHaveCount(0)
          const functions = page.getByRole('region', { name: 'Fonctions et prompts des services', exact: true })
          await functions.getByRole('button', { name: 'Offline test mailbox', exact: true }).click()
          const rule = functions.locator('article, tr').filter({ has: page.getByText('mail_send', { exact: true }) })
          await expect(rule).toContainText('Règle configurée: Sur demande')
        } else {
          await button.focus()
          await page.keyboard.press('Enter')
        }
        // Native SMTP is performed only when the original MCP caller resumes.
        const expected = { status: approve ? historical ? 'uncertain' : 'claimed' : 'rejected', can_review: false, sent_at: null }
        if (!historical) expected.authorization_status = approve ? 'approved' : 'denied'
        await expect.poll(receipt).toMatchObject(expected)
        expect((await decide(approve ? 'reject' : 'approve')).status()).toBe(409)
        await page.goto(chat)
        await expect(timeline).toContainText(subject)
        // Journal decisions are projected into Chat by the 30-second reconciliation loop.
        await expect(button).toBeDisabled({ timeout: channel === 'journal' ? 38_000 : 20_000 })
        expect(await receipt()).toMatchObject(expected)
        await errors.settle()
        expect(errors()).toEqual([])
      } finally {
        await db.end()
      }
    })
  }
}
