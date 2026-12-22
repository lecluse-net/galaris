import { test, expect, mount, jsonRoute } from './fixtures.mjs'

const markdown = '# Project notes\n\nA **formatted** attachment.\n\n- First item\n- Second item\n\n| Name | Status |\n| --- | --- |\n| Preview | Ready |\n\n```js\nconst ready = true\n```\n\n<script>window.markdownExecuted = true</script>'

async function setup(page, surface, { name = 'NOTES.MD', mime = 'application/octet-stream', respond } = {}) {
  const file = { id: 'file-1', uri: 'chat://room-1/file-1', name, mime_type: mime, media_type: mime, kind: 'file', size_bytes: markdown.length }
  const contentRoute = surface === 'document'
    ? '**/api/documents/*/attachments/file-1?*'
    : surface === 'resource' ? '**/api/chat/rooms/*/messages/message-1/previews/content?*' : '**/api/chat/rooms/*/files/file-1*'
  await page.route(contentRoute, respond ?? (route => route.fulfill({ contentType: mime, body: markdown })))
  await page.route('**/api/documents/*/attachments/*/thumbnail?*', route => route.fulfill({ status: 204 }))
  await jsonRoute(page, /\/previews(?:\?.*)?$/, [{ uri: file.uri, kind: 'file', title: name, subtitle: '', description: '', media_type: mime, content: 'Truncated preview', content_format: 'text', truncated: true, image_available: false, download_available: true, open_mode: 'inline', external_url: null, embed_url: null, metadata: {} }])
  await jsonRoute(page, '**/api/chat/rooms/*/speech/status*', { available_agent_ids: [] })
  const component = surface === 'document' ? 'app/document/components/DocumentAttachments.vue' : `app/chat/components/${surface === 'message' ? 'MessageTimeline' : 'MessageResourcePreviews'}.vue`
  const props = surface === 'document'
    ? { documentId: 'document-1', agentId: 7, attachments: [file] }
    : surface === 'resource' ? { roomId: 'room-1', messageId: 'message-1' }
    : { roomId: 'room-1', agentId: 7, agentName: 'Test', activity: [], liveRound: null, messages: [{ id: 'message-1', external_id: 'external-1', text: '', files: [file], is_mine: true, sender: { display_name: 'Test', is_ai: false }, created_at: '2026-01-01T12:00:00Z' }] }
  await mount(page, component, { props })
  const open = surface === 'message'
    ? page.getByRole('button', { name, exact: true }).or(page.getByRole('link', { name, exact: true }))
    : page.locator('.resource-preview-main')
  return { open, dialog: page.getByRole('dialog'), props, uri: file.uri }
}

function silentAudio() {
  const samples = 16000
  const wav = Buffer.alloc(44 + samples * 2)
  wav.write('RIFF', 0); wav.writeUInt32LE(36 + samples * 2, 4); wav.write('WAVEfmt ', 8)
  wav.writeUInt32LE(16, 16); wav.writeUInt16LE(1, 20); wav.writeUInt16LE(1, 22)
  wav.writeUInt32LE(8000, 24); wav.writeUInt32LE(16000, 28)
  wav.writeUInt16LE(2, 32); wav.writeUInt16LE(16, 34)
  wav.write('data', 36); wav.writeUInt32LE(samples * 2, 40)
  return wav
}

const pixel = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR4nGP8/x8AAwMCAHwG0LwAAAAASUVORK5CYII=', 'base64')
const historyMessage = (id, files, text = '') => ({ id, external_id: id, text, files,
  is_mine: true, sender: { display_name: 'Test', is_ai: false }, created_at: '2026-01-01T12:00:00Z' })
const imageFile = id => ({ id, name: `${id}.png`, mime_type: 'image/png', kind: 'image', size_bytes: pixel.length })

