import { test, expect, mount, jsonRoute, setPrivileges } from './fixtures.mjs'

const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR4nGP8/x8AAwMCAHwG0LwAAAAASUVORK5CYII=', 'base64')
const harness = 'test-support/browser/AgentAvatarHarness.vue'

async function seedPreviousPortraitCache(page, keepOpen = false) {
  await page.goto('/test-support/browser/index.html')
  await page.evaluate(async hold => {
    const database = await new Promise((resolve, reject) => {
      const request = indexedDB.open('galaris-session-images', 1)
      request.onupgradeneeded = () => request.result.createObjectStore('images', { keyPath: ['scope', 'key'] })
      request.onsuccess = () => resolve(request.result)
      request.onerror = () => reject(request.error)
    })
    await new Promise((resolve, reject) => {
      const tx = database.transaction('images', 'readwrite')
      tx.oncomplete = resolve
      tx.onabort = () => reject(tx.error)
      for (const scope of ['chat', 'management']) tx.objectStore('images').put({
        scope, key: 'first', group: 'agent', session: 'synthetic', savedAt: 1, blob: new Blob(['image']),
      })
    })
    if (hold) window.closeLegacyCache = () => database.close()
    else database.close()
  }, keepOpen)
}

test('portrait cache migrates existing entries and enforces both limits across replacements and removals', async ({ page }) => {
  await seedPreviousPortraitCache(page)
  const result = await page.evaluate(async () => {
    const { readStoredImage, saveStoredImage, discardStoredImage, removeStoredImages } = await import('/core/util/sessionImageStorage.ts')
    const read = key => readStoredImage('chat', key)
    const save = (key, blob, version) => saveStoredImage({ group: 'agent', scope: 'chat', session: 'synthetic', key, blob, version }, () => true)
    const original = await read('first')
    const migrated = await original?.blob.text()
    await save('first', new Blob(['new']), 'replacement')
    await discardStoredImage(original)
    const replaced = await (await read('first'))?.blob.text()
    await removeStoredImages('synthetic', { group: 'agent', key: 'first' })
    const cleared = !(await read('first')) && !(await readStoredImage('management', 'first'))
    const small = new Blob(['x'])
    await save('0', small)
    await Promise.all(Array.from({ length: 512 }, (_, index) => save(String(index + 1), small)))
    const bounded = !(await read('0')) && Boolean(await read('512'))
    const unit = new Blob([new Uint8Array(1024 * 1024)])
    await save('full', new Blob(Array(64).fill(unit)))
    const full = !(await read('512')) && (await read('full'))?.blob.size
    await save('full', small)
    await save('next', small)
    const reused = Boolean(await read('full')) && Boolean(await read('next'))
    return { migrated, replaced, cleared, bounded, full, reused }
  })
  expect(result).toEqual({ migrated: 'image', replaced: 'new', cleared: true, bounded: true, full: 64 * 1024 * 1024, reused: true })
})

test('an older tab cannot stall portraits or restore an image invalidated during the upgrade', async ({ page }) => {
  await seedPreviousPortraitCache(page, true)
  await page.evaluate(async () => {
    const storage = await import('/core/util/sessionImageStorage.ts')
    await storage.removeStoredImages('synthetic', { group: 'agent', key: 'first' })
  })
  const peer = await page.context().newPage()
  await peer.goto('/test-support/browser/index.html')
  const delayed = await peer.evaluate(async () => {
    const storage = await import('/core/util/sessionImageStorage.ts')
    return Boolean(await storage.readStoredImage('chat', 'first'))
  })
  expect(delayed).toBe(false)
  await peer.close()
  await page.evaluate(() => window.closeLegacyCache())
  await expect.poll(() => page.evaluate(async () => {
    const storage = await import('/core/util/sessionImageStorage.ts')
    await storage.saveStoredImage({
      scope: 'chat', key: 'new', group: 'agent', session: 'synthetic', blob: new Blob(['portrait']),
    }, () => true)
    return [Boolean(await storage.readStoredImage('chat', 'new')), Boolean(await storage.readStoredImage('chat', 'first'))]
  })).toEqual([true, false])
})

