import { expect, test } from '@playwright/test'
import { loginAccount, seedAccount } from '../account.mjs'
import { offlineMailService } from '../mail-fixture.mjs'

// Allow one server-directed login retry on the shared browser IP.
test.describe.configure({ timeout: 125_000 })

test('a personal draft with its attachment survives reload while IMAP is offline', async ({ page, request }) => {
  const { email, password } = await seedAccount()
  const { id: service } = await offlineMailService()
  const login = await loginAccount(request, { email, password })
  expect(login.status()).toBe(200)
  const { access_token: token } = await login.json()
  const headers = { Authorization: `Bearer ${token}` }
  const user = await request.get('/api/auth/me', { headers })
  expect(user.status()).toBe(200)
  const account = await request.post('/api/connections', { headers, data: {
    service_id: service, user_id: (await user.json()).id, active: true,
    params: { email: 'drafts@example.test', password: 'synthetic-password' },
  } })
  expect(account.status(), await account.text()).toBe(201)
  await page.addInitScript(value => localStorage.setItem('access_token', value), token)
  await page.goto('/connection/mail?from=bookmark#inbox')
  await expect(page).toHaveURL('/mail?from=bookmark#inbox')
  const drafts = page.getByText('Brouillons', { exact: true })
  await expect(page.getByText('Impossible de charger les dossiers. Vérifiez la connexion.')).toBeVisible()
  await drafts.click()
  await page.getByRole('button', { name: 'Nouveau message', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Nouveau message' })
  const recipient = dialog.getByRole('textbox', { name: 'À', exact: true })
  await recipient.fill('recipient@example.test')
  await dialog.getByRole('textbox', { name: 'Objet', exact: true }).fill('Offline itinerary')
  await dialog.locator('input[type=file]').setInputFiles({
    name: 'itinerary.txt', mimeType: 'text/plain', buffer: Buffer.from('Train reservation'),
  })
  await expect(dialog.getByText('itinerary.txt')).toBeVisible()
  await dialog.getByRole('button', { name: 'Enregistrer le brouillon' }).click()
  await expect(dialog).toHaveCount(0)
  await page.reload()
  await drafts.click()
  await page.getByText('Offline itinerary', { exact: true }).click()
  await expect(recipient).toHaveValue('recipient@example.test')
  await expect(dialog.getByText('itinerary.txt')).toBeVisible()
})
