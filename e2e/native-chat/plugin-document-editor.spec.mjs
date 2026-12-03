import { createHash } from 'node:crypto'
import { readFile } from 'node:fs/promises'
import { test, expect } from '@playwright/test'
import { notificationPrompt } from '../notification-prompt.mjs'
import { loginPluginOwner } from '../plugin-release-fixture.mjs'

const initial = 'Original qualification content'
const replacement = 'Updated qualification source after browser edit'
const sha256 = bytes => createHash('sha256').update(bytes).digest('hex')

async function login(page, email) {
  await page.addLocatorHandler(notificationPrompt(page), async prompt => {
    await prompt.getByRole('button', { name: /^(Later|Not now|Plus tard)$/ }).click()
  })
  return loginPluginOwner(page, { email, password: process.env.NATIVE_CHAT_TEST_PASSWORD })
}

test('a signed WASM document can be edited in the browser without losing its retained source', async ({ browser, page, request, baseURL }, testInfo) => {
  test.setTimeout(120_000)
  const { editable } = JSON.parse(await readFile('/plugin-fixtures/metadata.json', 'utf8'))
  const { code, version, digest, label } = editable
  const trace = []
  const fixtureRequests = []
  const watch = context => context.on('request', outgoing => {
    const path = new URL(outgoing.url()).pathname
    if (path === '/api/__test' || path.startsWith('/api/__test/')) fixtureRequests.push(path)
  })
  const observed = (method, path) => page.waitForResponse(response => new URL(response.url()).pathname === path
    && response.request().method() === method)
  async function checked(stage, response, status) {
    trace.push({ stage, status: response.status(), ...(response.status() === status ? {} : { diagnostic: await response.text() }) })
    expect(response.status(), stage).toBe(status)
    return response
  }

  watch(page.context())
  try {
    const token = await login(page, process.env.NATIVE_CHAT_TEST_EMAIL)
    const headers = { Authorization: `Bearer ${token}` }
    const owner = await checked('authenticated account', await request.get('/api/auth/me', { headers }), 200)
    const { id: ownerId } = await owner.json()
    await page.goto('/plugin')
    const labelImport = /^(Import a plugin|Importer un plugin)$/
    await page.getByRole('button', { name: labelImport }).click()
    const dialog = page.getByRole('dialog', { name: labelImport })
    const previewed = observed('POST', '/api/plugins/preview')
    await dialog.locator('input[type=file]').setInputFiles('/plugin-fixtures/qualification-editable.zip')
    const preview = await checked('signed archive preview', await previewed, 200)
    const report = await preview.json()
    expect(report).toMatchObject({ digest, compatibility: 'supported', manifest: { code, version } })
    const installed = observed('POST', '/api/plugins/install')
    await dialog.getByRole('button', { name: /^(Install|Installer)$/ }).click()
    const install = await checked('signed release installed but inactive', await installed, 200)
    expect(await install.json()).toMatchObject({ digest, installed: true, active: false, forced: false })
    await expect(dialog).toHaveCount(0)
    const card = page.getByRole('article', { name: label })
    const activation = card.getByRole('switch')
    await expect(activation).toHaveAttribute('aria-checked', 'false')
    const moduleUrl = `/api/plugins/assets/${digest}/${code}.mjs`
    expect((await request.get(moduleUrl)).status()).toBe(404)
    const changed = observed('POST', `/api/plugins/${code}/${version}/activate`)
    await activation.click()
    await checked('the signed codec and browser editor activate', await changed, 200)
    await expect(activation).toHaveAttribute('aria-checked', 'true')

    const catalogue = await checked('activated document format visible', await request.get('/api/documents/formats', { headers }), 200)
    expect(await catalogue.json()).toContainEqual(expect.objectContaining({
      code, plugin_editor: expect.objectContaining({ module_url: moduleUrl }),
    }))
    const module = await checked('activated browser editor served', await request.get(moduleUrl), 200)
    expect(sha256(await module.body())).toBe(editable.frontend_sha256)
    expect(await page.evaluate(async url => typeof (await import(url)).createFormat, moduleUrl)).toBe('function')

    // The historical browser journey provisions the fixture with this same public
    // create endpoint. Its content must be initialized by the candidate, not SQL.
    const created = await checked('provision a private document of the activated format', await request.post('/api/documents', {
      headers, data: { owner_kind: 'user', owner_id: ownerId, title: 'Synthetic editable signed note', document_format: code },
    }), 201)
    const { id, revision } = await created.json()
    expect(revision).toBe(1)
    const document = `/api/documents/${id}`
    const source = `${document}/source`
    const original = await checked('initial immutable source', await request.get(`${source}?revision=1`, { headers }), 200)
    expect(sha256(await original.body())).toBe(editable.initial_sha256)
    expect(await original.text()).toBe(initial)

    await page.goto(`/documents?document_id=${id}`)
    const field = page.getByRole('textbox', { name: 'Qualification source' })
    const save = page.getByRole('button', { name: 'Save qualification source' })
    await expect(field).toHaveValue(initial)
    await expect(field).toBeEditable()
    await field.fill(replacement)
    const saved = observed('PATCH', document)
    await save.click()
    const receipt = await checked('browser editor saves against the current revision', await saved, 200)
    expect(receipt.request().postDataJSON()).toMatchObject({
      expected_revision: 1, payload: { base64: Buffer.from(replacement).toString('base64') },
    })
    expect(await receipt.json()).toMatchObject({ id, revision: 2 })
    await expect(page.getByText('Qualification source saved')).toBeVisible()
    await page.reload()
    await expect(field).toHaveValue(replacement)

    const reader = await browser.newContext({ baseURL, locale: 'en-US' })
    watch(reader)
    try {
      const readerToken = await login(await reader.newPage(), 'native-plugin-reader@example.com')
      const denied = await checked('private binary source is denied to a separate reader', await request.get(source, {
        headers: { Authorization: `Bearer ${readerToken}` },
      }), 403)
      expect(await denied.text()).not.toContain(replacement)
    } finally {
      await reader.close()
    }

    const gone = observed('POST', `/api/plugins/${code}/${version}/deactivate`)
    await page.goto('/plugin')
    await activation.click()
    await checked('deactivate the selected signed release', await gone, 200)
    const uninstallLabel = /^(Uninstall|Retirer|Désinstaller)$/
    const removed = observed('POST', `/api/plugins/${code}/${version}/remove`)
    await card.getByRole('button', { name: uninstallLabel }).click()
    await page.getByRole('dialog', { name: uninstallLabel }).getByRole('button', { name: uninstallLabel }).click()
    await checked('remove the signed release', await removed, 200)
    expect((await request.get(moduleUrl)).status()).toBe(404)
    await checked('writing stops when the signed codec is withdrawn', await request.patch(document, {
      headers: { ...headers, 'X-Editorial-Profile-Version': '1' },
      data: { expected_revision: 2, payload: { base64: Buffer.from(initial).toString('base64') } },
    }), 409)
    const current = await checked('current source survives plugin removal', await request.get(source, { headers }), 200)
    const retained = await checked('retained revision survives plugin removal', await request.get(`${source}?revision=1`, { headers }), 200)
    expect(await current.text()).toBe(replacement)
    expect(await retained.text()).toBe(initial)
  } finally {
    await testInfo.attach('real endpoint trace', { body: JSON.stringify({ trace, fixtureRequests }), contentType: 'application/json' })
    expect(fixtureRequests).toEqual([])
  }
})