test('portrait storage retries after an IndexedDB open error without a page reload', async ({ page }) => {
  await page.goto('/test-support/browser/index.html')
  const result = await page.evaluate(async () => {
    const storage = await import('/core/util/sessionImageStorage.ts')
    const run = request => new Promise((resolve, reject) => {
      request.onsuccess = () => resolve(request.result)
      request.onerror = () => reject(request.error)
    })
    const name = 'galaris-session-images'
    const newer = await run(indexedDB.open(name, 100))
    newer.close()
    const missing = await storage.readStoredImage('chat', 'first')
    await run(indexedDB.deleteDatabase(name))
    await storage.saveStoredImage({
      scope: 'chat', key: 'first', group: 'agent', session: 'synthetic', blob: new Blob(['portrait']),
    }, () => true)
    const stored = await storage.readStoredImage('chat', 'first')
    return [Boolean(missing), await stored?.blob.text()]
  })
  expect(result).toEqual([false, 'portrait'])
})

test('a failed portrait purge invalidates already queued disk reads without discarding a cancelled replacement', async ({ page }) => {
  await seedPreviousPortraitCache(page)
  const result = await page.evaluate(async () => {
    const storage = await import('/core/util/sessionImageStorage.ts')
    const read = () => storage.readStoredImage('chat', 'first')
    const original = await read()
    let active = true
    await storage.saveStoredImage({ ...original, blob: new Blob(['cancelled']) }, () => {
      const current = active
      active = false
      return current
    })
    const preserved = await (await read())?.blob.text()
    const transaction = IDBDatabase.prototype.transaction
    IDBDatabase.prototype.transaction = function (...args) {
      const tx = transaction.apply(this, args)
      if (tx.mode === 'readwrite') {
        IDBDatabase.prototype.transaction = transaction
        queueMicrotask(() => tx.abort())
      }
      return tx
    }
    const [, queued] = await Promise.all([
      storage.removeStoredImages('synthetic', { group: 'agent', key: 'first' }), read(),
    ])
    return [preserved, Boolean(queued), Boolean(await read())]
  })
  expect(result).toEqual(['image', false, false])
})

for (const width of [390, 1440]) {
  test(`replacing and deleting a user's photo updates chat, share and selection views (${width}px)`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 })
    const original = '/api/auth/avatars/synthetic-original'
    const replacement = '/api/auth/avatars/synthetic-new'
    const other = '/api/auth/avatars/synthetic-other'
    const user = { id: 1, email: 'avatar@example.invalid', display_name: 'Synthetic account', avatar_url: original }
    let reject = true
    await page.route('**/api/auth/me/avatar', route => {
      if (route.request().method() === 'POST' && reject) return route.fulfill({ status: 422, json: { detail: 'Synthetic rejected upload' } })
      return route.fulfill({ json: { ...user, avatar_url: route.request().method() === 'DELETE' ? null : replacement } })
    })
    await page.route('**/api/auth/avatars/*', route => route.fulfill({ contentType: 'image/png', body: png }))
    await mount(page, 'test-support/browser/UserAvatarHarness.vue', { props: { original, other }, user, dark: width < 1024 })
    const portraits = page.getByRole('img', { name: 'Synthetic account', exact: true })
    const otherPortrait = page.getByRole('img', { name: 'Another account', exact: true })
    const sources = () => portraits.evaluateAll(nodes => nodes.map(node => node.getAttribute('src')))
    const upload = () => page.evaluate(() => window.testApp.auth.uploadAvatar(
      new File(['synthetic'], 'synthetic.png', { type: 'image/png' }),
    ).then(() => true, () => false))

    await expect.poll(sources).toEqual([original, original, original])
    expect(await upload()).toBe(false)
    await expect.poll(sources).toEqual([original, original, original])
    reject = false
    expect(await upload()).toBe(true)
    await expect.poll(sources).toEqual([replacement, replacement, replacement])
    await expect(otherPortrait).toHaveAttribute('src', other)
    await page.evaluate(() => window.testApp.auth.deleteAvatar())
    await expect(portraits).toHaveCount(0)
    await expect(otherPortrait).toHaveAttribute('src', other)
    await jsonRoute(page, '**/api/auth/me', { ...user, avatar_url: replacement, language: 'en' })
    await page.evaluate(() => window.testApp.emitSocket('user_avatar.self', { data: {} }))
    await expect.poll(sources).toEqual([replacement, replacement, replacement])
  })
}

