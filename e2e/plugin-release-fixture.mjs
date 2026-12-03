import { expect } from '@playwright/test'

export const qualificationEditor = {
  code: 'fixture.revision-editor',
  label: /Éditeur de qualification|Qualification editor/,
  originalDigest: 'd891d13ebb4f7b8e7956c93cda00d11175c738848a787a56f4722df6dd5c809c',
}

export async function loginPluginOwner(page, owner) {
  const refresh = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
  await page.goto('/user/login')
  await refresh
  await page.locator('input[type=email]').fill(owner.email)
  await page.locator('input[type=password]').fill(owner.password)
  const authenticated = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
  await page.locator('button[type=submit]').click()
  const response = await authenticated
  expect(response.status()).toBe(200)
  return (await response.json()).access_token
}