test('the fullscreen image toolbar can move out of the way and stays usable after resize', async ({ page }, testInfo) => {
  const file = imageFile('diagram')
  await page.route('**/api/chat/rooms/room-1/files/diagram*', route => route.fulfill({ contentType: 'image/png', body: pixel }))
  await jsonRoute(page, '**/api/chat/rooms/*/speech/status*', { available_agent_ids: [] })
  await mount(page, 'app/chat/components/MessageTimeline.vue', { shell: true, dark: false, props: {
    roomId: 'room-1', agentId: 7, agentName: 'Test', activity: [], liveRound: null,
    messages: [historyMessage('message', [file])],
  } })
  const open = page.getByRole('button', { name: `Enlarge preview of ${file.name}`, exact: true })
  await open.click()
  const viewer = page.getByRole('dialog', { name: 'Resource preview' })
  const toolbar = viewer.getByRole('toolbar', { name: 'View controls' })
  const handle = toolbar.getByRole('button', { name: 'Move toolbar (arrow keys)' })
  await toolbar.getByRole('button', { name: 'Enter fullscreen' }).click()
  const exit = toolbar.getByRole('button', { name: 'Exit fullscreen' })
  await expect(exit).toBeVisible()
  const start = await handle.boundingBox()
  await page.mouse.move(start.x + start.width / 2, start.y + start.height / 2)
  await page.mouse.down()
  await page.mouse.move(start.x - 180, 260, { steps: 5 })
  await page.mouse.up()
  const moved = await handle.boundingBox()
  expect(moved.x).toBeLessThan(start.x)
  expect(moved.y).toBeGreaterThan(start.y)
  await toolbar.screenshot({ path: testInfo.outputPath('toolbar-fullscreen.png') })
  await exit.click()
  await expect(toolbar.getByRole('button', { name: 'Enter fullscreen' })).toBeVisible()

  await page.setViewportSize({ width: 390, height: 220 })
  await page.evaluate(() => window.testApp.dark(true))
  await expect.poll(async () => {
    const box = await toolbar.boundingBox()
    return Math.max(-box.x, -box.y, box.x + box.width - 390, box.y + box.height - 220)
  }).toBeLessThanOrEqual(0)

  const touch = await page.context().newCDPSession(page)
  const beforeTouch = await handle.boundingBox()
  const x = Math.round(beforeTouch.x + beforeTouch.width / 2)
  const y = Math.round(beforeTouch.y + beforeTouch.height / 2)
  await touch.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x, y }] })
  await touch.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x, y: y - 80 }] })
  await touch.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
  await touch.detach()
  expect((await handle.boundingBox()).y).toBeLessThan(beforeTouch.y)

  const beforeKey = await handle.boundingBox()
  await handle.press('ArrowUp')
  expect((await handle.boundingBox()).y).toBeLessThan(beforeKey.y)

  await toolbar.getByRole('button', { name: 'Show actual size (1:1)' }).click()
  await expect(toolbar.getByText('100%', { exact: true })).toBeVisible()
  await expect(toolbar.getByRole('button', { name: 'Close', exact: true })).toBeInViewport({ ratio: 1 })
  await expect(viewer.getByRole('img', { name: file.name })).toHaveJSProperty('naturalWidth', 1)
  await toolbar.screenshot({ path: testInfo.outputPath('toolbar-mobile-dark.png') })
  await page.keyboard.press('Escape')
  await expect(viewer).toHaveCount(0)
  await expect(open).toBeFocused()
})

for (const kind of ['image', 'markdown']) test(`message ${kind} attachments load near the viewport and survive history refresh`, async ({ page }, testInfo) => {
  const reads = []
  await page.route('**/api/chat/rooms/room-1/files/*', route => {
    const id = new URL(route.request().url()).pathname.split('/').at(-1)
    reads.push(id)
    return route.fulfill({ contentType: kind === 'image' ? 'image/png' : 'text/markdown',
      body: kind === 'image' ? pixel : `# ${id}` })
  })
  await jsonRoute(page, '**/api/chat/rooms/*/speech/status*', { available_agent_ids: [] })
  const messages = Array.from({ length: 20 }, (_, index) => historyMessage(`message-${index}`, [{
    ...imageFile(`file-${index}`), ...(kind === 'markdown' ? { name: `file-${index}.md`, mime_type: 'text/markdown', kind: 'file' } : {}),
  }], index ? 'Synthetic context paragraph.\n\n'.repeat(25) : ''))
  await mount(page, 'app/chat/components/MessageTimeline.vue', { containerStyle: { height: '480px', overflow: 'auto' },
    props: { roomId: 'room-1', agentId: 7, agentName: 'Test', activity: [], liveRound: null,
      messages: messages.map(message => ({ ...message, files: [] })) } })
  // Measure the real viewport after the lazy Markdown renderer establishes
  // message heights. Before that, the next attachment can briefly be nearby.
  await expect(page.getByText('Synthetic context paragraph.', { exact: true }).first()).toBeVisible()
  await page.evaluate(messages => window.testApp.setProps({ messages }), messages)
  const first = kind === 'image' ? page.getByRole('img', { name: 'file-0.png', exact: true }) : page.getByRole('heading', { name: 'file-0', exact: true })
  await expect(first).toBeVisible()
  expect(reads).toEqual(['file-0'])
  await page.evaluate(messages => window.testApp.setProps({ messages }), structuredClone(messages))
  await expect(first).toBeVisible()
  await page.locator('.q-page-container').evaluate(element => { element.scrollTop = element.scrollHeight })
  const last = kind === 'image' ? page.getByRole('img', { name: 'file-19.png', exact: true }) : page.getByRole('heading', { name: 'file-19', exact: true })
  await expect(last).toBeVisible()
  expect(reads).toEqual(['file-0', 'file-19'])
  await testInfo.attach('attachment-requests', { body: JSON.stringify({ historyAttachments: 20, afterVisitingBothEnds: reads.length }), contentType: 'application/json' })
})

