import { expect, test } from '@playwright/test'
import { documentAttachment as fixture, png, sha256 } from './document-attachment-fixture.mjs'
import { signIn, watchApi } from './fixture.mjs'

const documentUri = `document://${fixture.document}`
const collectionUri = `${documentUri}/attachments/`
const leafBytes = Buffer.from('<p>Synthetic shared sensor source.</p>')

function calls(response, path, uri) {
  const parsed = new URL(response.url())
  return response.request().method() === 'GET' && parsed.pathname === path
    && (uri === undefined || parsed.searchParams.get('uri') === uri)
}

async function managedAgent(page) {
  await signIn(page, watchApi(page))
  const selection = page.waitForResponse(response => calls(response, '/api/agents/selection'))
  await page.goto('/files')
  const agent = (await (await selection).json()).find(option => option.label === 'Synthetic Observer')
  expect(agent).toBeDefined()
  return agent
}

test('Files downloads the real Document from its leaf action', async ({ page }) => {
  const agent = await managedAgent(page)
  await page.getByRole('button', { name: `Browse files for ${agent.label}`, exact: true }).click()
  await page.getByRole('main').getByRole('button', { name: 'Open Documents', exact: true }).click()
  const document = page.locator('.file-main').getByRole('button', { name: `Open ${fixture.documentLabel}`, exact: true })
  await expect(document).toBeVisible()

  await document.click({ button: 'right' })
  const download = page.waitForEvent('download').catch(error => error)
  const leaf = page.waitForResponse(response => calls(response, '/api/file-share/browser/content', documentUri))
  await page.getByRole('menuitem', { name: 'Download', exact: true }).click()
  const downloaded = await leaf
  expect(downloaded.status()).toBe(200)
  expect(downloaded.headers()['content-type']).toBe('text/html; charset=utf-8')
  expect(await downloaded.body()).toEqual(leafBytes)
  const artifact = await download
  if (artifact instanceof Error) throw artifact
  const chunks = []
  for await (const chunk of await artifact.createReadStream()) chunks.push(chunk)
  expect(Buffer.concat(chunks)).toEqual(leafBytes)
})

test('Files reopens its retained PNG without listing it as active', async ({ page }) => {
  const asset = process.env.NATIVE_DOCUMENT_FILES_ATTACHMENT
  expect(asset).toMatch(/^[a-f0-9-]{36}$/)
  const retained = `${collectionUri}${asset}`
  const agent = await managedAgent(page)
  for (let reopen = 0; reopen < 2; reopen += 1) {
    const info = page.waitForResponse(response => calls(response, '/api/file-share/browser/info', retained))
    const content = page.waitForResponse(response => calls(response, '/api/file-share/browser/content', retained))
    const listing = page.waitForResponse(response => calls(response, '/api/file-share/browser/entries', collectionUri))
    if (reopen === 0) {
      await page.goto(`/files?agent_id=${agent.id}&uri=${encodeURIComponent(retained)}`)
    } else {
      await page.reload()
    }
    expect((await info).status()).toBe(200)
    expect((await (await listing).json()).entries).toEqual([])
    const received = await content
    expect(received.status()).toBe(200)
    expect(received.headers()['content-type']).toBe('image/png')
    expect(received.headers()['cache-control']).toBe('private, no-store')
    expect(sha256(await received.body())).toBe(sha256(png))
    const image = page.getByRole('dialog').getByRole('img', { name: fixture.imageName, exact: true })
    await expect(image).toBeVisible()
    await expect(image).toHaveJSProperty('naturalWidth', 6)
  }
})
