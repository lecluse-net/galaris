import { fixtureClient, loginAccount, seedAccount } from '../account.mjs'
import { createDocument } from '../documents.mjs'
import { test as base, expect } from '@playwright/test'
import { collectPageErrors } from '../page-errors.mjs'
import { fileProvider, seedFileCatalogue } from '../file-catalogue.mjs'

const test = base.extend({ fileProvider })

test('an empty WebDAV catalogue discovers, refreshes and removes a file', async ({ request, fileProvider }) => {
  const account = await seedAccount()
  const agent_id = account.agent_id
  const login = await loginAccount(request, account)
  expect(login.ok()).toBeTruthy()
  const headers = { Authorization: 'Bearer ' + (await login.json()).access_token }
  const { root, uri } = await seedFileCatalogue(request, headers, agent_id, fileProvider, { empty: true })
  const db = fixtureClient()
  await db.connect()
  try {
    // The agent test seed disables Dream, which owns WebDAV traversal.
    await db.query("UPDATE params SET value='true' WHERE name='DREAM_ENABLED'")
    const catalogue = async () => (await db.query(
      "SELECT descriptor->>'etag' AS etag FROM file_catalog_entries WHERE agent_id=$1 AND uri=$2 AND present",
      [agent_id, uri])).rows
    expect(await catalogue()).toEqual([])
    for (const version of ['"v1"', null, '"v2"']) {
      fileProvider.change(version)
      const start = await request.post('/api/file-share/indexing', { headers, data: { agent_id, root_uri: root } })
      expect(start.ok(), await start.text()).toBeTruthy()
      const { id } = await start.json()
      await expect.poll(async () => {
        const progress = await request.get('/api/file-share/indexing', { headers, params: { agent_id } })
        const run = (await progress.json()).runs.find(row => row.id === id)
        return [run?.status, run?.scanned, run?.error_type]
      }).toEqual(['success', version === null ? 0 : 1, null])
      if (version === null) {
        // A provider can hide a file after a permission change. Neither
        // an empty listing nor a live 404 confirms a deletion.
        const info = await request.get('/api/file-share/browser/info', { headers, params: { agent_id, uri } })
        expect(info.status()).toBe(404)
      }
      expect(await catalogue()).toEqual([{ etag: version ?? '"v1"' }])
    }
    const remove = await request.delete('/api/file-share/browser/entry', { headers, params: { agent_id, uri, recursive: false } })
    expect(remove.ok(), await remove.text()).toBeTruthy()
    await expect.poll(catalogue).toEqual([])
  } finally {
    try {
      await db.query("UPDATE params SET value='false' WHERE name='DREAM_ENABLED'")
    } finally {
      await db.end()
    }
  }
})

