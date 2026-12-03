import { expect, test } from '@playwright/test'
import { collectPageErrors } from '../page-errors.mjs'
import { expectApi, signIn, watchApi } from './fixture.mjs'

const original = 'Synthetic operator'
const target = 'Synthetic reviewer'

test('switches roles from the account menu and keeps the selected role after reload', async ({ page }, testInfo) => {
  const errors = collectPageErrors(page)
  const responses = watchApi(page)
  const accountMenu = page.getByRole('button', { name: /^(My account|Mon compte)$/ })
  // The account avatar has an accessible name, but the popup's list and the
  // header role indicator are separate elements without accessible roles.
  const choices = page.locator('.user-menu-popup').getByText(/^(Synthetic operator|Synthetic reviewer)$/)
  const currentRole = page.locator('.user-menu-wrapper .user-role')

  async function switchTo(label) {
    await accountMenu.click()
    await expect(choices).toHaveCount(2)
    const switched = page.waitForResponse(response =>
      new URL(response.url()).pathname === '/api/authorize/switch-role' && response.request().method() === 'POST',
    )
    await choices.filter({ hasText: label }).click()
    const response = await switched
    expect(response.status(), 'switch role from the real account menu').toBe(200)
    expect(await response.headerValues('set-cookie')).toEqual([])
    await expect(currentRole).toContainText(label)
  }

  try {
    await signIn(page, responses)
    await expect(currentRole).toContainText(original)
    await switchTo(target)

    const beforeReload = responses.length
    await page.reload()
    await expectApi(responses, 'POST', '/api/auth/refresh', 200, beforeReload)
    await expect(currentRole).toContainText(target)
    await switchTo(original)
    expect(errors()).toEqual([])
  } finally {
    await testInfo.attach('api-statuses', {
      body: JSON.stringify(responses, null, 2),
      contentType: 'application/json',
    })
  }
})
