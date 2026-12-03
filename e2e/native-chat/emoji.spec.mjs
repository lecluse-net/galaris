import { expect, test } from '@playwright/test'
import { fixture, openChat, watchApi } from './fixture.mjs'

const frequent = '/api/chat/emojis/frequent'
const usage = '/api/chat/emojis/usage'
const emoji = '😀'

function requestTo(response, method, path) {
  return response.request().method() === method && new URL(response.url()).pathname === path
}

test('the real Composer inserts an emoji and reloads the durable frequently-used list without sending it', async ({ page }, info) => {
  const statuses = watchApi(page)
  const sent = []
  page.on('request', request => {
    if (request.method() === 'POST' && new URL(request.url()).pathname === `/api/chat/rooms/${fixture.roomId}/messages`) sent.push(request.url())
  })
  try {
    const before = page.waitForResponse(response => requestTo(response, 'GET', frequent))
    await openChat(page, statuses)
    expect((await before).status()).toBe(200)
    expect(await (await before).json()).toEqual({ items: [], limit: 25 })
    const composer = page.getByPlaceholder('Write a message…', { exact: true })
    await expect(composer).toHaveValue('')
    const trigger = page.getByRole('button', { name: 'Add an emoji', exact: true })
    await trigger.click()
    const picker = page.getByRole('dialog', { name: 'Choose an emoji', exact: true })
    await expect(picker.getByRole('tab', { name: 'Frequently used', exact: true })).toHaveCount(0)
    const saved = page.waitForResponse(response => requestTo(response, 'POST', usage))
    await picker.getByRole('button', { name: `Add ${emoji}`, exact: true }).click()
    const recorded = await saved
    expect(recorded.status()).toBe(200)
    expect(recorded.request().postDataJSON()).toEqual({ emoji })
    expect(await recorded.json()).toEqual({ items: [emoji], limit: 25 })
    await expect(composer).toHaveValue(emoji)
    await expect(picker).toHaveCount(0)

    const after = page.waitForResponse(response => requestTo(response, 'GET', frequent))
    await page.reload()
    expect((await after).status()).toBe(200)
    expect(await (await after).json()).toEqual({ items: [emoji], limit: 25 })
    await trigger.click()
    await expect(picker.getByRole('tab', { name: 'Frequently used', exact: true })).toHaveAttribute('aria-selected', 'true')
    await expect(picker.getByRole('group', { name: 'Frequently used', exact: true }).getByRole('button', { name: `Add ${emoji}`, exact: true })).toBeVisible()
    expect(sent).toEqual([])
  } finally {
    await info.attach('api-statuses', { body: JSON.stringify(statuses), contentType: 'application/json' })
  }
})