test('message media previews share two loading slots, retry failures and cancel on scope change', async ({ page }) => {
  const pending = []
  const requests = []
  const aborted = []
  page.on('requestfailed', request => { if (request.url().includes('/files/')) aborted.push(request.url()) })
  await page.route('**/api/chat/rooms/*/files/*', async route => {
    requests.push(route.request().url())
    if (requests.length <= 2) await new Promise(resolve => pending.push(resolve))
    await route.fulfill({ contentType: 'image/png', body: pixel }).catch(() => {})
  })
  await jsonRoute(page, '**/api/chat/rooms/*/speech/status*', { available_agent_ids: [] })
  const files = Array.from({ length: 5 }, (_, index) => imageFile(`file-${index}`))
  await mount(page, 'app/chat/components/MessageTimeline.vue', { props: {
    roomId: 'room-1', agentId: 7, agentName: 'Test', activity: [], liveRound: null,
    messages: [historyMessage('message', files)],
  } })
  await expect.poll(() => pending.length).toBe(2)
  expect(requests).toHaveLength(2)
  await page.evaluate(() => window.testApp.setProps({ roomId: 'room-2', viewerAgentId: 9 }))
  await expect.poll(() => aborted.length).toBe(2)
  pending.forEach(release => release())
  await expect(page.locator('.attachment img')).toHaveCount(5)
  expect(requests.filter(url => url.includes('/room-1/'))).toHaveLength(2)
  expect(requests.filter(url => url.includes('/room-2/') && url.includes('agent_id=9'))).toHaveLength(5)
  const sources = () => page.locator('.attachment img').evaluateAll(nodes => nodes.map(node => node.src))
  const initial = await sources()
  await jsonRoute(page, '**/api/auth/refresh', { access_token: 'renewed', token_type: 'bearer' })
  await page.evaluate(async () => (await import('/core/api.ts')).refreshAccessToken())
  expect(await sources()).toEqual(initial)
  await page.evaluate(async () => (await import('/core/api.ts')).saveAccessToken('new-session'))
  await expect.poll(() => requests.filter(url => url.includes('/room-2/')).length).toBe(10)
  await expect(page.locator('.attachment img')).toHaveCount(5)
  await page.route('**/api/chat/rooms/room-3/files/*', route => route.fulfill({ status: 503 }))
  await page.evaluate(messages => window.testApp.setProps({ roomId: 'room-3', messages }),
    [historyMessage('retry-message', [imageFile('retry-file')])])
  const retry = page.getByRole('button', { name: 'Reload preview of retry-file.png', exact: true })
  await expect(retry).toBeVisible()
  await page.route('**/api/chat/rooms/room-3/files/*', route => route.fulfill({ contentType: 'image/png', body: pixel }))
  await retry.click()
  await expect(page.getByRole('img', { name: 'retry-file.png', exact: true })).toBeVisible()
})

