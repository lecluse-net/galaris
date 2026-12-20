import { seedAccount } from '../account.mjs'
import { test, expect } from '@playwright/test'
import { loginPluginOwner, qualificationEditor, signedEditor } from '../plugin-release-fixture.mjs'

test('a broken signed update preserves the browser editor and its saved bytes', async ({ page, request }) => {
  const token = await loginPluginOwner(page, await seedAccount())
  const headers = { Authorization: `Bearer ${token}`, 'X-Editorial-Profile-Version': '1' }
  const account = await request.get('/api/auth/me', { headers })
  expect(account.ok(), await account.text()).toBeTruthy()
  const { id: userId } = await account.json()

  async function install(version) {
    const file = { name: "qualification.zip", mimeType: "application/zip", buffer: signedEditor(version) }
    const preview = await request.post('/api/plugins/preview', { headers, multipart: { file } })
    expect(preview.ok(), await preview.text()).toBeTruthy()
    const { digest, host_identity } = await preview.json()
    const stored = await request.post('/api/plugins/install', { headers, multipart: { file, digest, host_identity } })
    expect(stored.ok(), await stored.text()).toBeTruthy()
    expect((await stored.json()).active).toBe(false)
    return host_identity
  }

  const { code, label } = qualificationEditor
  const original = await install('1.0.0')
  await page.goto('/plugin')
  const card = page.getByRole('article', { name: label })
  const activation = card.getByRole('switch')
  await expect(activation).toHaveAttribute('aria-checked', 'false')
  await activation.click()
  await expect(activation).toHaveAttribute('aria-checked', 'true')
  const created = await request.post('/api/documents', { headers, data: {
    owner_kind: 'user', owner_id: userId, title: 'Synthetic release document', document_format: code,
  } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const { id } = await created.json()
  const document = `/api/documents/${id}`
  const base64 = await page.evaluate(() => document.createElement("canvas").toDataURL("image/png").split(",")[1])
  const png = Buffer.from(base64, "base64")
  const visible = () => expect(page.getByText(`Qualification PNG ${png.length}`, { exact: true }).first()).toBeVisible()
  const edited = await request.patch(document, { headers, data: { expected_revision: 1,
    payload: { base64 } } })
  expect(edited.ok(), await edited.text()).toBeTruthy()
  await page.goto(`/documents?document_id=${id}`)
  await visible()

  const broken = { name: "broken.zip", mimeType: "application/zip", buffer: signedEditor("2.0.0", "unknown") }
  const failure = await request.post("/api/plugins/preview", { headers, multipart: { file: broken } })
  expect(failure.status()).toBe(422)
  expect((await failure.json()).detail).toBe("invalid_bundle")
  await page.reload()
  await visible()

  for (const operation of ['deactivate', 'remove']) {
    const result = await request.post(`/api/plugins/${code}/1.0.0/${operation}`, {
      headers, data: { host_identity: original },
    })
    expect(result.ok(), await result.text()).toBeTruthy()
  }
  expect(await (await request.get(`${document}/source`, { headers })).body()).toEqual(png)
  expect((await (await request.get(`${document}/source?revision=1`, { headers })).body()).subarray(0, 8)).toEqual(png.subarray(0, 8))
  await install('1.0.0')
  await page.goto('/plugin')
  await activation.click()
  await expect(activation).toHaveAttribute('aria-checked', 'true')
  await page.goto(`/documents?document_id=${id}`)
  await visible()
})
