import { expect } from '@playwright/test'

const provider = 'http://127.0.0.1:19090'
const room = '4c5c4065-adc0-4b9e-88eb-f05b4f7d0320'
const messageUrl = `/api/chat/rooms/${room}/messages`
const activityUrl = `/api/chat/rooms/${room}/activity`
const question = 'Will the synthetic Chat message survive a PWA update?'
const answer = 'The synthetic station recorded one blue petal.'

export function nativePwaFixture(page, request) {
  const providerState = async () => {
    const response = await request.get(`${provider}/fixture/state`)
    expect(response.ok()).toBeTruthy()
    return response.json()
  }
  const applicationFixtures = []
  const watch = outgoing => {
    const path = new URL(outgoing.url()).pathname
    if (path.startsWith('/api/__test/')) applicationFixtures.push(path)
  }
  const context = page.context()
  context.on('request', watch)
  const release = () => request.post(`${provider}/fixture/release`)

  return {
    email: process.env.NATIVE_CHAT_TEST_EMAIL,
    password: process.env.NATIVE_CHAT_TEST_PASSWORD,
    room,
    answer,
    async submit(composer) {
      const admitted = page.waitForResponse(response => new URL(response.url()).pathname === messageUrl
        && response.request().method() === 'POST' && response.status() === 201)
      // Unlike the Python fixture, the text round need not render a partial
      // token. Hold the external provider until the public activity has
      // observed the outstanding native request.
      const running = page.waitForResponse(async response => {
        if (new URL(response.url()).pathname !== activityUrl || response.status() !== 200) return false
        const body = await response.json().catch(() => null)
        return body?.items.some(item => ['FROZEN', 'CLAIMED', 'RUNNING'].includes(item.status) && !item.response_only)
      })
      await composer.fill(question)
      await composer.press('Enter')
      const submitted = await (await admitted).json()
      expect(submitted).toMatchObject({ room_id: room, text: question, direction: 'inbound', status: 'admitted' })
      await running
      await expect.poll(async () => (await providerState()).calls).toBe(1)
      await expect(page.locator('.message-row').filter({ hasText: answer })).toHaveCount(0)
      const durable = page.waitForResponse(async response => {
        if (new URL(response.url()).pathname !== messageUrl
            || response.request().method() !== 'GET' || response.status() !== 200) return false
        const body = await response.json().catch(() => null)
        return body?.items.some(message => message.direction === 'outbound'
          && message.reply_to === submitted.external_id && message.text === answer)
      })
      expect((await release()).status()).toBe(204)
      const { items } = await (await durable).json()
      return items.find(message => message.direction === 'outbound' && message.text === answer).id
    },
    async verify() {
      expect(applicationFixtures).toEqual([])
      expect(await providerState()).toMatchObject({
        calls: 1, model: 'gpt-4o-synthetic-browser-composer', toolCount: 0,
      })
    },
    async close() {
      context.off('request', watch)
      await release().catch(() => undefined)
    },
  }
}