test('both authorized avatar endpoints reuse their own portraits after a full page reload', async ({ page }) => {
  const started = Date.UTC(2026, 0, 1)
  await page.clock.setFixedTime(new Date(started))
  await page.addInitScript(() => {
    if (!localStorage.getItem('galaris:session-generation')) {
      localStorage.setItem('access_token', 'component-test')
      localStorage.setItem('galaris:session-generation', 'avatar-reload-test')
    }
  })
  let removed = false
  let management = 0, chat = 0
  await page.route(/\/api\/agents\/7\/avatar(?:\?.*)?$/, route => {
    if (route.request().method() === 'DELETE') {
      removed = true
      return route.fulfill({ status: 204 })
    }
    management++
    return removed ? route.fulfill({ status: 404 }) : route.fulfill({ contentType: 'image/png', body: png })
  })
  await page.route('**/api/chat/agents/7/avatar', route => {
    chat++
    return removed ? route.fulfill({ status: 404 }) : route.fulfill({ contentType: 'image/png', body: png })
  })
  async function expectPortraits(expectedReads) {
    await mount(page, harness, { props: { showChat: true }, privileges: ['AGENT_ACCESS', 'CONVERSATION_ACCESS'] })
    const portraits = page.getByRole('img', { name: 'Test Agent' })
    await expect(portraits).toHaveCount(3)
    await expect.poll(() => portraits.evaluateAll(images => images.map(image => image.naturalWidth))).toEqual([1, 1, 1])
    expect([management, chat]).toEqual([expectedReads, expectedReads])
  }
  await expectPortraits(1)
  await page.clock.setFixedTime(new Date(started + 59_000))
  await expectPortraits(1)

  // Restoring from disk must not buy another minute in memory.
  await page.clock.setFixedTime(new Date(started + 60_001))
  const portraits = page.getByRole('img', { name: 'Test Agent' })
  await page.evaluate(() => window.testApp.setProps({ showManagement: false, showChat: false }))
  await expect(portraits).toHaveCount(0)
  await page.evaluate(() => window.testApp.setProps({ showManagement: true, showChat: true }))
  await expect(portraits).toHaveCount(3)
  expect([management, chat]).toEqual([2, 2])
  await setPrivileges(page, [])
  await expect(portraits).toHaveCount(0)
  await page.evaluate(() => window.testApp.setProps({ showChat: false, hasAvatar: false }))
  await expect(page.locator('.management-avatars')).toHaveText('TATA')
  expect([management, chat]).toEqual([2, 2])
  await expectPortraits(3)

  await page.evaluate(() => window.testApp.setProps({ showManagement: false, showChat: false }))
  await page.evaluate(async () => {
    const { clearStoredSession, saveAccessToken } = await import('/core/api.ts')
    clearStoredSession()
    saveAccessToken('second-user')
  })
  await expectPortraits(4)
  await page.evaluate(() => window.testApp.setProps({ showManagement: false, showChat: false }))
  await page.evaluate(async () => {
    const { agentService } = await import('/app/agent/services/agentService.ts')
    await agentService.deleteAvatar(7)
  })
  await mount(page, harness, { props: { showChat: true } })
  await expect.poll(() => [management, chat]).toEqual([5, 5])
  await expect(page.getByRole('img', { name: 'Test Agent' })).toHaveCount(0)
})

