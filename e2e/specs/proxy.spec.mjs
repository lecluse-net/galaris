import { test, expect } from '@playwright/test'

test('the production proxy reaches the ready server through forwarded HTTPS', async ({ request }) => {
  const response = await request.get('/api/health/ready', {
    headers: { Host: 'localhost:8443', 'X-Forwarded-Proto': 'https' },
    maxRedirects: 0,
  })
  expect(response.status()).toBe(200)
  expect((await response.json()).checks.database.status).toBe('ok')
})

test('Socket.IO polling remains available behind the production proxy', async ({ request }) => {
  const response = await request.get('/socket.io/?EIO=4&transport=polling', {
    headers: { Host: 'localhost:8443', 'X-Forwarded-Proto': 'https' },
  })
  expect(response.status()).toBe(200)
  expect(await response.text()).toMatch(/^0\{"sid":/)
})
