import { test, expect, mount, jsonRoute } from './fixtures.mjs'

const uri = 'file://00000000-0000-4000-8000-000000000001'
const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR4nGP8/x8AAwMCAHwG0LwAAAAASUVORK5CYII=', 'base64')

test('a pasted task image keeps its authorized preview when the chat draft reopens', async ({ page }) => {
  const file = uri.slice(7)
  await jsonRoute(page, '**/api/chat/emojis/frequent', { items: [] })
  await jsonRoute(page, '**/api/file-share/browser/schemes?*', [])
  await jsonRoute(page, '**/api/project/attachments/' + file, {
    task_id: 8, id: file, name: 'Source.png', media_type: 'image/png', size_bytes: png.length,
  })
  await page.route('**/api/project/8/attachments/' + file, route => route.fulfill({ contentType: 'application/octet-stream', body: png }))
  const wrongProvider = []
  await page.route('**/api/file-share/browser/content?*', route => {
    wrongProvider.push(route.request().url())
    return route.fulfill({ status: 404 })
  })
  const options = { props: { roomId: 'room-a', agentId: 7, sending: false }, privileges: ['PROJECT_ACCESS', 'FILE_ACCESS'] }
  await mount(page, 'app/chat/components/Composer.vue', options)
  await page.getByRole('button', { name: 'Add an internal attachment' }).click()
  await page.getByRole('textbox', { name: 'Paste a file or link' }).fill(uri)
  await page.getByRole('button', { name: 'Attach', exact: true }).click()
  for (const reopen of [false, true]) {
    if (reopen) await mount(page, 'app/chat/components/Composer.vue', options)
    await expect(page.locator('.attachment-list img')).toHaveJSProperty('naturalWidth', 1)
    await page.getByRole('button', { name: 'Open preview of Source.png' }).press('Enter')
    await expect(page.getByRole('img', { name: 'Source.png' })).toHaveJSProperty('naturalWidth', 1)
    await page.keyboard.press('Escape')
  }
  expect(wrongProvider).toEqual([])
})

for (const width of [1440, 390]) test(`process reply presents named values and attached file and document at ${width}px`, async ({ page }, testInfo) => {
  await page.setViewportSize({ width, height: 900 })
  const documentUri = 'document://00000000-0000-4000-8000-000000000002'
  await jsonRoute(page, '**/api/chat/rooms/room-a/speech/status*', { available_agent_ids: [] })
  await jsonRoute(page, '**/api/chat/rooms/room-a/messages/process-result/previews', [
    { uri, kind: 'file', title: 'Process chart.png', media_type: 'image/png', content_format: 'none',
      image_available: false, download_available: true, open_mode: 'inline', metadata: {} },
    { uri: documentUri, kind: 'document', title: 'Process report', media_type: 'text/html',
      content_format: 'html', image_available: false, download_available: false, open_mode: 'dialog', metadata: {} },
  ])
  await page.route('**/api/chat/rooms/room-a/messages/process-result/previews/content?*', route => {
    expect(new URL(route.request().url()).searchParams.get('uri')).toBe(uri)
    return route.fulfill({ contentType: 'image/png', body: png })
  })
  await mount(page, 'app/chat/components/MessageTimeline.vue', { props: {
    roomId: 'room-a', agentId: 7, agentName: 'Synthetic agent', activity: [], liveRound: null,
    messages: [{ id: 'process-result', external_id: 'process-result', room_id: 'room-a', direction: 'outbound',
      text: 'Synthetic report — completed.\n\nReport ready.\n\ncount : 0\nstatus : No discrepancy\nvalid : false\nchart : Process chart.png\nreport : Process report',
      resource_uris: [uri, documentUri], files: [], sender: null, status: 'sent', is_mine: false, created_at: '2026-10-01T12:00:00Z' }],
  } })
  await expect(page.getByText(/count : 0/)).toBeVisible()
  await expect(page.getByText(/status : No discrepancy/)).toBeVisible()
  await expect(page.getByText(/valid : false/)).toBeVisible()
  const image = page.getByRole('img', { name: 'Process chart.png', exact: true })
  await expect(image).toBeVisible()
  await expect(image).toHaveJSProperty('naturalWidth', 1)
  await expect(page.getByText('Process report', { exact: true })).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('process-result.png') })
})

