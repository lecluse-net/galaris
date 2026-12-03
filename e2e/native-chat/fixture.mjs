import { expect } from '@playwright/test'
import { notificationPrompt } from '../notification-prompt.mjs'

export const fixture = {
  roomId: '4c5c4065-adc0-4b9e-88eb-f05b4f7d0314',
  roundId: '4c5c4065-adc0-4b9e-88eb-f05b4f7d0315',
  roomLabel: 'Synthetic observatory',
  answer: 'The synthetic sensor reported clear skies.',
  tool: 'read_fixture_sensor',
}

export function watchApi(page) {
  const responses = []
  page.on('response', response => {
    const url = new URL(response.url())
    if (url.origin === 'http://localhost:8484' && url.pathname.startsWith('/api/')) {
      responses.push({
        method: response.request().method(),
        path: url.pathname,
        status: response.status(),
      })
    }
  })
  return responses
}

export async function expectApi(responses, method, path, status = 200, since = 0) {
  await expect.poll(
    () => responses.slice(since)
      .filter(response => response.method === method && response.path === path)
      .map(response => response.status),
    { message: `${method} ${path} responds ${status}` },
  ).toContain(status)
}

export async function signIn(page, responses) {
  await page.addLocatorHandler(notificationPrompt(page), async prompt => {
    await prompt.getByRole('button', { name: /^(Later|Not now|Plus tard)$/ }).click()
  })
  await page.goto('/user/login')
  await page.locator('input[type=email]').fill(process.env.NATIVE_CHAT_TEST_EMAIL)
  await page.locator('input[type=password]').fill(process.env.NATIVE_CHAT_TEST_PASSWORD)
  await page.getByRole('button', { name: /^(Log in|Se connecter)$/ }).click()
  await expectApi(responses, 'POST', '/api/auth/login-json')
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  expect(await page.evaluate(() => window.isSecureContext)).toBe(true)
}

export async function openChat(page, responses, target = fixture) {
  await signIn(page, responses)
  await page.goto('/chat')
  await expectApi(responses, 'POST', '/api/auth/refresh')
  await expectApi(responses, 'GET', '/api/chat/status')
  await expectApi(responses, 'GET', '/api/chat/rooms')
  const room = page.getByText(target.roomLabel, { exact: true })
  await expect(room).toBeVisible()
  await room.click()
  await expect(page).toHaveURL(new RegExp(`[?&]room=${target.roomId}(?:&|$)`))
}