for (const surface of ['document', 'resource']) for (const width of [1440, 390]) {
  test(`${surface} unsupported files only download at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 })
    for (const [name, mime] of [['Notes.odt', 'application/vnd.oasis.opendocument.text'], ['Letter.rtf', 'text/rtf'], ['Archive.zip', 'application/zip']]) {
      const original = Buffer.from(`Synthetic original ${name}`)
      const { open, dialog } = await setup(page, surface, { name, mime, respond: route => route.fulfill({ contentType: mime, body: original }) })
      await expect(page.getByRole('button', { name: /(?:Open|Show) preview of/ })).toHaveCount(0)
      for (const action of [open, page.getByRole('button', { name: /Download/ }).last()]) {
        const downloaded = page.waitForEvent('download')
        await action.click()
        const download = await downloaded
        expect(download.suggestedFilename()).toBe(name)
        const chunks = []
        for await (const chunk of await download.createReadStream()) chunks.push(chunk)
        expect(Buffer.concat(chunks)).toEqual(original)
        await expect(dialog).toHaveCount(0)
      }
    }
  })
}

for (const showThumbnail of [false, true]) test(`a linked Office attachment downloads without a viewer with thumbnail=${showThumbnail}`, async ({ page }) => {
  const documentId = '00000000-0000-0000-0000-000000000001'
  const attachmentId = '00000000-0000-0000-0000-000000000002'
  const name = 'Notes.odt'
  const original = Buffer.from('Synthetic original ODT')
  await jsonRoute(page, '**/api/memory/items/memory-1?*', { primary_url: `document://${documentId}/attachments/${attachmentId}`, metadata: {} })
  await jsonRoute(page, `**/api/documents/${documentId}/attachments/${attachmentId}/info?*`, {
    id: attachmentId, name, media_type: 'application/vnd.oasis.opendocument.text', size_bytes: original.length,
  })
  await page.route(`**/api/documents/${documentId}/attachments/${attachmentId}/thumbnail?*`, route => route.fulfill({
    contentType: 'image/webp', body: Buffer.from('UklGRh4AAABXRUJQVlA4TBEAAAAvAAAAAAfQ//73v/+BiOh/AAA=', 'base64'),
  }))
  await page.route(`**/api/documents/${documentId}/attachments/${attachmentId}?*`, route => route.fulfill({ contentType: 'application/octet-stream', body: original }))
  await mount(page, 'app/memory/components/MemoryAttachmentButton.vue', { props: {
    itemId: 'memory-1', agentId: 7, showThumbnail,
  } })
  if (showThumbnail) {
    await expect(page.getByRole('img', { name, exact: true })).toHaveJSProperty('naturalWidth', 1)
    await expect(page.getByRole('button', { name: /Open preview of/ })).toHaveCount(0)
  }
  for (let attempt = 0; attempt < 2; attempt++) {
    const downloaded = page.waitForEvent('download')
    await page.getByRole('button', { name: showThumbnail ? `Download ${name}` : 'Preview', exact: true }).first().click()
    const download = await downloaded
    expect(download.suggestedFilename()).toBe(name)
    const chunks = []
    for await (const chunk of await download.createReadStream()) chunks.push(chunk)
    expect(Buffer.concat(chunks)).toEqual(original)
    await expect(page.getByRole('dialog')).toHaveCount(0)
  }
})

