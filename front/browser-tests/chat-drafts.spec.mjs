import { test, expect, mount, jsonRoute } from './fixtures.mjs'

const composer = 'app/chat/components/Composer.vue'
const props = { roomId: 'room-a', sending: false }
const local = page => page.evaluate(async () => {
  const { draftKey } = await import('/app/chat/drafts.ts')
  return JSON.parse(localStorage.getItem(draftKey(1, 'room-a', localStorage.getItem('galaris:session-generation') ?? '')))
})
const acknowledge = (page, accepted) => page.evaluate(accepted => window.testApp.events.filter(e => e.name === 'send').at(-1).args[4](accepted), accepted)

for (const [width, dark] of [[1440, false], [390, true]]) test(`draft text and attachment survive reload, room navigation and failed send at ${width}px; success keeps later typing`, async ({ page }, testInfo) => {
  await page.setViewportSize({ width, height: 900 })
  // Composer inherits these tokens from the actual Chat shell in normal use.
  const containerStyle = dark ? { '--chat-surface': '#1b1e23', '--chat-surface-soft': '#22262c', '--chat-text': '#e7ebf2', '--chat-text-secondary': '#c3ccda' } : {}
  await jsonRoute(page, '**/api/chat/emojis/frequent', { items: [] })
  await mount(page, composer, { props, dark, containerStyle })
  const input = page.locator('textarea')
  await input.fill('Unsent synthetic text')
  await expect.poll(async () => (await local(page)).content.text).toBe('Unsent synthetic text')
  await page.locator('input[type=file]').setInputFiles({ name: 'draft.txt', mimeType: 'text/plain', buffer: Buffer.from('Synthetic draft file') })
  await expect.poll(async () => (await local(page)).content.files[0]?.uploaded).toBe(true)
  // A full page reload destroys every component ref; both local and server recovery remain available.
  await mount(page, composer, { props, dark, containerStyle })
  await expect(input).toHaveValue('Unsent synthetic text')
  await expect(page.getByRole('button', { name: 'Remove draft.txt', exact: true })).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('restored-draft.png') })
  await page.evaluate(() => window.testApp.setProps({ roomId: 'room-b' }))
  await expect(input).toHaveValue('')
  await input.fill('Another conversation')
  await page.evaluate(() => window.testApp.setProps({ roomId: 'room-a' }))
  await expect(input).toHaveValue('Unsent synthetic text')
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  await expect.poll(() => page.evaluate(() => window.testApp.events.filter(e => e.name === 'send').length)).toBe(1)
  await acknowledge(page, false)
  await expect(input).toHaveValue('Unsent synthetic text')
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  await expect.poll(() => page.evaluate(() => window.testApp.events.filter(e => e.name === 'send').length)).toBe(2)
  await input.fill('Text typed during send')
  await acknowledge(page, true)
  await expect(input).toHaveValue('Text typed during send')
  await expect.poll(async () => (await local(page)).content.text).toBe('Text typed during send')
  await expect(page.getByRole('button', { name: 'Remove draft.txt', exact: true })).toHaveCount(0)
})

test('offline typing is recoverable immediately and retries synchronization after reconnection', async ({ page }) => {
  await jsonRoute(page, '**/api/chat/emojis/frequent', { items: [] })
  let available = false
  let serverUser = 1
  let remote = { revision: 0, content: null }
  await page.route('**/api/chat/rooms/room-a/draft', route => {
    if (!available) return route.fulfill({ status: 503, json: { detail: 'Synthetic outage' } })
    if (serverUser === 2) return route.fulfill({ json: { revision: 0, content: null } })
    if (route.request().method() === 'PUT') {
      const body = route.request().postDataJSON()
      remote = { revision: body.expected_revision + 1, content: body.content }
    }
    return route.fulfill({ json: remote })
  })
  await mount(page, composer, { props })
  await page.locator('textarea').fill('Offline synthetic text')
  await expect.poll(async () => (await local(page)).content.text).toBe('Offline synthetic text')
  await mount(page, composer, { props })
  await expect(page.locator('textarea')).toHaveValue('Offline synthetic text')
  available = true
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect.poll(() => remote.content?.text).toBe('Offline synthetic text')
  await expect.poll(async () => (await local(page)).dirty).toBe(false)
  // A server-only restore works after removing the local snapshot, with no user mixing.
  await page.evaluate(() => localStorage.removeItem('galaris:chat-draft:v1:1:room-a'))
  await mount(page, composer, { props })
  await expect(page.locator('textarea')).toHaveValue('Offline synthetic text')
  serverUser = 2
  await page.evaluate(() => window.testApp.auth.$patch({ user: { id: 2, email: 'other@example.invalid' } }))
  await expect(page.locator('textarea')).toHaveValue('')
  // Server API isolation is separately verified with real authenticated users.
  await expect.poll(() => page.evaluate(() => localStorage.getItem('galaris:chat-draft:v1:2:room-a') !== null)).toBe(true)
  serverUser = 1
  await page.evaluate(() => window.testApp.auth.$patch({ user: { id: 1, email: 'first@example.invalid' } }))
  await expect(page.locator('textarea')).toHaveValue('Offline synthetic text')
})

