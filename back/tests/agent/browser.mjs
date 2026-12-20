import { chromium, expect, firefox, webkit } from '@playwright/test'
import { collectPageErrors } from '../page-errors.mjs'

const origin = 'http://localhost:8484'
const delivery = { timeout: 45_000 }

async function send(page, room, text) {
  const composer = page.getByPlaceholder('Write a message…', { exact: true })
  await composer.fill(text)
  const [response] = await Promise.all([
    page.waitForResponse(response => response.request().method() === 'POST'
      && new URL(response.url()).pathname === `/api/chat/rooms/${room}/messages`),
    composer.press('Enter'),
  ])
  expect(response.ok()).toBe(true)
  await expect(composer).toHaveValue('')
}

// Exclude live previews, outgoing messages and snippets in the room list.
async function deliveredReply(page, text) {
  const row = page.locator('.message-row[data-message-id]:not(.message-row--sent)')
    .filter({ has: page.locator('.message-text').filter({ hasText: text }) })
  await expect(row).toHaveCount(1, delivery)
  await expect(row.locator('.message-text')).toHaveText(text)
  await expect(row).toBeVisible()
  return row.getAttribute('data-message-id')
}

// Install before reopening Chat. Only retain IDs of new messages in this room.
function observeMessages(page, room, fail) {
  const live = { ready: false, ids: new Set() }
  page.on('websocket', socket => {
    if (new URL(socket.url()).pathname !== '/socket.io/') return
    socket.on('socketerror', () => fail('Socket.IO transport error'))
    // Engine.IO finishes upgrading from polling with packet 5. A direct
    // WebSocket connection instead carries the Socket.IO connect packet.
    socket.on('framesent', ({ payload }) => { if (payload === '5') live.ready = true })
    socket.on('framereceived', ({ payload }) => {
      if (typeof payload !== 'string') return
      if (payload.startsWith('40')) live.ready = true
      if (!/^42\["chat\.(personal_)?message",/.test(payload)) return
      try {
        const [, { data }] = JSON.parse(payload.slice(2))
        if (data.room_id === room && data.is_new) live.ids.add(data.message_id)
      } catch { fail('malformed Chat notification') }
    })
  })
  return live
}

export async function exercise(reader, provider) {
  const engine = { chromium, firefox, webkit }[process.env.AGENT_BROWSER ?? 'chromium']
  const browser = await engine.launch()
  let step = 'opening the browser'
  let failure
  let messageIds
  const fail = reason => { failure ??= new Error(`Chat journey failed during ${step} (${reason})`) }
  try {
    const page = await browser.newPage({
      baseURL: origin, locale: 'en-US', serviceWorkers: 'block', viewport: { width: 1440, height: 950 },
    })
    page.setDefaultTimeout(15_000)
    const relevant = path => /^\/(?:api\/(?:auth|chat|project|work)\/|socket\.io\/)/.test(path)
    const errors = collectPageErrors(page)
    const avatar = `/api/chat/agents/${reader.agent}/avatar`
    page.on('response', response => {
      const status = response.status()
      if (status < 400) return
      const path = new URL(response.url()).pathname
      if (status === 401 && step === 'login' && path === '/api/auth/refresh') return
      if (status === 404 && path === avatar) return
      if (status >= 500 || relevant(path)) fail(`HTTP ${status} ${path}`)
    })
    page.on('requestfailed', request => {
      const path = new URL(request.url()).pathname
      // Replacing a document cancels outstanding reads. Project lists use POST.
      const cause = request.failure()?.errorText ?? ''
      const read = request.method() === 'GET' || (request.method() === 'POST'
        && /^\/api\/project\/(list|get|catalog|preview|projects|project)$/.test(path))
      if (read && /net::ERR_ABORTED|NS_BINDING_ABORTED|Load request cancelled/i.test(cause)) return
      if (relevant(path)) {
        fail(`blocked ${request.method()} ${path} (${cause})`)
      }
    })

    step = 'login'
    await page.goto('/user/login')
    await page.locator('input[type=email]').fill(reader.email)
    await page.locator('input[type=password]').fill(reader.password)
    await page.locator('button[type=submit]').click()
    await expect(page.locator('.user-menu-wrapper').first()).toBeVisible()
    // The menu appears before the member home starts its directory reads.
    // Finish that navigation before replacing the document with the project.
    await expect(page.getByRole('button', { name: /Synthetic Assistant/ }).first()).toBeVisible()
    await errors.settle()

    // Project mutations require an object context. The task restores its own saved room.
    step = 'opening the task conversation'
    await page.goto(`/project/${reader.task}`)
    await page.getByRole('dialog').getByRole('tab', { name: 'Conversation', exact: true }).click()
    step = 'sending the project request'
    await send(page, reader.room, `Create a task in project ${reader.project}`)
    step = 'waiting for project_create'
    const prompt = page.locator('.message-row[data-message-id]').filter({
      has: page.getByRole('region', { name: 'Permission request', exact: true }).filter({ hasText: 'project_create' }),
    })
    const allow = prompt.getByRole('button', { name: 'Allow once', exact: true })
    await expect(allow).toBeEnabled(delivery)
    const promptId = await prompt.getAttribute('data-message-id')
    await errors.settle()

    step = 'restoring the pending request in Chat'
    // The avatar lookup starts after reading IndexedDB, sometimes after the
    // prompt is visible. Finish this read before deliberately reloading Chat.
    await Promise.all([
      page.waitForEvent('requestfinished', request => new URL(request.url()).pathname === avatar),
      page.goto(`/chat?room=${reader.room}`),
    ])
    await expect(prompt).toHaveAttribute('data-message-id', promptId)
    await errors.settle()
    step = 'reloading the pending request'
    await page.reload()
    await expect(prompt).toHaveAttribute('data-message-id', promptId)
    await expect(allow).toBeVisible()
    await expect(allow).toBeEnabled()
    provider.check(1)

    step = 'approving once'
    await allow.click()
    await expect(allow).toHaveAttribute('aria-pressed', 'true')
    step = 'receiving the task confirmation'
    const answer = 'The synthetic task was created.'
    const answerId = await deliveredReply(page, answer)

    step = 'reopening Chat after approval'
    const live = observeMessages(page, reader.room, fail)
    await errors.settle()
    await page.reload()
    await expect(page.locator('.room-id-copy')).toHaveAttribute('title', reader.room)
    expect(await deliveredReply(page, answer)).toBe(answerId)
    provider.check(2)

    step = 'connecting Chat over WebSocket'
    await expect.poll(() => live.ready).toBe(true)
    step = 'submitting Work'
    await send(page, reader.room, '@work Summarize the synthetic coastal survey.')
    step = 'receiving the Work completion notification'
    const notificationId = await deliveredReply(page, 'The synthetic coastal survey is complete.')
    step = 'matching the Work notification to a Socket.IO message'
    await expect.poll(() => live.ids.has(notificationId)).toBe(true)
    if (errors().length) fail('uncaught browser error')
    messageIds = { promptId, answerId, workId: notificationId }
  } catch (error) {
    // Playwright's raw call log can include passwords, prompts and response bodies.
    fail(error.name)
  } finally {
    await browser.close()
  }
  if (failure) throw failure
  return messageIds
}