test('a same-role privilege refresh rechecks only visible portraits with retained access', async ({ page }) => {
  let management = 0, chat = 0
  await page.route(/\/api\/agents\/7\/avatar(?:\?.*)?$/, route => {
    management++
    return route.fulfill({ contentType: 'image/png', body: png })
  })
  await page.route('**/api/chat/agents/7/avatar', route => {
    chat++
    return route.fulfill({ contentType: 'image/png', body: png })
  })
  await mount(page, harness, { props: { showChat: true }, privileges: ['CHAT_ACCESS', 'TEAM_ACCESS', 'DOCUMENT_ACCESS'] })
  const portraits = page.getByRole('img', { name: 'Test Agent' })
  await expect(portraits).toHaveCount(3)
  expect([management, chat]).toEqual([1, 1])
  await setPrivileges(page, ['CHAT_ACCESS', 'TEAM_ACCESS'])
  await expect.poll(() => [management, chat]).toEqual([2, 2])
  await expect(portraits).toHaveCount(3)
  await page.evaluate(() => window.testApp.setProps({ hasAvatar: false }))
  await expect(portraits).toHaveCount(1)
  await setPrivileges(page, ['CHAT_ACCESS', 'TEAM_ACCESS', 'DOCUMENT_ACCESS'])
  await expect.poll(() => chat).toBe(3)
  await expect(portraits).toHaveCount(1)
  expect(management).toBe(2)
  await page.evaluate(() => window.testApp.setProps({ hasAvatar: true }))
  await expect(portraits).toHaveCount(3)
  await setPrivileges(page, ['TEAM_ACCESS'])
  await expect(page.locator('.chat-avatar img')).toHaveCount(0)
  await expect(page.locator('.management-avatars img')).toHaveCount(2)
  expect([management, chat]).toEqual([4, 3])
})

test('a change in another tab rechecks local privileges once and restores only authorized portraits', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('access_token', 'component-test')
    localStorage.setItem('galaris:session-generation', 'peer-privilege-test')
  })
  const privileges = ['CHAT_ACCESS', 'TEAM_ACCESS', 'DOCUMENT_ACCESS']
  let management = 0, chat = 0, localChecks = 0, peerChecks = 0
  await page.route(/\/api\/agents\/7\/avatar(?:\?.*)?$/, route => {
    management++
    return route.fulfill({ contentType: 'image/png', body: png })
  })
  await page.route('**/api/chat/agents/7/avatar', route => {
    chat++
    return route.fulfill({ contentType: 'image/png', body: png })
  })
  await mount(page, harness, { props: { showChat: true }, privileges })
  const portraits = page.getByRole('img', { name: 'Test Agent' })
  await expect(portraits).toHaveCount(3)
  const peer = await page.context().newPage()
  try {
    await mount(peer, harness, { props: { showManagement: false }, privileges })
    peer.on('request', request => { if (request.url().endsWith('/api/authorize/my-privileges')) peerChecks++ })
    await page.route('**/api/authorize/my-privileges', route => {
      localChecks++
      return route.fulfill({ json: ['TEAM_ACCESS'] })
    })
    // A peer signals a change. Only the local server response determines access.
    await setPrivileges(peer, ['CHAT_ACCESS', 'TEAM_ACCESS'])
    await expect(page.locator('.chat-avatar img')).toHaveCount(0)
    await expect(page.locator('.management-avatars img')).toHaveCount(2)
    await expect.poll(() => page.evaluate(() => {
      const { privileges } = window.testApp
      return ['TEAM_ACCESS', 'CHAT_ACCESS', 'DOCUMENT_ACCESS'].map(code => privileges.hasPrivilege(code))
    })).toEqual([true, false, false])
    expect([management, chat, localChecks, peerChecks]).toEqual([2, 1, 1, 1])
  } finally { await peer.close() }
})