for (const surface of ['document', 'resource']) {
  test(`${surface} audio plays in its card without a fullscreen viewer`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width: 390, height: 844 })
    const wav = silentAudio()
    const { uri } = await setup(page, surface, { name: 'recording.wav', mime: 'audio/wav', respond: route => route.fulfill({ contentType: 'audio/wav', body: wav }) })
    const audio = page.locator('audio')
    await expect(audio).toBeVisible()
    await expect(audio).toHaveAttribute('controls', '')
    await expect.poll(() => audio.evaluate(element => element.readyState)).toBeGreaterThanOrEqual(2)
    if (surface === 'resource') {
      await page.evaluate(uri => window.testApp.setProps({ requestedFile: { uri } }), uri)
      await expect(audio).toBeFocused()
    } else await audio.focus()
    await audio.press('Space')
    await expect.poll(() => audio.evaluate(element => element.currentTime)).toBeGreaterThan(0)
    await audio.evaluate(element => element.pause())
    await expect(page.getByRole('dialog')).toHaveCount(0)
    await expect(page.getByRole('button', { name: /fullscreen|(?:Open|Show) preview of/ })).toHaveCount(0)
    const downloaded = page.waitForEvent('download')
    await page.getByRole('button', { name: /Download/ }).click()
    expect((await downloaded).suggestedFilename()).toBe('recording.wav')
    await page.screenshot({ path: testInfo.outputPath('audio-card-mobile.png') })
    await page.setViewportSize({ width: 1440, height: 1000 })
    await expect(audio).toBeVisible()
    await page.screenshot({ path: testInfo.outputPath('audio-card-desktop.png') })
  })

  test(`${surface} audio retries failed loading and discards an old context response`, async ({ page }) => {
    let reads = 0
    let release
    let released = false
    await setup(page, surface, {
      name: 'recording.wav', mime: 'audio/wav',
      respond: async route => {
        reads++
        if (reads === 1) return route.fulfill({ status: 503 })
        if (reads === 2) {
          await new Promise(resolve => { release = resolve })
          await route.fulfill({ contentType: 'audio/wav', body: 'obsolete audio' }).catch(() => {})
          released = true
          return
        }
        return route.fulfill({ contentType: 'audio/wav', body: silentAudio() })
      },
    })
    await page.getByRole('button', { name: 'Could not load the media. Retry', exact: true }).click()
    await expect.poll(() => Boolean(release)).toBe(true)
    await page.evaluate(surface => window.testApp.setProps(surface === 'document' ? { documentId: 'document-2' } : { roomId: 'room-2' }), surface)
    const audio = page.locator('audio')
    await expect.poll(() => audio.evaluate(element => element.readyState)).toBeGreaterThanOrEqual(2)
    const currentUrl = await audio.getAttribute('src')
    release()
    await expect.poll(() => released).toBe(true)
    await expect(audio).toHaveAttribute('src', currentUrl)
    await expect.poll(() => audio.evaluate(element => element.error)).toBeNull()
    await expect(page.getByRole('dialog')).toHaveCount(0)
  })
}

for (const changeContext of [false, true]) test(`an audio attachment opened from Memory awaits its view and reopens with context-change=${changeContext}`, async ({ page }) => {
  const documentId = '00000000-0000-0000-0000-000000000001'
  const attachmentId = '00000000-0000-0000-0000-000000000002'
  const currentAttachmentId = '00000000-0000-0000-0000-000000000003'
  let releaseView
  await page.route('**/app/document/components/DocumentAttachments.vue*', async route => {
    await new Promise(resolve => { releaseView = resolve })
    await route.continue()
  }, { times: 1 })
  await jsonRoute(page, '**/api/memory/items/memory-1?*', { primary_url: `document://${documentId}/attachments/${attachmentId}`, metadata: {} })
  await jsonRoute(page, `**/api/documents/${documentId}/attachments/${attachmentId}/info?*`, { id: attachmentId, name: 'recording.wav', media_type: 'audio/wav', size_bytes: silentAudio().length })
  await page.route(`**/api/documents/${documentId}/attachments/${attachmentId}?*`, route => route.fulfill({ contentType: 'audio/wav', body: silentAudio() }))
  await jsonRoute(page, '**/api/memory/items/memory-2?*', { primary_url: `document://${documentId}/attachments/${currentAttachmentId}`, metadata: {} })
  await jsonRoute(page, `**/api/documents/${documentId}/attachments/${currentAttachmentId}/info?*`, { id: currentAttachmentId, name: 'current.wav', media_type: 'audio/wav', size_bytes: silentAudio().length })
  await page.route(`**/api/documents/${documentId}/attachments/${currentAttachmentId}?*`, route => route.fulfill({ contentType: 'audio/wav', body: silentAudio() }))
  await mount(page, 'app/memory/components/MemoryAttachmentButton.vue', { props: { itemId: 'memory-1', agentId: 7 } })
  const preview = page.getByRole('button', { name: 'Preview', exact: true })
  await preview.click()
  await expect.poll(() => Boolean(releaseView)).toBe(true)
  await expect(preview.locator('.q-spinner')).toBeVisible()
  if (changeContext) {
    await page.evaluate(() => window.testApp.setProps({ itemId: 'memory-2' }))
    await expect(preview.locator('.q-spinner')).toHaveCount(0)
    await preview.click()
    await expect(preview.locator('.q-spinner')).toBeVisible()
  }
  releaseView()
  const filename = changeContext ? 'current.wav' : 'recording.wav'
  for (const dismiss of ['backdrop', 'escape']) {
    const dialog = page.getByRole('dialog')
    const audio = dialog.locator('audio')
    await expect(audio).toBeVisible()
    await expect.poll(() => audio.evaluate(element => element.readyState)).toBeGreaterThanOrEqual(2)
    await expect(dialog.getByRole('button', { name: /fullscreen|Zoom|Fit to screen/ })).toHaveCount(0)
    const downloaded = page.waitForEvent('download')
    await dialog.getByRole('button', { name: `Download ${filename}`, exact: true }).click()
    expect((await downloaded).suggestedFilename()).toBe(filename)
    if (dismiss === 'backdrop') await page.locator('.q-dialog__backdrop').click({ position: { x: 5, y: 5 } })
    else await page.keyboard.press('Escape')
    await expect(dialog).toHaveCount(0)
    await expect(page.locator('audio')).toHaveCount(0)
    if (dismiss === 'backdrop') await preview.click()
  }
})

