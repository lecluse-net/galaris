import { expect, test } from '@playwright/test'
import { documentAttachment as fixture, png, sha256 } from './document-attachment-fixture.mjs'
import { expectApi, openChat, watchApi } from './fixture.mjs'

const provider = 'http://127.0.0.1:19090'
const messages = `/api/chat/rooms/${fixture.roomId}/messages`
const browserEntries = '/api/file-share/browser/entries'
const collection = `document://${fixture.document}/attachments/`

async function prepareAttachments(request) {
  const login = await request.post('/api/auth/login-json', {
    data: { email: process.env.NATIVE_CHAT_TEST_EMAIL, password: process.env.NATIVE_CHAT_TEST_PASSWORD },
  })
  expect(login.status()).toBe(200)
  const headers = { Authorization: `Bearer ${(await login.json()).access_token}` }
  const upload = async (id, name) => {
    const response = await request.post(`/api/documents/${id}/attachments`, {
      headers,
      multipart: { file: { name, mimeType: 'image/png', buffer: png } },
    })
    expect(response.status(), `real Document upload for ${name}`).toBe(201)
    const result = await response.json()
    expect(result).toMatchObject({ name, media_type: 'image/png', size_bytes: png.length })
    return result.id
  }
  const ready = await upload(fixture.document, fixture.imageName)
  await upload(fixture.humanOnly, 'Human-only sensor.png')
  return `${collection}${ready}`
}

function readPath(response, path, query = {}) {
  const url = new URL(response.url())
  return response.request().method() === 'GET' && url.pathname === path
    && Object.entries(query).every(([key, value]) => url.searchParams.get(key) === value)
}

test('a managed Document PNG selected in the real Composer is sent by reference', async ({ page, request }, info) => {
  const seen = watchApi(page)
  const uri = await prepareAttachments(request)
  const expectedImage = { imageCount: 1, imageSha256: sha256(png), calls: 1, toolCount: 0 }
  let published
  try {
    await openChat(page, seen, fixture)
    await test.step('browse only the Agent-authorized attachment collection', async () => {
      const selectedAgent = page.waitForResponse(response => readPath(response, '/api/agents/selection', { scope: 'management' }))
      await page.getByRole('button', { name: 'Add an internal attachment', exact: true }).click()
      const managed = await selectedAgent
      expect(managed.status()).toBe(200)
      const agent = (await managed.json()).find(option => option.label === 'Synthetic Observer')
      expect(agent).toBeDefined()

      const picker = page.getByRole('dialog')
      const rootListing = page.waitForResponse(response => readPath(response, browserEntries,
        { uri: 'document://', management: 'true', agent_id: String(agent.id) }))
      await picker.getByRole('main').getByRole('button', { name: 'Open Documents', exact: true }).click()
      const root = await rootListing
      expect(root.status()).toBe(200)
      const { entries } = await root.json()
      expect(entries.find(entry => entry.uri === `document://${fixture.document}`)).toMatchObject({
        is_collection: false, attachment_collection_uri: collection,
      })
      const humanOnly = entries.find(entry => entry.uri === `document://${fixture.humanOnly}`)
      expect(humanOnly).toBeDefined()
      expect(humanOnly.attachment_collection_uri ?? null).toBeNull()
      await expect(picker.getByRole('button', { name: `Attachments for ${fixture.humanOnlyLabel}`, exact: true })).toHaveCount(0)
      await expect(picker.getByRole('checkbox', { name: `Select ${fixture.documentLabel}`, exact: true })).not.toBeChecked()
      await info.attach('document-picker', { body: await picker.screenshot(), contentType: 'image/png' })

      const listing = page.waitForResponse(response => readPath(response, browserEntries,
        { uri: collection, management: 'true', agent_id: String(agent.id) }))
      await picker.getByRole('button', { name: `Attachments for ${fixture.documentLabel}`, exact: true }).click()
      const attached = await listing
      expect(attached.status()).toBe(200)
      expect((await attached.json()).entries).toEqual([
        expect.objectContaining({ uri, media_type: 'image/png', name: fixture.imageName }),
      ])
      await expect(picker.getByRole('button', { name: 'Select', exact: true })).toBeDisabled()
      await picker.getByRole('button', { name: `Select ${fixture.imageName}`, exact: true }).click()
      await picker.getByRole('button', { name: 'Select', exact: true }).click()
      await expect(picker).toHaveCount(0)
      await expect(page.getByRole('button', { name: `Remove ${fixture.imageName}`, exact: true })).toBeVisible()
    })

    await test.step('publish the existing PNG once and reopen the same receipt', async () => {
      await page.getByPlaceholder('Write a message…', { exact: true }).fill(fixture.question)
      const post = page.waitForResponse(response =>
        response.request().method() === 'POST' && new URL(response.url()).pathname === messages)
      await page.getByRole('button', { name: 'Post', exact: true }).click()
      const response = await post
      expect(response.status()).toBe(201)
      expect(response.request().headers()['content-type']).toMatch(/^application\/json\b/)
      expect(response.request().postDataJSON()).toMatchObject({
        text: fixture.question, text_format: 'composer_with_topic', resource_uris: [uri], draft_file_keys: [],
      })
      published = await response.json()
      expect(published).toMatchObject({ resource_uris: [uri], files: [], is_mine: true })
      expect(seen.some(entry => entry.method === 'POST' && entry.path.endsWith('/attachments'))).toBe(false)

      const readProvider = async () => (await request.get(`${provider}/fixture/state`)).json()
      await expect.poll(readProvider).toMatchObject(expectedImage)
      expect((await request.post(`${provider}/fixture/release`)).status()).toBe(204)
      const timeline = page.locator('.message-timeline')
      await expect(timeline.getByText(fixture.question, { exact: true })).toBeVisible()
      await expect(timeline.getByText(fixture.answer, { exact: true })).toBeVisible()

      const reopened = page.waitForResponse(async response => {
        if (!readPath(response, messages) || response.status() !== 200) return false
        const { items } = await response.json().catch(() => ({}))
        return items?.some(item => item.id === published.id)
      })
      await page.reload()
      const journal = (await (await reopened).json()).items
      expect(journal.find(item => item.id === published.id)).toMatchObject({ resource_uris: [uri], files: [] })
      await expect(timeline.getByText(fixture.answer, { exact: true })).toBeVisible()
      expect(await readProvider()).toMatchObject(expectedImage)
    })

    await test.step('render the persisted PNG in its own Chat bubble', async () => {
      await expectApi(seen, 'GET', `${messages}/${published.id}/previews`)
      await expectApi(seen, 'GET', `${messages}/${published.id}/previews/content`)
      const image = page.locator(`[data-message-id="${published.id}"]`).getByRole('img', { name: fixture.imageName, exact: true })
      await expect(image).toBeVisible()
      await expect(image).toHaveJSProperty('naturalWidth', 6)
    })
  } finally {
    await request.post(`${provider}/fixture/release`).catch(() => undefined)
    await info.attach('api-statuses', { body: JSON.stringify(seen, null, 2), contentType: 'application/json' })
  }
})