test('text and phone histories display and reuse portraits without the administration catalogue', async ({ page }, testInfo) => {
  const date = '2026-01-01T12:00:00Z'
  const agent = { agent_id: 7, agent_name: 'Test Agent', room_id: 'synthetic-room' }
  const rows = (row) => Array.from({ length: 8 }, (_, index) => ({ ...agent, ...row, id: `synthetic-${index}` }))
  await jsonRoute(page, '**/api/agents/selection?scope=management', [{ id: 7, label: 'Test Agent', has_avatar: true }])
  await jsonRoute(page, '**/api/conversations/messages?*', {
    items: rows({ created_at: date, channel_kind: 'telegram', payload: { text: 'Synthetic message' }, aggregated_message_count: 1 }),
    page: 1, page_size: 50, total: 8, summary: { idle: 8, ready: 0, running: 0, errors: 0 },
  })
  await jsonRoute(page, '**/api/voice/conversations?*', {
    items: rows({ started_at: date, duration: 5, transport_kind: 'sip', status: 'COMPLETED', turn_count: 0, turns: [] }),
    page: 1, page_size: 50, total: 8, summary: { active: 0, completed: 8, cancelled: 0, errors: 0 },
  })
  let reads = 0
  await page.route(/\/api\/agents\/7\/avatar(?:\?.*)?$/, route => {
    reads++
    return route.fulfill({ contentType: 'image/svg+xml',
      body: '<svg xmlns="http://www.w3.org/2000/svg" width="48" height="48"><rect width="48" height="48" fill="#2364aa"/><circle cx="24" cy="16" r="8" fill="#fff"/><ellipse cx="24" cy="41" rx="15" ry="13" fill="#fff"/></svg>',
    })
  })
  await mount(page, 'app/index/pages/work.vue', {
    route: '/work', shell: true, privileges: ['CONVERSATION_ACCESS', 'VOICE_HISTORY_ACCESS'],
  })
  for (const [history, tab] of [['text', 'Text conversations'], ['phone', 'Phone calls'], ['reopened', 'Text conversations']]) {
    const currentTab = page.getByRole('tab', { name: tab })
    await currentTab.click()
    await expect(currentTab).toHaveAttribute('aria-selected', 'true')
    const searchLabel = history === 'phone' ? 'Search rooms and transcripts' : 'Search a message, conversation, or participant'
    await expect(page.getByRole('textbox', { name: searchLabel, exact: true })).toBeVisible()
    for (const [width, dark] of [[1440, false], [390, true]]) {
      await page.setViewportSize({ width, height: 900 })
      await page.evaluate(dark => window.testApp.dark(dark), dark)
      const rows = width < 1024
        ? page.locator(history === 'phone' ? '.voice-mobile-card' : '.conversation-mobile-card')
        : page.getByRole('table')
      const portraits = rows.getByRole('img', { name: 'Test Agent' })
      await expect(portraits).toHaveCount(8)
      await expect.poll(() => portraits.evaluateAll(images => images.map(image => image.naturalWidth))).toEqual(Array(8).fill(48))
      await portraits.first().scrollIntoViewIfNeeded()
      await page.screenshot({ path: testInfo.outputPath(`${history}-${width}.png`) })
    }
    expect(reads).toBe(1)
  }
})

test('owner and activity avatars share missing results and see a newly uploaded portrait', async ({ page }) => {
  let uploaded = false, reads = 0
  await page.route(/\/api\/agents\/7\/avatar(?:\?.*)?$/, route => {
    if (route.request().method() === 'POST') { uploaded = true; return route.fulfill({ status: 204 }) }
    reads++
    return uploaded ? route.fulfill({ contentType: 'image/png', body: png }) : route.fulfill({ status: 404 })
  })
  await mount(page, harness, { privileges: ['TEAM_ACCESS', 'DOCUMENT_ACCESS'] })
  await expect.poll(() => reads).toBe(1)
  await expect(page.locator('.management-avatars')).toHaveText('TATA')
  await page.evaluate(() => window.testApp.mount({
    component: 'app/share/components/OwnerAvatar.vue',
    props: { owner: { kind: 'agent', id: 7, label: 'Test Agent' } },
  }))
  await expect(page.locator('.user-avatar')).toHaveText('TA')
  await page.evaluate(async () => {
    const { agentService } = await import('/app/agent/services/agentService.ts')
    await agentService.uploadAvatar(7, new File(['synthetic'], 'avatar.png', { type: 'image/png' }))
  })
  await expect(page.getByRole('img', { name: 'Test Agent' })).toHaveJSProperty('naturalWidth', 1)
  expect(reads).toBe(2)
  await setPrivileges(page, ['TEAM_ACCESS'])
  await expect.poll(() => reads).toBe(3)
  await expect(page.getByRole('img', { name: 'Test Agent' })).toHaveJSProperty('naturalWidth', 1)
  await page.evaluate(component => window.testApp.mount({ component }), harness)
  await expect(page.getByRole('img', { name: 'Test Agent' })).toHaveCount(2)
  expect(reads).toBe(3)
})

