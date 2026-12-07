import { test, expect } from '@playwright/test'
import { collectPageErrors } from '../page-errors.mjs'
import { withSidebarDismissal } from '../sidebar.mjs'

for (const width of [390, 1440]) {
  test(`received email waits for consent and resumes from the journal at ${width}px`, async ({ page, request }, testInfo) => {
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
    await page.goto('/connection/mail')
    await withSidebarDismissal(page, async () => {
      await page.getByRole('tab', { name: 'Réception', exact: true }).click()
      await page.getByLabel('Rechercher par agent, expéditeur ou objet').fill(fixture.inbound_subject)
      await expect(page.getByRole('button', { name: 'Voir le mail', exact: true })).toHaveCount(1)
      await expect(page.getByText(fixture.inbound_subject, { exact: true })).toBeVisible()
      await page.getByRole('button', { name: 'Voir le mail', exact: true }).click()
    })
    const dialog = page.getByRole('dialog').filter({ hasText: fixture.inbound_subject })
    await expect(dialog).toContainText('Contenu non lu.')
    await expect(dialog).not.toContainText('Contenu synthétique du courriel reçu.')
    const allow = dialog.getByRole('button', { name: 'Autoriser ce mail', exact: true })
    await expect(allow).toBeEnabled()
    await page.screenshot({ path: testInfo.outputPath('pending-reception.png'), fullPage: true, animations: 'disabled' })
    await allow.focus()
    await page.keyboard.press('Enter')
    await expect(dialog).toHaveCount(0)
    const state = () => page.evaluate(async id => {
      const response = await fetch(`/api/mail/inbound/${id}`, {
        headers: { Authorization: `Bearer ${localStorage.getItem('access_token')}` },
      })
      if (!response.ok) throw new Error(`Mail reception HTTP ${response.status}`)
      return response.json()
    }, fixture.receipt_id)
    await expect.poll(async () => (await state()).status).toBe('admitted')
    const { work_uri: workUri } = await state()
    expect(workUri).toMatch(/^galaris:\/\/work\/[0-9a-f-]+$/)
    const workId = workUri.slice('galaris://work/'.length)
    await page.getByRole('button', { name: 'Actualiser', exact: true }).click()
    await page.getByRole('button', { name: 'Voir le mail', exact: true }).click()
    await expect(dialog).toContainText('Contenu synthétique du courriel reçu.')
    await expect(dialog.getByRole('button', { name: 'Autoriser ce mail', exact: true })).toHaveCount(0)
    const workLoaded = page.waitForResponse(response => new URL(response.url()).pathname === `/api/work/${workId}`)
    await dialog.getByRole('button', { name: 'Suivre le travail', exact: true }).click()
    const workResponse = await workLoaded
    expect(workResponse.ok()).toBeTruthy()
    expect((await workResponse.json()).id).toBe(workId)
    const workDialog = page.getByRole('dialog').filter({ hasText: 'Détails de le travail' })
    await expect(workDialog).toBeVisible()
    await workDialog.getByRole('button', { name: 'Fermer', exact: true }).click()
    await expect(workDialog).toHaveCount(0)
    await expect(dialog).toContainText('Contenu synthétique du courriel reçu.')
    if (width < 1024) await page.keyboard.press('Escape')
    else await page.locator('.q-dialog__backdrop').click({ position: { x: 3, y: 3 } })
    await expect(dialog).toHaveCount(0)
    await errors.settle()
  })
}