for (const width of [1440, 390]) test(`conversation internal files stay outside text and survive send failure at ${width}px`, async ({ page }, testInfo) => {
  await page.setViewportSize({ width, height: 900 })
  await jsonRoute(page, '**/api/chat/emojis/frequent', { items: [] })
  await jsonRoute(page, '**/api/file-share/browser/schemes?*', [{ scheme: 'file', label: 'Managed files', capabilities: ['list'], native: true }])
  await jsonRoute(page, '**/api/file-share/browser/entries?*', {
    entries: [{ uri, name: 'Synthetic image.png', is_collection: false, media_type: 'image/png', size: png.length, capabilities: ['read', 'info'] }], next_cursor: null, truncated: false,
  })
  await page.route('**/api/file-share/browser/thumbnail?*', route => route.fulfill({ status: 404 }))
  await page.route('**/api/file-share/browser/content?*', route => route.fulfill({ contentType: 'image/png', body: png }))
  await mount(page, 'app/chat/components/Composer.vue', { props: { roomId: 'room-a', agentId: 7, sending: false } })
  const input = page.locator('textarea')
  await page.getByRole('button', { name: 'Add an internal attachment', exact: true }).click()
  if (width < 1024) await page.getByRole('button', { name: 'Show locations', exact: true }).click()
  await page.locator('.file-scheme-label').filter({ hasText: /^Managed files$/ }).click()
  await page.getByRole('button', { name: 'Select Synthetic image.png', exact: true }).click()
  await page.getByRole('button', { name: 'Select', exact: true }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(input).toHaveValue('')
  const removeInternal = page.getByRole('button', { name: 'Remove Synthetic image.png', exact: true })
  await expect(removeInternal).toBeVisible()
  await expect(page.locator('.attachment-list img')).toHaveJSProperty('naturalWidth', 1)
  await page.getByRole('button', { name: 'Open preview of Synthetic image.png' }).click({ position: { x: 8, y: 10 } })
  await expect(page.getByRole('img', { name: 'Synthetic image.png' })).toHaveJSProperty('naturalWidth', 1)
  await page.keyboard.press('Escape')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await page.locator('input[type=file]').setInputFiles([
    { name: 'Local notes.txt', mimeType: 'text/plain', buffer: Buffer.from('Synthetic local notes') },
    { name: 'Diagram.png', mimeType: 'image/png', buffer: png },
    { name: 'Report.md', mimeType: 'text/markdown', buffer: Buffer.from('# Report') },
  ])
  await expect(page.getByRole('button', { name: 'Remove Report.md' })).toBeVisible()
  await input.focus()
  await page.screenshot({ path: testInfo.outputPath('composer-internal-file.png') })
  const post = page.getByRole('button', { name: 'Post', exact: true })
  await post.click()
  const sent = () => page.evaluate(() => {
    const event = window.testApp.events.filter(event => event.name === 'send').at(-1)
    return event && [event.args[0], event.args[1]?.map(file => file.name), event.args[5]]
  })
  await expect.poll(sent).toEqual(['', undefined, [uri]])
  await page.evaluate(() => window.testApp.events.filter(event => event.name === 'send').at(-1).args[4](false))
  await expect(post).toBeEnabled()
  await expect(removeInternal).toBeVisible()
  await input.fill('Image for review')
  await post.click()
  await expect.poll(sent).toEqual(['Image for review', undefined, [uri]])
  await page.evaluate(() => window.testApp.events.filter(event => event.name === 'send').at(-1).args[4](true))
  await expect(input).toHaveValue('')
  await expect(removeInternal).toHaveCount(0)
  await expect(post).toBeDisabled()

  await jsonRoute(page, '**/api/chat/rooms/room-a/speech/status*', { available_agent_ids: [] })
  await jsonRoute(page, '**/api/chat/rooms/room-a/messages/message-a/previews', [{
    uri, kind: 'file', title: 'Synthetic image.png', subtitle: '', description: '', media_type: 'image/png',
    content: null, content_format: 'none', truncated: false, image_available: false, download_available: true,
    open_mode: 'inline', external_url: null, embed_url: null, metadata: {}, deleted: false,
  }])
  await page.route('**/api/chat/rooms/room-a/messages/message-a/previews/content?*', route => {
    expect(new URL(route.request().url()).searchParams.get('uri')).toBe(uri)
    return route.fulfill({ contentType: 'image/png', body: png })
  })
  await mount(page, 'app/chat/components/MessageTimeline.vue', { props: {
    roomId: 'room-a', agentId: 7, agentName: 'Synthetic agent', activity: [], liveRound: null,
    messages: [{ id: 'message-a', external_id: 'message-a', room_id: 'room-a', direction: 'inbound', text: '',
      resource_uris: [uri], files: [], sender: null, status: 'received', is_mine: true, created_at: '2026-10-01T12:00:00Z' }],
  } })
  const image = page.getByRole('img', { name: 'Synthetic image.png', exact: true })
  await expect(image).toBeVisible()
  await expect(image).toHaveJSProperty('naturalWidth', 1)
  await page.screenshot({ path: testInfo.outputPath('message-internal-file.png') })
})