test('management avatars reuse cached bytes across mounts while each consumer owns its image URL', async ({ page }) => {
  await page.clock.install()
  let reads = 0
  await page.route(/\/api\/agents\/7\/avatar(?:\?.*)?$/, route => { reads++; return route.fulfill({ contentType: 'image/png', body: png }) })
  await mount(page, harness)
  const images = page.locator('.management-avatars img')
  await expect(images).toHaveCount(2)
  await expect(images.first()).toHaveJSProperty('naturalWidth', 1)
  expect(reads).toBe(1)
  const previous = await images.first().getAttribute('src')
  await page.evaluate(() => window.testApp.setProps({ showManagement: false }))
  await expect(images).toHaveCount(0)
  await page.evaluate(() => window.testApp.setProps({ showManagement: true }))
  await expect(images).toHaveCount(2)
  await expect(images.first()).toHaveJSProperty('naturalWidth', 1)
  expect(reads).toBe(1)
  await expect(images.first()).not.toHaveAttribute('src', previous)
  expect(await page.evaluate(async () => {
    const { agentService } = await import('/app/agent/services/agentService.ts')
    const [first, second] = await Promise.all([agentService.getAvatarBlobUrl(7), agentService.getAvatarBlobUrl(7)])
    URL.revokeObjectURL(first)
    const valid = (await fetch(second)).ok
    URL.revokeObjectURL(second)
    return valid && first !== second
  })).toBe(true)
  expect(reads).toBe(1)
  // Catalogue refreshes must invalidate a portrait even while has_avatar stays true.
  const cached = await images.first().getAttribute('src')
  await page.evaluate(async () => {
    const { useAgentStore } = await import('/app/agent/stores/agentStore.ts')
    useAgentStore(window.testApp.pinia).agents = [{
      id: 7, first_name: 'Test', last_name: 'Agent', has_avatar: true,
      updated_at: '2026-01-01T12:00:00Z',
    }]
  })
  await expect.poll(() => reads).toBe(2)
  await expect(images.first()).toHaveJSProperty('naturalWidth', 1)
  await expect(images.first()).not.toHaveAttribute('src', cached)
  await page.clock.fastForward(120_000)
  await page.evaluate(() => window.testApp.setProps({ showManagement: false }))
  await expect(images).toHaveCount(0)
  await page.evaluate(() => window.testApp.setProps({ showManagement: true }))
  await expect(images).toHaveCount(2)
  await expect(images.first()).toHaveJSProperty('naturalWidth', 1)
  expect(reads).toBe(2)
})

test('successful avatar replacement invalidates both authorized endpoints and logout clears mounted images', async ({ page }) => {
  let management = 0, chat = 0
  await page.route(/\/api\/agents\/7\/avatar(?:\?.*)?$/, route => {
    if (route.request().method() === 'POST') return route.fulfill({ status: 204 })
    management++
    return route.fulfill({ contentType: 'image/png', body: png })
  })
  await page.route('**/api/chat/agents/7/avatar', route => { chat++; return route.fulfill({ contentType: 'image/png', body: png }) })
  await mount(page, harness, { props: { showChat: true } })
  await expect(page.locator('img')).toHaveCount(3)
  const first = await page.locator('.management-avatars img').first().getAttribute('src')
  await page.evaluate(async () => {
    const { agentService } = await import('/app/agent/services/agentService.ts')
    await agentService.uploadAvatar(7, new File(['synthetic'], 'avatar.png', { type: 'image/png' }))
  })
  await expect.poll(() => [management, chat]).toEqual([2, 2])
  await expect(page.locator('img')).toHaveCount(3)
  await expect(page.locator('.management-avatars img').first()).not.toHaveAttribute('src', first)
  await page.evaluate(() => window.dispatchEvent(new CustomEvent('galaris:auth-token-changed', { detail: null })))
  await expect(page.locator('img')).toHaveCount(0)
  await page.evaluate(() => window.dispatchEvent(new CustomEvent('galaris:auth-token-changed', { detail: 'new-session' })))
  await expect(page.locator('img')).toHaveCount(3)
  expect([management, chat]).toEqual([3, 3])
})

