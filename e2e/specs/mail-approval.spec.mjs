import { test, expect } from '@playwright/test'
import { collectPageErrors } from '../page-errors.mjs'
import { withSidebarDismissal } from '../sidebar.mjs'

for (const scenario of [
  { label: 'Autoriser l’envoi', status: 'sent', mobile: false, mode: 'mail', channel: 'chat' },
  { label: 'Refuser', status: 'rejected', mobile: true, mode: 'mail', channel: 'chat' },
  { label: 'Autoriser cette action', status: 'sent', mobile: false, mode: 'mail-common', channel: 'chat' },
  { label: 'Refuser cette action', status: 'rejected', mobile: true, mode: 'mail-common', channel: 'chat' },
  { label: 'Autoriser cette action', status: 'sent', mobile: false, mode: 'mail-common', channel: 'journal' },
  { label: 'Refuser cette action', status: 'rejected', mobile: true, mode: 'mail-common', channel: 'journal' },
  { label: 'Autoriser cette action', status: 'sent', mobile: false, mode: 'mail-common', channel: 'permissions' },
  { label: 'Refuser cette action', status: 'rejected', mobile: true, mode: 'mail-common', channel: 'permissions' },
]) {
  test(`mail approval from ${scenario.channel} (${scenario.mode}): ${scenario.status}`, async ({ page, request }, testInfo) => {
    if (scenario.mobile) await page.setViewportSize({ width: 390, height: 844 })
    const errors = collectPageErrors(page)
    const response = await request.post(`/api/__test/seed?mode=${scenario.mode}`)
    expect(response.ok(), await response.text()).toBeTruthy()
    const fixture = await response.json()
    const refresh = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
    await page.goto('/user/login')
    await refresh
    await page.locator('input[type=email]').fill(fixture.email)
    await page.locator('input[type=password]').fill(fixture.password)
    await page.locator('button[type=submit]').click()
    await expect(page.locator('input[type=password]')).toHaveCount(0)
    await errors.settle()
    await page.goto(`/chat?room=${fixture.rooms[1]}`)
    await expect(page.locator('.message-timeline')).toContainText('Compte rendu synthétique')
    await expect(page.locator('.message-timeline')).toContainText('recipient@example.org')
    await expect(page.locator('.message-timeline')).toContainText('archive@example.org')
    await expect(page.locator('.message-timeline')).toContainText('rapport.txt')
    const action = page.getByRole('button', { name: scenario.label, exact: true })
    await expect(action).toBeEnabled()
    if (scenario.channel === 'permissions') {
      await errors.settle()
      await page.goto(`/permissions?agent_id=${fixture.agent_id}`)
      await expect(page.getByRole('region', { name: 'Approbations en attente', exact: true })).toBeVisible()
      await withSidebarDismissal(page, () => page.getByRole('button', { name: 'Examiner la demande', exact: true }).click())
      const dialog = page.getByRole('dialog')
      await expect(dialog).toContainText('recipient@example.org')
      await expect(dialog).toContainText('Compte rendu synthétique')
      await page.screenshot({ path: testInfo.outputPath('permissions-review.png'), fullPage: true, animations: 'disabled' })
      await dialog.getByRole('button', { name: scenario.label, exact: true }).click()
      await expect(dialog.getByRole('button', { name: scenario.label, exact: true })).toBeDisabled()
      await dialog.getByRole('button', { name: 'Annuler', exact: true }).first().click()
      await expect(dialog).toHaveCount(0)
      await expect(page.getByRole('button', { name: 'Examiner la demande', exact: true })).toHaveCount(0)
      const functions = page.getByRole('region', { name: 'Fonctions et prompts des services', exact: true })
      await functions.getByRole('complementary', { name: 'Service', exact: true }).getByRole('button', { name: fixture.mail_service_label, exact: true }).click()
      const mailFunction = functions.locator(scenario.mobile ? 'article' : 'tr').filter({ has: page.getByText('mail_send', { exact: true }) })
      await expect(mailFunction).toContainText('Règle configurée: Sur demande')
    } else if (scenario.channel === 'journal') {
      // The delivery journal remains an API. Interactive reviews use Chat and Permissions.
      const receipt = await page.evaluate(async ({ id, approve }) => {
        const endpoint = approve ? 'approve' : 'reject'
        const response = await fetch(`/api/mail/outbound/${id}/${endpoint}`, {
          method: 'POST',
          headers: { Authorization: `Bearer ${localStorage.getItem('access_token')}`, 'Content-Type': 'application/json' },
          body: approve ? undefined : JSON.stringify({ reason: 'Rejected for testing' }),
        })
        if (!response.ok) throw new Error(`Mail decision HTTP ${response.status}`)
        return response.json()
      }, { id: fixture.delivery_id, approve: scenario.status === 'sent' })
      if (scenario.status === 'sent') expect(['claimed', 'submitting', 'sent']).toContain(receipt.status)
    } else {
      // Keyboard activation exercises the same persisted choice as a pointer click.
      await action.focus()
      const answer = page.waitForResponse(response => response.request().method() === 'POST'
        && /\/interactions\/[^/]+\/answer$/.test(new URL(response.url()).pathname))
      await page.keyboard.press('Enter')
      const answered = await answer
      expect(answered.ok()).toBeTruthy()
      await answered.finished()
    }
    const status = () => page.evaluate(async id => {
      const response = await fetch(`/api/mail/outbound/${id}`, {
        headers: { Authorization: `Bearer ${localStorage.getItem('access_token')}` },
      })
      if (!response.ok) throw new Error(`Mail journal HTTP ${response.status}`)
      return (await response.json()).status
    }, fixture.delivery_id)
    await expect.poll(status).toBe(scenario.status)
    await errors.settle()
    await page.goto(`/chat?room=${fixture.rooms[1]}`)
    await expect(page.locator('.message-timeline')).toContainText('Compte rendu synthétique')
    await expect(page.getByRole('button', { name: scenario.label, exact: true })).toBeDisabled()
    expect(await status()).toBe(scenario.status)
    expect(errors()).toEqual([])
  })
}