test('leaving a document keeps the draft local and returning synchronizes it', async ({ page }) => {
  await page.clock.install({ time: new Date('2026-01-01T12:00:00Z') })
  await page.clock.pauseAt(new Date('2026-01-01T12:01:00Z'))
  await jsonRoute(page, '**/api/chat/emojis/frequent', { items: [] })
  let remote = { revision: 0, content: null }
  const writes = []
  await page.route('**/api/chat/rooms/room-a/draft', route => {
    if (route.request().method() === 'PUT') {
      const body = route.request().postDataJSON()
      writes.push(body.content.text)
      remote = { revision: remote.revision + 1, content: body.content }
    }
    return route.fulfill({ json: remote })
  })
  await mount(page, composer, { props })
  const text = 'Draft before leaving the page'
  await page.locator('textarea').fill(text)
  await expect.poll(async () => (await local(page)).content.text).toBe(text)

  await page.evaluate(() => window.dispatchEvent(new PageTransitionEvent('pagehide', { persisted: true })))
  await page.clock.runFor(5000)
  expect(writes).toEqual([])
  expect((await local(page)).content.text).toBe(text)

  await page.evaluate(() => window.dispatchEvent(new PageTransitionEvent('pageshow', { persisted: true })))
  await expect.poll(() => remote.content?.text).toBe(text)
  await expect(page.locator('textarea')).toHaveValue(text)
  await expect.poll(async () => (await local(page)).dirty).toBe(false)
  await page.locator('textarea').fill('Still typing')
  await page.clock.runFor(1500)
  await page.locator('textarea').fill('Latest text')
  expect(writes).toEqual([text])
  await page.clock.runFor(500)
  await expect.poll(() => writes).toEqual([text, 'Latest text'])
})

test('late server reads cannot replace text typed during loading', async ({ page }) => {
  await jsonRoute(page, '**/api/chat/emojis/frequent', { items: [] })
  let finish
  const gate = new Promise(resolve => { finish = resolve })
  await page.route('**/api/chat/rooms/room-a/draft', async route => {
    if (route.request().method() === 'PUT') return route.fulfill({ json: { revision: 1, content: route.request().postDataJSON().content } })
    await gate
    return route.fulfill({ json: { revision: 0, content: null } })
  })
  await mount(page, composer, { props })
  await page.locator('textarea').fill('New local typing')
  finish()
  await expect(page.locator('textarea')).toHaveValue('New local typing')
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect.poll(async () => (await local(page)).dirty).toBe(false)
})