test('a failed Memory attachment view download releases loading and reports each retry', async ({ page }) => {
  const documentId = '00000000-0000-0000-0000-000000000001'
  const attachmentId = '00000000-0000-0000-0000-000000000002'
  await page.route('**/app/document/components/DocumentAttachments.vue*', route => route.abort('failed'))
  await jsonRoute(page, `**/api/documents/${documentId}/attachments/${attachmentId}/info?*`, {
    id: attachmentId, name: 'recording.wav', media_type: 'audio/wav', size_bytes: silentAudio().length,
  })
  await mount(page, 'app/memory/components/MemoryAttachmentButton.vue', { props: {
    itemId: 'memory-1', agentId: 7, resourceUri: `document://${documentId}/attachments/${attachmentId}`,
  } })
  const preview = page.getByRole('button', { name: 'Preview', exact: true })
  for (let attempt = 0; attempt < 2; attempt++) {
    await preview.click()
    const notification = page.locator('.q-notification')
    await expect(notification).toContainText('The attachment operation failed.')
    await expect(preview.locator('.q-spinner')).toHaveCount(0)
    await notification.getByRole('button', { name: 'Close', exact: true }).click()
    await expect(notification).toHaveCount(0)
  }
})

for (const surface of ['document', 'message', 'resource']) {
  for (const source of ['extension', 'mime']) {
    test(`${surface} Markdown attachment renders, downloads and reopens by ${source}`, async ({ page }) => {
      const { open, dialog } = await setup(page, surface, source === 'mime' ? { name: 'notes.txt', mime: 'text/markdown; charset=utf-8' } : {})
      if (surface === 'message') await expect(page.getByRole('heading', { name: 'Project notes' })).toBeVisible()
      await open.click()
      await expect(dialog.getByRole('heading', { name: 'Project notes' })).toBeVisible()
      await expect(dialog.locator('strong')).toHaveText('formatted')
      await expect(dialog.getByRole('listitem')).toHaveText(['First item', 'Second item'])
      await expect(dialog.getByRole('cell', { name: 'Ready', exact: true })).toBeVisible()
      await expect(dialog.locator('pre code')).toContainText('const ready = true')
      expect(await page.evaluate(() => window.markdownExecuted)).toBeUndefined()
      await expect(dialog.locator('script')).toHaveCount(0)
      const downloaded = page.waitForEvent('download')
      await dialog.getByRole('button', { name: /Download/ }).click()
      expect((await downloaded).suggestedFilename()).toBe(source === 'mime' ? 'notes.txt' : 'NOTES.MD')
      await dialog.getByRole('button', { name: 'Enter fullscreen', exact: true }).click()
      await expect.poll(() => page.evaluate(() => document.fullscreenElement !== null)).toBe(true)
      await dialog.getByRole('button', { name: 'Exit fullscreen', exact: true }).click()
      await dialog.getByRole('button', { name: 'Close', exact: true }).click()
      await expect(dialog).toHaveCount(0)
      await page.setViewportSize({ width: 390, height: 844 })
      await open.click()
      await expect(dialog.getByRole('heading', { name: 'Project notes' })).toBeVisible()
      await page.keyboard.press('Escape')
      await expect(dialog).toHaveCount(0)
    })
  }
  for (const [name, mime, content, token] of [
    ['notes.txt', 'text/plain', 'Plain text\n  Preserve indentation\n<script>literal source</script>\n', null],
    ['report.py', 'application/octet-stream', '# Report\ndef report():\n    return "ready"\n', 'def'],
    ['main.rs', 'text/plain', 'fn main() {\n    let ready = true;\n}\n', 'fn'],
    ['module.js', 'text/javascript', 'window.sourceExecuted = true;\nconst markup = "<script>window.sourceExecuted = true</script>";\n', 'const'],
    ['script.sh', 'application/x-sh', '#!/bin/sh\nif true; then\n  echo "synthetic source"\nfi\n', 'if'],
    ['component.vue', 'text/html', '<script>window.sourceExecuted = true</script><template><b>Source</b></template>', null],
    ['module.ts', 'video/mp2t', 'const answer: number = 42;\n', 'const'],
    ['script.ps1', 'application/octet-stream', '$answer = 42\nWrite-Output $answer\n', '42'],
    ['script.bat', 'application/octet-stream', 'if exist synthetic.txt echo ready\n', 'if'],
    ['main.dart', 'application/octet-stream', 'void main() { final answer = 42; print(answer); }\n', '42'],
    ['Dockerfile', 'text/html', 'FROM alpine\nRUN echo "synthetic source"\n', 'FROM'],
  ]) {
    test(`${surface} ${name} opens as readonly source with copy and original download`, async ({ page }, testInfo) => {
      const { open, dialog } = await setup(page, surface, { name, mime, respond: route => route.fulfill({ contentType: mime, body: content }) })
      await open.click()
      const editor = dialog.getByRole('textbox', { name, exact: true })
      await expect(editor).toHaveValue(content)
      await expect(editor).toHaveAttribute('readonly', '')
      expect(await page.evaluate(() => window.sourceExecuted)).toBeUndefined()
      await expect(dialog.locator('iframe, script')).toHaveCount(0)
      await editor.focus()
      await editor.press('Control+End')
      await editor.press('Enter')
      await editor.press('Tab')
      await expect(editor).toHaveValue(content)
      if (token) {
        await expect(dialog.locator('.code-highlight span').filter({ hasText: new RegExp(`^${token}$`) })).toBeVisible()
      }
      await page.context().grantPermissions(['clipboard-read', 'clipboard-write'])
      await dialog.getByRole('button', { name: 'Copy', exact: true }).click()
      await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(content)
      const downloaded = page.waitForEvent('download')
      await dialog.getByRole('button', { name: /Download/ }).click()
      const download = await downloaded
      expect(download.suggestedFilename()).toBe(name)
      const chunks = []
      for await (const chunk of await download.createReadStream()) chunks.push(chunk)
      expect(Buffer.concat(chunks).toString('utf8')).toBe(content)
      await dialog.getByRole('button', { name: 'Close', exact: true }).click()
      await expect(dialog).toHaveCount(0)
      await page.setViewportSize({ width: 390, height: 844 })
      await open.click()
      await expect(editor).toHaveValue(content)
      if (surface === 'document' && token === 'fn') await page.screenshot({ path: testInfo.outputPath('source-preview-mobile.png') })
      await page.keyboard.press('Escape')
      await expect(dialog).toHaveCount(0)
    })
  }
}

