import { seedAccount } from '../account.mjs'
import { createDocument } from '../documents.mjs'
import { globalSubscriptions, leaveLoadingDocument, observeSubscriptions } from '../document-subscription-race.mjs'
import { test, expect } from '@playwright/test'

async function signIn(page, fixture) {
  await page.goto('/user/login')
  await page.locator('input[type=email]').fill(fixture.email)
  await page.locator('input[type=password]').fill(fixture.password)
  await page.locator('button[type=submit]').click()
  await expect(page.locator('.user-menu-wrapper').first()).toBeVisible()
  await expect(page).toHaveURL(/\/(?:welcome)?$/)
}

// Read-only navigation needs a real session, but repeated password logins
// would compete with the login and recovery tests for the server's IP quota.
// Each context starts with its own empty browser storage.
let readerToken
async function openReader(page, request) {
  if (!readerToken) {
    const { email, password } = await seedAccount()
    const response = await request.post('/api/auth/login-json', { data: { email, password } })
    expect(response.status()).toBe(200)
    readerToken = (await response.json()).access_token
  }
  await page.addInitScript(token => localStorage.setItem('access_token', token), readerToken)
  await page.goto('/')
  await expect(page.locator('.user-menu-wrapper').first()).toBeVisible()
}

test('page subscriptions stop on navigation while global message notifications remain active', async ({ page, request }) => {
  const subscriptions = observeSubscriptions(page)
  await page.clock.install()
  await openReader(page, request)
  await expect.poll(subscriptions.ready).toBe(true)
  await page.locator('a[href="/params"]').first().click()
  await expect.poll(subscriptions).toEqual(globalSubscriptions)
  const consumers = [
    { path: '/goal', event: 'goal.update' },
    { path: '/documents', event: 'document.invalidate' },
    { path: '/work', tab: 'Travaux', event: 'work.update' },
    { path: '/work', tab: 'Activité LLM', event: 'llm_call.update' },
    { path: '/work', tab: 'Processus', event: 'process_run.update' },
    { path: '/work', tab: 'Appels téléphoniques', event: 'voice_conversation.update' },
  ]
  for (const { path, tab, event } of consumers) {
    for (let visit = 0; visit < 2; visit++) {
      await page.locator(`a[href="${path}"]`).first().click()
      if (tab) await page.getByRole('tab', { name: tab, exact: true }).click()
      await expect.poll(subscriptions).toContain(event)
      await page.locator('a[href="/params"]').first().click()
      if (path === '/documents') {
        // A complete library snapshot keeps its invalidation listeners for
        // at most 30 seconds. Its lifetime must end even without a new event.
        await expect(page).toHaveURL(/\/params$/)
        await page.clock.fastForward(30_001)
      }
      await expect.poll(subscriptions).toEqual(globalSubscriptions)
    }
  }
})

test('leaving goals during its initial load does not leave an orphan live subscription', async ({ page, request }) => {
  const subscriptions = observeSubscriptions(page)
  await openReader(page, request)
  await expect.poll(subscriptions.ready).toBe(true)
  await page.locator('a[href="/params"]').first().click()
  await expect.poll(subscriptions).toEqual(globalSubscriptions)
  let release
  const gate = new Promise(resolve => { release = resolve })
  let intercepted
  const ready = new Promise(resolve => { intercepted = resolve })
  let completed
  const fulfilled = new Promise(resolve => { completed = resolve })
  await page.route('**/api/goals?*', async route => {
    const response = await route.fetch()
    intercepted()
    await gate
    await route.fulfill({ response })
    completed()
  }, { times: 1 })
  try {
    await page.locator('a[href="/goal"]').first().click()
    await ready
    await expect.poll(subscriptions).toContain('goal.update')
    await page.locator('a[href="/params"]').first().click()
    release()
    await fulfilled
    await expect.poll(subscriptions).toEqual(globalSubscriptions)
  } finally { release() }
})

test('leaving a loading document editor does not restore its subscription after navigation', async ({ page, request }) => {
  const subscriptions = observeSubscriptions(page)
  const fixture = await seedAccount()
  await signIn(page, fixture)
  const token = await page.evaluate(() => localStorage.getItem('access_token'))
  const created = await createDocument(request, {
    headers: { Authorization: `Bearer ${token}`, 'X-Editorial-Profile-Version': '1' },
    data: { owner_agent_id: fixture.agent_id, title: `Pending editor ${fixture.agent_id}`,
      node_kind: 'document', media_type: 'text/html', payload: { text: '<p>Existing content</p>' } },
  })
  expect(created.ok(), await created.text()).toBeTruthy()
  const document = await created.json()
  await leaveLoadingDocument(page, document.id, subscriptions)
})