test('Memory 3D attachment thumbnail persists across document reopening in the assembled app', async ({ page, request }) => {
  const errors = collectPageErrors(page)
  const fixture = await seedAccount()
  const refresh = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
  await page.goto('/user/login')
  await refresh
  await page.locator('input[type=email]').fill(fixture.email)
  await page.locator('input[type=password]').fill(fixture.password)
  const authentication = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
  await page.locator('button[type=submit]').click()
  const session = await (await authentication).json()
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  const headers = { Authorization: `Bearer ${session.access_token}`, 'X-Editorial-Profile-Version': '1' }
  const created = await createDocument(request, { headers, data: {
    owner_agent_id: fixture.agent_id, title: 'Synthetic 3D document', payload: { text: '<p>Synthetic geometry</p>' },
  } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const document = await created.json()
  const uploaded = await request.post(`/api/documents/${document.id}/attachments?actor_agent_id=${fixture.agent_id}`, {
    headers, multipart: { file: { name: 'triangle.obj', mimeType: 'model/obj',
      buffer: Buffer.from('v -1 -1 0\nv 1 -1 0\nv 0 1 0\nf 1 2 3\n') } },
  })
  expect(uploaded.ok(), await uploaded.text()).toBeTruthy()
  const attachment = await uploaded.json()
  let downloads = 0
  page.on('request', request => {
    if (new URL(request.url()).pathname === `/api/documents/${document.id}/attachments/${attachment.id}`) downloads++
  })
  const path = `/documents?document_id=${document.id}`
  await errors.settle()
  await page.goto(path)
  const image = page.locator('.model3d-thumbnail img')
  await page.locator('.model3d-thumbnail').scrollIntoViewIfNeeded()
  await expect(image).toBeVisible()
  await expect.poll(() => image.evaluate(element => element.naturalWidth)).toBeGreaterThan(0)
  const first = await image.evaluate(async element => Array.from(new Uint8Array(await (await fetch(element.src)).arrayBuffer())))
  await errors.settle()
  // Fully close the document before reopening it. An intermediate application
  // screen would start its own deferred previews during the next navigation.
  await page.goto('about:blank')
  await expect(image).toHaveCount(0)
  await page.goto(path)
  await page.locator('.model3d-thumbnail').scrollIntoViewIfNeeded()
  await expect(image).toBeVisible()
  const second = await image.evaluate(async element => Array.from(new Uint8Array(await (await fetch(element.src)).arrayBuffer())))
  expect(second).toEqual(first)
  expect(downloads).toBe(0)
  await errors.settle()
  expect(errors()).toEqual([])
})

for (const width of [1440, 390]) {
  test(`Memory file locations use real thumbnails, downloads and previews at ${width}px`, async ({ page, request, fileProvider }, testInfo) => {
    await page.setViewportSize({ width, height: 900 })
    const errors = collectPageErrors(page)
    const fixture = await seedAccount()
    const refresh = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
    await page.goto('/user/login')
    await refresh
    await page.locator('input[type=email]').fill(fixture.email)
    await page.locator('input[type=password]').fill(fixture.password)
    const authentication = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
    await page.locator('button[type=submit]').click()
    const session = await (await authentication).json()
    Object.assign(fixture, await seedFileCatalogue(request, { Authorization: `Bearer ${session.access_token}` }, fixture.agent_id, fileProvider))
    await expect(page.locator('input[type=password]')).toHaveCount(0)
    await errors.settle()
    await page.goto(`/memory?agent=${fixture.agent_id}`)
    if (width < 1024) await page.addLocatorHandler(page.locator('.q-drawer__backdrop'), backdrop => backdrop.click({ position: { x: 380, y: 150 } }), { times: 1 })
    await page.getByText('synthetic.png', { exact: true }).click()
    const detail = page.getByRole('dialog').filter({ has: page.getByRole('tab', { name: 'Liens et relations', exact: true }) })
    await detail.getByRole('tab', { name: 'Liens et relations', exact: true }).click()
    for (const uri of fixture.file_uris) await expect(detail.getByText(uri, { exact: true }).last()).toBeVisible()
    await detail.getByRole('tab', { name: 'Mémoire', exact: true }).click()
    const card = detail.locator('.resource-preview-card').filter({ has: page.getByText('synthetic.png', { exact: true }) })
    await card.scrollIntoViewIfNeeded()
    const image = card.getByRole('img', { name: 'synthetic.png', exact: true })
    await expect(image).toBeVisible()
    await expect.poll(() => image.evaluate(element => element.naturalWidth)).toBeGreaterThan(0)
    await card.getByRole('button', { name: 'Ouvrir l’aperçu de synthetic.png', exact: true }).first().click()
    const viewer = page.getByRole('dialog', { name: 'Ouvrir l’aperçu de synthetic.png', exact: true })
    await expect.poll(() => viewer.getByRole('img', { name: 'synthetic.png', exact: true }).evaluate(element => element.naturalWidth)).toBe(160)
    const downloaded = page.waitForEvent('download')
    await viewer.getByRole('button', { name: 'Télécharger synthetic.png', exact: true }).click()
    const chunks = []
    for await (const chunk of await (await downloaded).createReadStream()) chunks.push(chunk)
    const source = await request.get(`/api/file-share/items/${fixture.file_item_id}/resources?agent_id=${fixture.agent_id}`, { headers: { Authorization: `Bearer ${session.access_token}` } })
    expect(source.ok(), await source.text()).toBeTruthy()
    const locations = await source.json()
    const memory = await request.get(`/api/memory/items/${fixture.file_item_id}?agent_id=${fixture.agent_id}`, { headers: { Authorization: `Bearer ${session.access_token}` } })
    expect(memory.ok()).toBeTruthy()
    const node = await memory.json()
    expect(node.file_sha256).toMatch(/^[0-9a-f]{64}$/)
    expect(node.urls.sort()).toEqual([...fixture.file_uris].sort())
    expect(locations[0].uri).toBe(node.primary_url)
    expect(node.metadata.resource_uri).toBeUndefined()
    expect(node.metadata.resource_uris).toBeUndefined()
    const bytes = await request.get(`/api/file-share/items/${fixture.file_item_id}/resources/${locations.find(location => location.name === 'synthetic.png').id}/content?agent_id=${fixture.agent_id}&preview=false`, { headers: { Authorization: `Bearer ${session.access_token}` } })
    expect(bytes.ok(), await bytes.text()).toBeTruthy()
    expect(await bytes.body()).toEqual(fileProvider.png)
    expect(Buffer.concat(chunks)).toEqual(fileProvider.png)
    await viewer.getByRole('button', { name: 'Fermer', exact: true }).click()
    await card.screenshot({ path: testInfo.outputPath('catalogue-thumbnail.png') })
    await detail.getByRole('button', { name: 'Fermer', exact: true }).click()
    await expect(detail).toBeHidden()
    await page.getByText('synthetic.png', { exact: true }).click()
    await card.scrollIntoViewIfNeeded()
    await expect(detail.getByRole('img', { name: 'synthetic.png', exact: true })).toBeVisible()
    await detail.getByRole('button', { name: 'Fermer', exact: true }).click()
    const graphResponse = page.waitForResponse('**/api/memory/graph/roots')
    await page.getByRole('tab', { name: 'Graphe', exact: true }).click()
    const graph = await graphResponse
    expect(graph.ok()).toBeTruthy()
    const roots = await graph.json()
    // The compact 3D response identifies a directory without disclosing its full URI.
    const directory = roots.nodes.find(node => node.node_kind === 'directory' && fixture.directories.includes(node.id))
    expect(directory).toBeDefined()
    await expect(page.locator('.memory-graph__chart--loading')).toHaveCount(0)
    await expect(page.locator('.memory-graph__chart--3d canvas')).toBeVisible()
    await page.getByRole('button', { name: 'Afficher le graphe en plein écran', exact: true }).click()
    const chart = page.locator('.memory-graph__chart--3d')
    await chart.scrollIntoViewIfNeeded()
    let expanded = false
    page.on('response', async response => {
      if (new URL(response.url()).pathname === '/api/memory/graph/expand' && response.ok()) {
        expanded ||= (await response.json()).nodes.some(node => node.id === fixture.file_item_id)
      }
    })
    // Opening a directory focuses its near view and fetches its files;
    // the initial overview only needs the known directories.
    await chart.focus()
    for (let index = 0; index < roots.nodes.length; index++) {
      await page.keyboard.press('ArrowRight')
      if ((await chart.getAttribute('aria-description') ?? '').startsWith(directory.title)) break
    }
    expect((await chart.getAttribute('aria-description') ?? '').startsWith(directory.title)).toBe(true)
    await page.keyboard.press('Enter')
    await expect.poll(() => expanded).toBe(true)
    await detail.getByRole('button', { name: 'Fermer', exact: true }).click()
    await expect(detail).toHaveCount(0)
    const selectFile = async () => {
      await chart.focus()
      await page.keyboard.press('Home')
      await expect.poll(async () => {
        await chart.focus()
        for (let index = 0; index < 10; index++) {
          await page.keyboard.press('ArrowRight')
          if (/^synthetic\.png(?: |$)/.test(await chart.getAttribute('aria-description') ?? '')) return true
        }
        return false
      }).toBe(true)
      await chart.focus()
      await page.keyboard.press('Enter')
      await expect(detail.getByRole('img', { name: 'synthetic.png', exact: true })).toBeVisible()
      await detail.getByRole('button', { name: 'Fermer', exact: true }).click()
      await expect(detail).toHaveCount(0)
    }
    await selectFile()
    await page.getByRole('button', { name: 'Quitter le plein écran', exact: true }).click()
    const reloaded = page.waitForResponse('**/api/memory/graph/roots')
    await page.getByRole('button', { name: 'Recharger le graphe', exact: true }).click()
    expect((await reloaded).ok()).toBeTruthy()
    await expect(page.locator('.memory-graph__chart--loading')).toHaveCount(0)
    await page.getByRole('button', { name: 'Afficher le graphe en plein écran', exact: true }).click()
    await selectFile()
    await page.getByRole('button', { name: 'Quitter le plein écran', exact: true }).click()
    await errors.settle()
    expect(errors()).toEqual([])
  })
}

for (const width of [1440, 390]) {
  test(`File preferences load real indexing, reopen and reject excluded roots at ${width}px`, async ({ page, request }, testInfo) => {
    await page.setViewportSize({ width, height: 900 })
    const errors = collectPageErrors(page)
    const fixture = await seedAccount()
    const refresh = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
    await errors.settle()
    await page.goto('/user/login')
    await refresh
    await page.locator('input[type=email]').fill(fixture.email)
    await page.locator('input[type=password]').fill(fixture.password)
    const authentication = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
    await page.locator('button[type=submit]').click()
    await authentication
    await expect(page.locator('input[type=password]')).toHaveCount(0)
    await errors.settle()
    await page.goto(`/dream?agent=${fixture.agent_id}`)
    if (width < 1024) await page.addLocatorHandler(page.locator('.q-drawer__backdrop'), backdrop => backdrop.click({ position: { x: 380, y: 150 } }), { times: 1 })
    await expect(page.getByRole('tab', { name: 'Suivi', exact: true })).toHaveAttribute('aria-selected', 'true')
    await expect(page.getByLabel('Racine source (URI)')).toHaveCount(0)
    await expect(page.locator('.dream-history-card')).toHaveCount(0)
    await page.screenshot({ path: testInfo.outputPath('dream-tracking.png'), animations: 'disabled' })
    await page.getByRole('tab', { name: 'Historique', exact: true }).click()
    await expect(page.locator('.dream-history-card')).toBeVisible()
    await page.screenshot({ path: testInfo.outputPath('dream-history.png'), animations: 'disabled' })
    const progress = page.waitForResponse(response => new URL(response.url()).pathname === '/api/file-share/indexing')
    await page.goto('/params')
    await page.locator('.preferences-menu-grid__link[href="/params/files"]').press('Enter')
    expect((await progress).status()).toBe(200)
    await expect(page.getByText('Aucun parcours pour cet agent.')).toBeVisible()
    await page.getByLabel('Racine source (URI)').fill('document://')
    const rejection = page.waitForResponse(response => new URL(response.url()).pathname === '/api/file-share/indexing' && response.request().method() === 'POST')
    await page.getByRole('button', { name: 'Indexer maintenant', exact: true }).click()
    expect((await rejection).status()).toBe(403)
    await expect(page.getByText('L’indexation n’a pas pu être chargée ou modifiée.')).toBeVisible()
    await page.getByRole('button', { name: 'Réessayer', exact: true }).click()
    await expect(page.getByText('L’indexation n’a pas pu être chargée ou modifiée.')).toHaveCount(0)
    await page.screenshot({ path: testInfo.outputPath('file-preferences.png'), animations: 'disabled' })
    await page.getByRole('link', { name: 'Retour', exact: true }).click()
    await page.locator('.preferences-menu-grid__link[href="/params/files"]').click()
    await expect(page.getByText('Aucun parcours pour cet agent.')).toBeVisible()
    await page.goto(`/memory?agent=${fixture.agent_id}`)
    await expect(page.getByText('Indexation des fichiers', { exact: true })).toHaveCount(0)
    await errors.settle()
    expect(errors()).toEqual([])
  })
}