test('a deletion in another tab refreshes mounted portraits and stops a late chat response from restoring the old image', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('access_token', 'component-test')
    localStorage.setItem('galaris:session-generation', 'peer-avatar-test')
  })
  let removed = false, release, management = 0, chat = 0
  await page.route(/\/api\/agents\/7\/avatar(?:\?.*)?$/, route => {
    management++
    return removed ? route.fulfill({ status: 404 }) : route.fulfill({ contentType: 'image/png', body: png })
  })
  await page.route('**/api/chat/agents/7/avatar', async route => {
    chat++
    if (removed) return route.fulfill({ status: 404 })
    await new Promise(resolve => { release = resolve })
    await route.fulfill({ contentType: 'image/png', body: png })
  })
  await mount(page, harness, { props: { showChat: true } })
  await expect(page.locator('.management-avatars img')).toHaveCount(2)
  await expect.poll(() => Boolean(release)).toBe(true)
  const peer = await page.context().newPage()
  await peer.route('**/api/agents/7/avatar', route => {
    removed = true
    return route.fulfill({ status: 204 })
  })
  await peer.goto('/test-support/browser/index.html')
  await peer.evaluate(async () => {
    const { agentService } = await import('/app/agent/services/agentService.ts')
    await agentService.deleteAvatar(7)
  })
  await expect.poll(() => [management, chat]).toEqual([2, 2])
  release()
  await expect(page.locator('img')).toHaveCount(0)
  await peer.close()
  await mount(page, harness, { props: { showChat: true } })
  await expect.poll(() => [management, chat]).toEqual([3, 3])
  await expect(page.locator('img')).toHaveCount(0)
})

test('chat access cannot populate the management cache and removing an avatar clears existing consumers', async ({ page }) => {
  let removed = false
  let managementReads = 0
  await page.route('**/api/chat/agents/7/avatar', route => removed ? route.fulfill({ status: 404 }) : route.fulfill({ contentType: 'image/png', body: png }))
  await page.route(/\/api\/agents\/7\/avatar(?:\?.*)?$/, route => {
    if (route.request().method() === 'DELETE') { removed = true; return route.fulfill({ status: 204 }) }
    managementReads++
    return route.fulfill({ status: 403 })
  })
  await mount(page, harness, { props: { showManagement: false, showChat: true } })
  await expect(page.locator('.chat-avatar img')).toHaveJSProperty('naturalWidth', 1)
  await page.evaluate(() => window.testApp.setProps({ showManagement: true }))
  await expect.poll(() => managementReads).toBe(1)
  await expect(page.locator('.management-avatars')).toHaveText('TATA')
  await page.evaluate(async () => {
    const { agentService } = await import('/app/agent/services/agentService.ts')
    await agentService.deleteAvatar(7)
  })
  await expect(page.locator('img')).toHaveCount(0)
})

test('agent selectors share reads by scope, survive one cancelled reader and return independent copies', async ({ page }) => {
  const reads = []
  await page.route('**/api/agents/selection?scope=*', route => {
    reads.push(new URL(route.request().url()).searchParams.get('scope'))
    return route.fulfill({ json: [
      { id: 7, label: 'Émile Exemple', has_avatar: false },
      { id: 8, label: 'Zoé Exemple', has_avatar: false },
    ] })
  })
  await mount(page, harness, { props: { showManagement: false } })
  reads.length = 0
  const result = await page.evaluate(async () => {
    const { getAgentSelection } = await import('/app/agent/stores/agentStore.ts')
    const controller = new AbortController()
    const cancelled = getAgentSelection('management', controller.signal)
      .then(() => 'unexpected success', error => error.name)
    const selections = Promise.all([
      getAgentSelection('management'), getAgentSelection('management'), getAgentSelection('teams'),
    ])
    controller.abort()
    const [first, second, teams] = await selections
    first[0].label = 'Locally edited'
    await getAgentSelection('management')
    return { labels: [second[0].label, teams[0].label], ids: second.map(agent => agent.id), cancelled: await cancelled }
  })
  expect(result).toEqual({ labels: ['Émile Exemple', 'Émile Exemple'], ids: [7, 8], cancelled: 'AbortError' })
  expect(reads.sort()).toEqual(['management', 'teams'])
})