test('lost save receipt is retried before synchronizing subsequent typing', async ({ page }) => {
  await jsonRoute(page, '**/api/chat/emojis/frequent', { items: [] })
  let remote = { revision: 0, content: null }
  let mutation = null
  let lost = false
  await page.route('**/api/chat/rooms/room-a/draft', route => {
    if (route.request().method() === 'GET') return route.fulfill({ json: remote })
    const body = route.request().postDataJSON()
    if (body.mutation_key !== mutation) {
      if (body.expected_revision !== remote.revision) return route.fulfill({ status: 409, json: { detail: 'Stale revision' } })
      mutation = body.mutation_key
      remote = { revision: remote.revision + 1, content: body.content }
    }
    if (!lost) { lost = true; return route.abort('failed') }
    return route.fulfill({ json: remote })
  })
  await mount(page, composer, { props })
  await page.locator('textarea').fill('First saved text')
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect.poll(() => lost).toBe(true)
  await expect.poll(async () => Boolean((await local(page)).pending)).toBe(true)
  await page.locator('textarea').fill('More recent local text')
  await expect.poll(() => remote.content?.text).toBe('More recent local text')
  await expect.poll(async () => (await local(page)).dirty).toBe(false)
  await expect(page.locator('textarea')).toHaveValue('More recent local text')
})

for (const failure of [409, 503, 'pending']) test(`autosave ${failure} never blocks sending local text and files or displays an error`, async ({ page }) => {
  await jsonRoute(page, '**/api/chat/emojis/frequent', { items: [] })
  await mount(page, composer, { props })
  await page.locator('textarea').fill('Local text to preserve')
  let saving = false
  let release
  const gate = new Promise(resolve => { release = resolve })
  await page.route('**/api/chat/rooms/room-a/draft', async route => {
    if (route.request().method() === 'GET') return route.fulfill({ json: { revision: 4, content: null } })
    saving = true
    if (failure === 'pending') await gate
    return route.fulfill({ status: failure === 'pending' ? 503 : failure, json: { detail: 'Synthetic autosave interruption' } })
  })
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect.poll(() => saving).toBe(true)
  await page.route('**/api/chat/rooms/room-a/draft/files/*', route => route.fulfill({ status: 503, json: { detail: 'Synthetic upload autosave interruption' } }))
  await page.locator('input[type=file]').setInputFiles({ name: 'local.txt', mimeType: 'text/plain', buffer: Buffer.from('Local attachment bytes') })
  await expect(page.locator('textarea')).toHaveValue('Local text to preserve')
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  try {
    await expect.poll(() => page.evaluate(() => window.testApp.events.filter(e => e.name === 'send').length)).toBe(1)
    const sent = await page.evaluate(async () => {
      const args = window.testApp.events.find(e => e.name === 'send').args
      return { text: args[0], file: await args[1]?.[0]?.text(), errors: window.testApp.events.filter(e => e.name === 'error').length }
    })
    expect(sent).toEqual({ text: 'Local text to preserve', file: 'Local attachment bytes', errors: 0 })
    await acknowledge(page, false)
    await expect(page.locator('textarea')).toHaveValue('Local text to preserve')
  } finally { release() }
})

test('a previous composer cannot overwrite the recovery snapshot after remount', async ({ page }) => {
  await jsonRoute(page, '**/api/chat/emojis/frequent', { items: [] })
  let release
  let started = false
  const gate = new Promise(resolve => { release = resolve })
  await page.route('**/api/chat/rooms/room-a/draft', async route => {
    if (route.request().method() === 'GET') return route.fulfill({ json: { revision: 0, content: null } })
    started = true
    const body = route.request().postDataJSON()
    await gate
    return route.fulfill({ json: { revision: 1, content: body.content } })
  })
  await mount(page, composer, { props })
  await page.locator('textarea').fill('Before navigation')
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect.poll(() => started).toBe(true)
  await mount(page, composer, { props })
  await page.locator('textarea').fill('After remount')
  release()
  await expect.poll(async () => (await local(page)).content.text).toBe('After remount')
  await expect(page.locator('textarea')).toHaveValue('After remount')
})