for (const [surface, name, mime] of [
  ['document', 'NOTES.MD', 'text/markdown'],
  ['resource', 'NOTES.MD', 'text/markdown'],
  ['document', 'notes.txt', 'text/plain'],
  ['resource', 'notes.txt', 'text/plain'],
  ['message', 'notes.txt', 'text/plain'],
]) {
  test(`${surface} ${name} preview recovers after a failed read and discards a late context response`, async ({ page }) => {
    let reads = 0
    let release
    let waiting = false
    const { open, dialog } = await setup(page, surface, { name, mime, respond: async route => {
      reads++
      if (reads === 1) return route.fulfill({ status: 503 })
      if (reads === 2) {
        waiting = true
        await new Promise(resolve => { release = resolve })
        return route.fulfill({ contentType: 'text/markdown', body: '# Obsolete content' }).catch(() => {})
      }
      return route.fulfill({ contentType: 'text/markdown', body: markdown })
    } })
    await open.click()
    if (surface === 'document') {
      await expect(dialog).toHaveCount(0)
      await open.click()
    } else {
      await dialog.getByRole('button', { name: /Retry|Reload preview/ }).click()
    }
    await expect.poll(() => waiting).toBe(true)
    await page.evaluate(surface => window.testApp.setProps(surface === 'document' ? { documentId: 'document-2' } : { roomId: 'room-2' }), surface)
    await expect(dialog).toHaveCount(0)
    await open.click()
    const content = name.endsWith('.MD') ? dialog.getByRole('heading', { name: 'Project notes' }) : dialog.getByRole('textbox', { name, exact: true })
    await expect(content).toBeVisible()
    if (name.endsWith('.txt')) await expect(content).toHaveValue(markdown)
    release()
    await expect(dialog.getByRole('heading', { name: 'Obsolete content' })).toHaveCount(0)
    await expect(content).toBeVisible()
    if (name.endsWith('.txt')) await expect(content).toHaveValue(markdown)
  })
}

