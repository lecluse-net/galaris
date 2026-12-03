import { createHash } from 'node:crypto'
import { readFile } from 'node:fs/promises'
import { test, expect } from '@playwright/test'
import { notificationPrompt } from '../notification-prompt.mjs'
import { loginPluginOwner, qualificationEditor } from '../plugin-release-fixture.mjs'

const { code, label, originalDigest } = qualificationEditor
const details = `/api/plugins/${code}`
const archiveFile = version => `/plugin-fixtures/qualification-${version}.zip`
const importLabel = /^(Import a plugin|Importer un plugin)$/
const uninstallLabel = /^(Uninstall|Retirer|Désinstaller)$/

async function login(page, email) {
  await page.addLocatorHandler(notificationPrompt(page), async prompt => {
    await prompt.getByRole('button', { name: /^(Later|Not now|Plus tard)$/ }).click()
  })
  return loginPluginOwner(page, { email, password: process.env.NATIVE_CHAT_TEST_PASSWORD })
}

test('signed documentary plugin lifecycle keeps the selected release when a candidate fails', async ({ browser, page, request, baseURL }) => {
  test.setTimeout(120_000)
  const { releases } = JSON.parse(await readFile('/plugin-fixtures/metadata.json', 'utf8'))
  const apiFixtures = []
  const watch = context => context.on('request', outgoing => {
    const path = new URL(outgoing.url()).pathname
    if (path === '/api/__test' || path.startsWith('/api/__test/')) apiFixtures.push(path)
  })
  expect(releases['1.0.0'].digest).toBe(originalDigest)
  watch(page.context())
  const token = await login(page, process.env.NATIVE_CHAT_TEST_EMAIL)
  const headers = { Authorization: `Bearer ${token}` }
  await page.goto('/plugin')
  const card = page.getByRole('article', { name: label })
  const activation = card.getByRole('switch')
  const moduleUrl = version => `/api/plugins/assets/${releases[version].digest}/${code}.mjs`
  const originalModule = moduleUrl('1.0.0')

  function nextPost(path) {
    return page.waitForResponse(response => new URL(response.url()).pathname === path
      && response.request().method() === 'POST')
  }

  async function importRelease(version) {
    await page.getByRole('button', { name: importLabel }).click()
    const dialog = page.getByRole('dialog', { name: importLabel })
    const previewed = nextPost('/api/plugins/preview')
    await dialog.locator('input[type=file]').setInputFiles(archiveFile(version))
    const preview = await previewed
    expect(preview.status(), await preview.text()).toBe(200)
    const report = await preview.json()
    expect(report).toMatchObject({
      digest: releases[version].digest, compatibility: 'supported',
      manifest: { code, version },
    })
    const installed = nextPost('/api/plugins/install')
    await dialog.getByRole('button', { name: /^(Install|Installer)$/ }).click()
    const receipt = await installed
    expect(receipt.status(), await receipt.text()).toBe(200)
    expect(await receipt.json()).toMatchObject({
      digest: report.digest, host_identity: report.host_identity,
      installed: true, selected: false, active: false, forced: false,
    })
    await expect(dialog).toHaveCount(0)
    return report.host_identity
  }

  async function selectRelease(version) {
    const heading = card.getByText(`${code} · ${version}`, { exact: true })
    if (await heading.isVisible()) return
    const dropdown = card.getByRole('combobox', { name: 'Version', exact: true })
    const history = card.getByRole('button', { name: /Versions et historique|Releases and history/i })
    // Installing another release can leave the already open history snapshot
    // unchanged when the active inventory row is still the same release.
    if (await dropdown.isVisible()) {
      await history.click()
      await expect(dropdown).toBeHidden()
    }
    const refreshed = page.waitForResponse(response => new URL(response.url()).pathname === details
      && response.request().method() === 'GET' && response.status() === 200)
    await history.click()
    await refreshed
    await dropdown.click()
    const prefix = version.replaceAll('.', '\\.')
    const option = page.getByRole('option', { name: new RegExp(`^${prefix} ·`) })
    await expect(option).toBeVisible()
    await option.click()
    await expect(heading).toBeVisible()
  }

  async function changeRelease(version, operation) {
    await expect(activation).toBeVisible()
    const changed = nextPost(`${details}/${version}/${operation}`)
    await activation.click()
    return changed
  }

  async function assertActive(versions) {
    const inventory = await request.get(details, { headers })
    expect(inventory.ok(), await inventory.text()).toBeTruthy()
    expect((await inventory.json()).releases.filter(release => release.active).map(release => release.manifest.version))
      .toEqual(versions)
    const catalogue = await request.get('/api/documents/formats', { headers })
    expect(catalogue.ok(), await catalogue.text()).toBeTruthy()
    const formats = (await catalogue.json()).filter(format => format.code === code)
    if (versions.length) expect(formats).toEqual([expect.objectContaining({ plugin_editor: expect.objectContaining({ module_url: originalModule }) })])
    else expect(formats).toEqual([])
  }

  const hostIdentity = await importRelease('1.0.0')
  await expect(activation).toHaveAttribute('aria-checked', 'false')
  expect((await request.get(originalModule)).status()).toBe(404)
  const activated = await changeRelease('1.0.0', 'activate')
  expect(activated.status(), await activated.text()).toBe(200)
  await expect(activation).toHaveAttribute('aria-checked', 'true')
  await assertActive(['1.0.0'])
  const module = await request.get(originalModule)
  expect(module.status()).toBe(200)
  expect(createHash('sha256').update(await module.body()).digest('hex')).toBe(releases['1.0.0'].frontend_sha256)
  expect(await page.evaluate(async url => typeof (await import(url)).createFormat, originalModule)).toBe('function')

  const reader = await browser.newContext({ baseURL, locale: 'en-US' })
  watch(reader)
  try {
    const readerPage = await reader.newPage()
    const readerToken = await login(readerPage, 'native-plugin-reader@example.com')
    const readerHeaders = { Authorization: `Bearer ${readerToken}` }
    await readerPage.goto('/plugin')
    const readerCard = readerPage.getByRole('article', { name: label })
    await expect(readerCard.getByRole('switch')).toHaveAttribute('aria-disabled', 'true')
    await expect(readerPage.getByRole('button', { name: importLabel })).toHaveCount(0)
    const denied = await request.post(`${details}/1.0.0/deactivate`, {
      headers: readerHeaders, data: { host_identity: hostIdentity },
    })
    expect(denied.status()).toBe(403)
    expect((await request.post('/api/plugins/preview', {
      headers: readerHeaders,
      multipart: { file: {
        name: 'qualification-2.0.0.zip', mimeType: 'application/zip',
        buffer: await readFile(archiveFile('2.0.0')),
      } },
    })).status()).toBe(403)
    await assertActive(['1.0.0'])
  } finally {
    await reader.close()
  }

  for (const version of ['2.0.0', '3.0.0']) {
    await importRelease(version)
    await selectRelease(version)
    const refused = await changeRelease(version, 'activate')
    expect(refused.status(), await refused.text()).toBe(409)
    expect(await refused.json()).toEqual({ detail: 'activation_error' })
    await expect(card.getByRole('alert')).toContainText(/previous selection is preserved|sélection précédente est conservée/i)
    expect((await request.get(moduleUrl(version))).status()).toBe(404)
    expect((await request.get(originalModule)).status()).toBe(200)
    await assertActive(['1.0.0'])
  }

  await selectRelease('1.0.0')
  const deactivated = await changeRelease('1.0.0', 'deactivate')
  expect(deactivated.ok(), await deactivated.text()).toBeTruthy()
  await assertActive([])
  expect((await request.get(originalModule)).status()).toBe(404)
  await card.getByRole('button', { name: uninstallLabel }).click()
  const removed = nextPost(`${details}/1.0.0/remove`)
  await page.getByRole('dialog', { name: uninstallLabel }).getByRole('button', { name: uninstallLabel }).click()
  const removal = await removed
  expect(removal.ok(), await removal.text()).toBeTruthy()
  expect(await removal.json()).toMatchObject({ installed: false, digest: originalDigest })

  await importRelease('1.0.0')
  // Verify the reinstalled release from a fresh inventory, independently of
  // the history snapshot that was open during withdrawal.
  await page.reload()
  await selectRelease('1.0.0')
  const reactivated = await changeRelease('1.0.0', 'activate')
  expect(reactivated.ok(), await reactivated.text()).toBeTruthy()
  await assertActive(['1.0.0'])
  expect((await request.get(originalModule)).status()).toBe(200)
  expect(apiFixtures).toEqual([])
})