test('a second attachment selected during an upload is sent from local bytes without waiting', async ({ page }) => {
  await jsonRoute(page, '**/api/chat/emojis/frequent', { items: [] })
  let release
  let uploads = 0
  const gate = new Promise(resolve => { release = resolve })
  await page.route('**/api/chat/rooms/room-a/draft/files/*', async route => {
    uploads += 1
    const index = uploads
    if (index === 1) await gate
    return route.fulfill({ json: { key: route.request().url().split('/').at(-1), name: `file-${index}.txt`, mime: 'text/plain', size: 1, uploaded: true } })
  })
  await mount(page, composer, { props })
  await page.locator('input[type=file]').setInputFiles({ name: 'file-1.txt', mimeType: 'text/plain', buffer: Buffer.from('A') })
  await expect.poll(() => uploads).toBe(1)
  await page.locator('input[type=file]').setInputFiles({ name: 'file-2.txt', mimeType: 'text/plain', buffer: Buffer.from('B') })
  await expect(page.getByRole('button', { name: 'Remove file-2.txt', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  await expect.poll(() => page.evaluate(() => window.testApp.events.filter(e => e.name === 'send').length)).toBe(1)
  const sent = await page.evaluate(async () => Promise.all(window.testApp.events.find(e => e.name === 'send').args[1].map(async file => [file.name, await file.text()])))
  expect(sent).toEqual([['file-1.txt', 'A'], ['file-2.txt', 'B']])
  await acknowledge(page, true)
  release()
  await expect(page.getByRole('button', { name: 'Remove file-2.txt', exact: true })).toHaveCount(0)
})

for (const keepLocal of [true, false]) test(`${keepLocal ? 'a nonempty' : 'an empty'} local draft resolves a different remote snapshot automatically`, async ({ page }) => {
  await jsonRoute(page, '**/api/chat/emojis/frequent', { items: [] })
  await mount(page, composer, { props })
  await page.locator('textarea').fill('Preferred local draft')
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect.poll(async () => (await local(page)).dirty).toBe(false)
  if (!keepLocal) await page.evaluate(async () => {
    const { draftKey, readLocalDraft, writeLocalDraft } = await import('/app/chat/drafts.ts')
    const key = draftKey(1, 'room-a', localStorage.getItem('galaris:session-generation') ?? '')
    writeLocalDraft(key, { ...readLocalDraft(key), content: null, dirty: true })
  })
  let remote = { revision: 7, content: { client_message_id: '00000000-0000-4000-8000-000000000055', files: [], resources: [], effort: 2, text: 'Different remote draft' } }
  await page.route('**/api/chat/rooms/room-a/draft', route => {
    if (route.request().method() === 'PUT') {
      const body = route.request().postDataJSON()
      if (body.expected_revision !== remote.revision) return route.fulfill({ status: 409, json: { detail: 'Synthetic conflict' } })
      remote = { revision: remote.revision + 1, content: body.content }
    }
    return route.fulfill({ json: remote })
  })
  await mount(page, composer, { props })
  const expected = keepLocal ? 'Preferred local draft' : 'Different remote draft'
  await expect(page.locator('textarea')).toHaveValue(expected)
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect.poll(() => remote.content?.text).toBe(expected)
  expect(await page.evaluate(() => window.testApp.events.filter(e => e.name === 'error').length)).toBe(0)
})

test('two login sessions of the same user restore their own local drafts', async ({ page }) => {
  await jsonRoute(page, '**/api/chat/emojis/frequent', { items: [] })
  let active = 'first'
  const remotes = new Map()
  await page.route('**/api/chat/rooms/room-a/draft', route => {
    if (route.request().method() === 'PUT') {
      const body = route.request().postDataJSON()
      remotes.set(active, { revision: body.expected_revision + 1, content: body.content })
    }
    return route.fulfill({ json: remotes.get(active) ?? { revision: 0, content: null } })
  })
  await mount(page, composer, { props })
  for (const [session, text] of [['first', 'First session draft'], ['second', 'Second session draft']]) {
    active = session
    await page.evaluate(value => localStorage.setItem('galaris:session-generation', value), session)
    await mount(page, composer, { props })
    await expect(page.locator('textarea')).toHaveValue('')
    await page.locator('textarea').fill(text)
    await page.evaluate(() => window.dispatchEvent(new Event('online')))
    await expect.poll(async () => (await local(page)).dirty).toBe(false)
  }
  active = 'first'
  await page.evaluate(() => localStorage.setItem('galaris:session-generation', 'first'))
  await mount(page, composer, { props })
  await expect(page.locator('textarea')).toHaveValue('First session draft')
})

test('a save arriving after successful local publication cannot resurrect the sent draft', async ({ page }) => {
  await jsonRoute(page, '**/api/chat/emojis/frequent', { items: [] })
  let release
  const gate = new Promise(resolve => { release = resolve })
  let remote = { revision: 0, content: null }, started = false
  await page.route('**/api/chat/rooms/room-a/draft', async route => {
    if (route.request().method() === 'PUT') {
      const body = route.request().postDataJSON()
      if (!started) { started = true; await gate }
      remote = { revision: remote.revision + 1, content: body.content }
    }
    return route.fulfill({ json: remote })
  })
  await mount(page, composer, { props })
  await page.locator('textarea').fill('Text before pending save')
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect.poll(() => started).toBe(true)
  await page.locator('textarea').fill('Latest text actually sent')
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  await expect.poll(() => page.evaluate(() => window.testApp.events.filter(e => e.name === 'send').length)).toBe(1)
  await acknowledge(page, true)
  await expect(page.locator('textarea')).toHaveValue('')
  release()
  await expect.poll(() => remote.revision).toBeGreaterThan(1)
  expect(remote.content).toBeNull()
  await expect(page.locator('textarea')).toHaveValue('')
})

for (const concurrent of [false, true]) test(concurrent
  ? 'posting a subset preserves another editor’s next revision and its private files'
  : 'posting a subset waits for the draft removal to commit before retiring private files', async ({ page }) => {
  await jsonRoute(page, '**/api/chat/emojis/frequent', { items: [] })
  const files = ['first.txt', 'second.txt'].map((name, i) => ({
    name, mime: 'text/plain', uploaded: true, size: 12, key: '00000000-0000-4000-8000-00000000000' + i,
  }))
  let remote = { revision: 3, content: {
    client_message_id: '00000000-0000-4000-8000-000000000051', text: 'Ready to send', files, resources: [], effort: 2,
  } }
  const premature = []
  const retired = []
  await page.route('**/api/chat/rooms/room-a/draft', route => {
    if (route.request().method() === 'PUT') {
      const body = route.request().postDataJSON()
      if (body.expected_revision !== remote.revision) return route.fulfill({ status: 409, json: { detail: 'Stale revision' } })
      remote = { revision: remote.revision + 1, content: body.content }
    }
    return route.fulfill({ json: remote })
  })
  await page.route('**/api/chat/rooms/room-a/draft/files/*', route => {
    const key = route.request().url().split('/').at(-1)
    if (remote.content?.files.some(file => file.key === key)) {
      premature.push(key)
      return route.fulfill({ status: 409, json: { detail: 'Still in the draft' } })
    }
    retired.push(key)
    return route.fulfill({ status: 204 })
  })
  await mount(page, composer, { props })
  await page.locator('.attachment-item').filter({ hasText: 'first.txt' }).hover()
  await page.getByRole('button', { name: 'Remove first.txt', exact: true }).click()
  await page.getByRole('button', { name: 'Post', exact: true }).click()
  await expect.poll(() => page.evaluate(() => window.testApp.events.filter(event => event.name === 'send').length)).toBe(1)
  if (concurrent) remote = { revision: 4, content: {
    ...remote.content, client_message_id: '00000000-0000-4000-8000-000000000052', text: 'Still editing',
  } }
  await acknowledge(page, true)
  if (concurrent) {
    await expect(page.locator('textarea')).toHaveValue('Still editing')
    await expect.poll(async () => (await local(page)).dirty).toBe(false)
    expect(remote.content.files).toEqual(files)
    expect((await local(page)).removedKeys).toEqual([])
    expect(retired).toEqual([])
    // The restored draft can still be discarded deliberately.
    for (const { name } of files) {
      await page.locator('.attachment-item').filter({ hasText: name }).hover()
      await page.getByRole('button', { name: 'Remove ' + name, exact: true }).click()
    }
    await page.locator('textarea').fill('')
    await page.evaluate(() => window.dispatchEvent(new Event('online')))
  }
  await expect(page.locator('textarea')).toHaveValue('')
  await expect.poll(() => remote.content).toBeNull()
  await expect.poll(() => retired.length).toBe(2)
  expect(new Set(retired)).toEqual(new Set(files.map(item => item.key)))
  expect(premature).toEqual([])
})