// The same source bytes go through the ordinary file reader on every surface.
// In particular, opening HTML must not upload a second server-side preview.
for (const surface of ['document', 'message', 'resource']) {
  test(`${surface} HTML file renders safely, downloads unchanged and reopens`, async ({ page }) => {
    // An extension that normally disables previews must never bypass HTML isolation.
    const filename = surface === 'message' ? 'report.doc' : 'report.html'
    // Exercise the shared renderer under the deployment's restrictive app policy.
    await page.route('**/test-support/browser/index.html', async route => {
      const response = await route.fetch()
      await route.fulfill({ response, headers: { ...response.headers(),
        'Content-Security-Policy': "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' blob:; connect-src 'self' ws: wss:; frame-src 'self' blob:;" } })
    })
    await page.route('**/resource-viewer.html', async route => {
      const response = await route.fetch()
      await route.fulfill({ response, headers: { ...response.headers(),
        'Content-Security-Policy': "default-src * data: blob: 'unsafe-inline'; script-src * data: blob: 'unsafe-inline';" } })
    })
    const content = '<!doctype html><html><body><button onclick="this.textContent=\'Clicked\'">Interact</button><script>try { top.document.body.dataset.fileEscaped = "yes" } catch {} document.body.dataset.ready = "yes"</script></body></html>'
    const { open, dialog } = await setup(page, surface, { name: filename, mime: 'text/html',
      respond: route => route.fulfill({ contentType: 'text/html', body: content }) })
    const interact = async (target = page) => {
      let fileFrame
      await expect(async () => {
        fileFrame = undefined
        for (const frame of target.frames()) {
          if (await frame.getByRole('button', { name: 'Interact', exact: true }).isVisible()) fileFrame = frame
        }
        expect(fileFrame).toBeTruthy()
      }).toPass()
      await fileFrame.getByRole('button', { name: 'Interact', exact: true }).click()
      await expect(fileFrame.getByRole('button', { name: 'Clicked', exact: true })).toBeVisible()
      expect(await (await fileFrame.frameElement()).getAttribute('sandbox')).not.toMatch(/allow-same-origin/)
      expect(await target.evaluate(() => document.body.dataset.fileEscaped)).toBeUndefined()
    }
    await open.click()
    await interact()
    const downloaded = page.waitForEvent('download')
    await dialog.getByRole('button', { name: /Download/ }).click()
    const download = await downloaded
    expect(download.suggestedFilename()).toBe(filename)
    const chunks = []
    for await (const chunk of await download.createReadStream()) chunks.push(chunk)
    expect(Buffer.concat(chunks).toString('utf8')).toBe(content)
    await dialog.getByRole('button', { name: 'Close', exact: true }).click()
    await expect(dialog).toHaveCount(0)
    await page.setViewportSize({ width: 390, height: 844 })
    await open.click()
    // Reopening may reuse the already running local file renderer.
    await expect(async () => {
      expect((await Promise.all(page.frames().map(frame => frame.getByRole('button', { name: /Interact|Clicked/ }).isVisible()))).some(Boolean)).toBe(true)
    }).toPass()
    await page.keyboard.press('Escape')
    await expect(dialog).toHaveCount(0)
    if (surface === 'resource') {
      const opened = page.waitForEvent('popup')
      await page.getByRole('button', { name: 'Open in a new tab', exact: true }).click()
      const standalone = await opened
      await interact(standalone)
      expect(await standalone.evaluate(() => window.opener)).toBeNull()
      await standalone.close()
    }
  })
}