test('Dream live monitoring follows page navigation without reconnecting the socket', async ({ page, request }) => {
  const subscriptions = observeSubscriptions(page)
  const frames = []
  let connections = 0
  let polls = 0
  page.on('request', request => {
    const url = new URL(request.url())
    if (url.pathname === '/socket.io/' && url.searchParams.get('transport') === 'polling') polls++
  })
  page.on('websocket', socket => {
    if (!socket.url().includes('/socket.io/')) return
    connections++
    socket.on('framesent', ({ payload }) => {
      if (typeof payload === 'string' && payload.startsWith('42["room.display"')) frames.push(payload)
    })
  })
  await openReader(page, request)
  await expect.poll(subscriptions.ready).toBe(true)
  const initialConnections = connections
  for (const [path, room] of [['/dream', 'DreamRoom:monitoring'], ['/goal', null], ['/dream', 'DreamRoom:monitoring']]) {
    frames.length = 0
    await page.locator(`a[href="${path}"]`).first().click()
    await expect(page).toHaveURL(new RegExp(`${path}$`))
    await expect.poll(() => frames.includes(`42${JSON.stringify(['room.display', { room }])}`)).toBe(true)
    await expect(page.locator('.q-page').first()).toBeVisible()
  }
  expect(connections).toBe(initialConnections)
  expect(polls).toBe(0)
})

for (const failure of ['closed', 'silent']) {
  test(`a ${failure} WebSocket proxy still delivers page subscriptions over HTTP`, async ({ page, request }) => {
    const subscriptions = observeSubscriptions(page)
    let attempts = 0
    await page.routeWebSocket('**/socket.io/**', async socket => {
      attempts++
      if (failure === 'closed') await socket.close({ code: 1008, reason: 'Unsupported transport' })
    })
    await openReader(page, request)
    await expect.poll(() => attempts).toBeGreaterThan(0)
    await page.locator('a[href="/goal"]').first().click()
    await expect.poll(subscriptions).toContain('goal.update')
    await page.locator('a[href="/params"]').first().click()
    await expect.poll(subscriptions).toEqual(globalSubscriptions)
  })
}

test('Chat recovers a change made during disconnection without losing the current draft', async ({ page, context, request }) => {
  const fixture = await seedAccount()
  await signIn(page, fixture)
  const room = fixture.rooms[0]
  // Browsers can keep an existing localhost socket alive in offline mode.
  // Relay the real connection and explicitly close it during the outage.
  let connection
  await page.routeWebSocket('**/socket.io/**', socket => {
    socket.connectToServer()
    connection = socket
  })
  await page.goto(`/chat?room=${room}`)
  const title = page.locator('.conversation-title')
  const composer = page.locator('.composer-fields textarea')
  await expect(title).toHaveText(/^Browser /)
  const saved = page.waitForResponse(response => response.request().method() === 'PUT'
    && new URL(response.url()).pathname === `/api/chat/rooms/${room}/draft`)
  const draft = 'Keep this draft through the interruption'
  await composer.fill(draft)
  expect((await saved).ok()).toBe(true)
  const token = await page.evaluate(() => localStorage.getItem('access_token'))
  const label = 'Renamed during disconnection'
  await expect.poll(() => Boolean(connection)).toBe(true)
  await context.setOffline(true)
  try {
    await connection.close({ code: 1001, reason: 'Connection interrupted' })
    // The test request uses a separate connection to the real API.
    const changed = await request.patch(`/api/chat/rooms/${room}`, {
      headers: { Authorization: `Bearer ${token}` },
      data: { label, show_last_message: true },
    })
    expect(changed.ok(), await changed.text()).toBe(true)
    await expect(title).not.toHaveText(label)
  } finally { await context.setOffline(false) }
  await expect(title).toHaveText(label)
  await expect(composer).toHaveValue(draft)
})

test('a failed identity lookup keeps login open with its diagnostic and allows retry', async ({ page, request }) => {
  const fixture = await seedAccount()
  await page.goto('/user/login')
  await page.route('**/api/auth/me', route => route.fulfill({
    status: 503,
    contentType: 'application/json',
    body: JSON.stringify({ detail: 'Identity temporarily unavailable' }),
  }), { times: 1 })
  await page.locator('input[type=email]').fill(fixture.email)
  await page.locator('input[type=password]').fill(fixture.password)
  await page.locator('button[type=submit]').click()
  await expect(page.getByText(/Identity temporarily unavailable/)).toBeVisible()
  await expect(page).toHaveURL(/\/user\/login$/)
  await expect(page.locator('.user-menu-wrapper')).toHaveCount(0)
  await page.locator('button[type=submit]').click()
  await expect(page.locator('.user-menu-wrapper').first()).toBeVisible()
  await expect(page).toHaveURL(/\/$/)
})

