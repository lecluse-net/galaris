import { test, expect } from '@playwright/test'
import { collectPageErrors } from '../page-errors.mjs'

for (const width of [390, 1440]) {
  test(`received email waits for consent and resumes from Permissions at ${width}px`, async ({ page, request }, testInfo) => {
    await page.setViewportSize({ width, height: 1000 })
    const errors = collectPageErrors(page)
    const seed = await request.post('/api/__test/seed?mode=mail-inbound')
    expect(seed.ok(), await seed.text()).toBeTruthy()
    const fixture = await seed.json()
    const refresh = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
    await page.goto('/user/login')
    await refresh
    await page.locator('input[type=email]').fill(fixture.email)
    await page.locator('input[type=password]').fill(fixture.password)
    await page.locator('button[type=submit]').click()
    await expect(page.locator('input[type=password]')).toHaveCount(0)
    await errors.settle()
    await page.goto('/connection/mail?from=bookmark#inbox')
    await expect(page).toHaveURL('/mail?from=bookmark#inbox')
    await expect(page.getByRole('combobox', { name: 'Compte', exact: true })).toBeVisible()
    const state = () => page.evaluate(async id => {
      const response = await fetch(`/api/mail/inbound/${id}`, {
        headers: { Authorization: `Bearer ${localStorage.getItem('access_token')}` },
      })
      if (!response.ok) throw new Error(`Mail reception HTTP ${response.status}`)
      return response.json()
    }, fixture.receipt_id)
    const pending = await state()
    expect(pending.content).toBeNull()
    expect(pending.authorization_id).toBeTruthy()
    await page.goto(`/permissions?request=${pending.authorization_id}`)
    const dialog = page.getByRole('dialog')
    await expect(dialog).toContainText(fixture.inbound_subject)
    await expect(dialog).not.toContainText('Contenu synthétique du courriel reçu.')
    const allow = dialog.getByRole('button', { name: 'Autoriser cette action', exact: true })
    await expect(allow).toBeEnabled()
    await page.screenshot({ path: testInfo.outputPath('pending-reception.png'), fullPage: true, animations: 'disabled' })
    await allow.focus()
    await page.keyboard.press('Enter')
    await expect.poll(async () => (await state()).status).toBe('admitted')
    const admitted = await state()
    expect(admitted.content.body).toContain('Contenu synthétique du courriel reçu.')
    expect(admitted.work_uri).toMatch(/^galaris:\/\/work\/[0-9a-f-]+$/)
    const workId = admitted.work_uri.slice('galaris://work/'.length)
    const work = await page.evaluate(async id => {
      const response = await fetch(`/api/work/${id}`, {
        headers: { Authorization: `Bearer ${localStorage.getItem('access_token')}` },
      })
      if (!response.ok) throw new Error(`Work HTTP ${response.status}`)
      return response.json()
    }, workId)
    expect(work.id).toBe(workId)
    await errors.settle()
  })
}