test('a delayed identity response cannot restore account A after account B signs in from another tab', async ({ page, context, request }) => {
  const a = await seedAccount()
  const b = await seedAccount()
  await signIn(page, a)
  const other = await context.newPage()
  await other.goto('/')
  await expect(other.locator('.user-menu-wrapper').first()).toBeVisible()
  let release
  const gate = new Promise(resolve => { release = resolve })
  let intercepted
  const ready = new Promise(resolve => { intercepted = resolve })
  await page.route('**/api/auth/me', async route => {
    const response = await route.fetch()
    intercepted()
    await gate
    await route.fulfill({ response })
  }, { times: 1 })
  try {
    await page.reload({ waitUntil: 'domcontentloaded' })
    await ready
    await other.locator('.user-menu-wrapper').first().click()
    await other.locator('.user-menu-logout').click()
    await other.getByRole('dialog').getByRole('button').last().click()
    await expect(other.locator('.user-menu-wrapper')).toHaveCount(0)
    await signIn(other, b)
    release()
    for (const tab of [page, other]) {
      await expect.poll(() => tab.evaluate(() => JSON.parse(localStorage.getItem('user') || '{}').email)).toBe(b.email)
      await expect(tab.locator('.user-menu-wrapper').first()).toBeVisible()
    }
    // The real shared refresh cookie must also belong to B after both reloads.
    for (const tab of [page, other]) {
      await tab.reload()
      await expect.poll(() => tab.evaluate(() => JSON.parse(localStorage.getItem('user') || '{}').email)).toBe(b.email)
    }
  } finally { release(); await other.close() }
})

test('goals, processes, documents and settings load their authorized production pages', async ({ page, request }) => {
  const failures = []
  page.on('pageerror', error => failures.push(error.message))
  await openReader(page, request)
  for (const path of ['/goal', '/process', '/documents', '/memory', '/params']) {
    // Exercise the application's navigation, preserving the document and its
    // active requests as a real menu click does.
    await page.locator(`a[href="${path}"]`).first().click()
    // At desktop size the library selects the first document and records its
    // identifier in the query, sometimes before navigation has settled.
    await expect(page).toHaveURL(url => url.pathname === path)
    await expect(page.locator('.user-menu-wrapper').first()).toBeVisible()
    await expect(page.locator('.q-page').first()).toBeVisible()
    await expect(page.locator('input[type=password]')).toHaveCount(0)
    await expect(page.locator('.q-page').first()).not.toBeEmpty()
  }
  // Verify completion, not merely an empty page shell while auth is restoring.
  const preview = await page.evaluate(async () => {
    const response = await fetch('/api/processes/retention/preview', { headers: { Authorization: `Bearer ${localStorage.getItem('access_token')}` } })
    return { status: response.status, data: await response.json() }
  })
  expect(preview.status).toBe(200)
  expect(Object.keys(preview.data).sort()).toEqual(['events', 'output', 'raw_snapshot', 'runs'])
  expect(failures).toEqual([])
})

for (const width of [390, 1440]) {
  test(`memory and documents show existing data on their first direct load at ${width}px`, async ({ page, request }) => {
    await page.setViewportSize({ width, height: 1000 })
    const fixture = await seedAccount()
    await signIn(page, fixture)
    const token = await page.evaluate(() => localStorage.getItem('access_token'))
    for (const nodeKind of ['memory', 'document']) {
      const title = `First load ${nodeKind} ${fixture.agent_id}`
      const options = {
        headers: { Authorization: `Bearer ${token}`, 'X-Editorial-Profile-Version': '1' },
        data: { owner_agent_id: fixture.agent_id, title, node_kind: nodeKind,
          media_type: 'text/html', payload: { text: '<p>Existing content must load without reloading the page.</p>' } },
      }
      const created = nodeKind === 'document'
        ? await createDocument(request, options)
        : await request.post('/api/memory/items', options)
      expect(created.ok(), await created.text()).toBeTruthy()
      const item = await created.json()
      let release
      const pending = new Promise(resolve => { release = resolve })
      await page.route('**/api/auth/refresh', async route => {
        await pending
        await route.continue()
      }, { times: 1 })
      try {
        await page.goto(nodeKind === 'memory' ? `/memory?agent=${fixture.agent_id}` : '/documents', { waitUntil: 'domcontentloaded' })
        release()
        await expect(page.getByText(item.title, { exact: true }).first()).toBeVisible()
      } finally { release() }
    }
  })
}
