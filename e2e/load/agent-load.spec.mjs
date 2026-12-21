import { randomUUID } from 'node:crypto'
import { setTimeout as delay } from 'node:timers/promises'
import { test, expect } from '@playwright/test'
import { loginAccount } from '../account.mjs'
import { createDocument } from '../documents.mjs'
import { notificationPrompt } from '../notification-prompt.mjs'
import { chatRounds } from '../progressive-chat.mjs'
import { counts as queueCounts, deadlocks, timings as loadTimings } from './metrics.mjs'
import { startProvider } from './provider.mjs'

const duration = 90_000
const observationTimeout = 120_000
// Up to 38 Chat clients share one source IP. Leave room below the
// 1,000 requests/minute route limit for timeline reads and reconnects.
const chatThinkTime = 3000
const roles = ['dialogue', 'mission', 'document', 'stop']

async function json(response) {
  try {
    if (!response.ok()) throw new Error(`${response.status()} ${new URL(response.url()).pathname}: ${(await response.text()).slice(0, 400)}`)
    return await response.json()
  } finally {
    await response.dispose()
  }
}

async function prepare(request, role, provider) {
  const fixture = await provider.seed(role)
  const { access_token } = await json(await loginAccount(request, fixture))
  const headers = { Authorization: 'Bearer ' + access_token, 'X-Editorial-Profile-Version': '1' }
  const room = fixture.rooms[0]
  let documentId
  if (role === 'document') {
    const doc = await json(await createDocument(request, { headers, data: {
      owner_agent_id: fixture.agent_id, title: 'Synthetic load document', payload: { text: '<p>Load sample</p>' },
    } }))
    documentId = doc.id
  }
  return { ...fixture, role, headers, room, documentId, seen: new Set() }
}

async function waitRound(actor, find) {
  const until = performance.now() + observationTimeout
  let rows
  do {
    rows = await chatRounds(actor.room)
    if (rows.some(row => ['FAILED', 'ERROR_RESOLVED'].includes(row.status))) {
      throw new Error('Conversation failed: ' + actor.role)
    }
    const round = rows.find(find)
    if (round) return round
    await delay(350)
  } while (performance.now() < until)
  throw new Error('Round timed out: ' + actor.role + ' ' + JSON.stringify(rows.map(row => row.status)))
}

async function exercise(request, actor, end, counts, stops, documentReads, traffic) {
  do {
    if (actor.role === 'document') {
      const started = performance.now()
      const read = () => request.get('/api/documents/' + actor.documentId, { headers: actor.headers })
      let response = await read()
      // The 50 users share one IP. Respect backpressure on this idempotent
      // read and include the full wait in the latency distribution.
      if (response.status() === 429) {
        traffic.document_rate_limits++
        const seconds = Number(response.headers()['retry-after'])
        await response.dispose()
        if (!Number.isInteger(seconds) || seconds < 1 || seconds > 60) throw new Error('Invalid document retry window')
        await delay((seconds + 1) * 1000)
        response = await read()
      }
      const doc = await json(response)
      expect(doc.item.id).toBe(actor.documentId)
      expect(doc.item.payload.text).toContain('Load sample')
      documentReads.push(Math.round(performance.now() - started))
    } else {
      await json(await request.post('/api/chat/rooms/' + actor.room + '/messages', { headers: actor.headers,
        data: { client_message_id: randomUUID(), text_format: 'composer', text: 'Synthetic load ' + actor.role + ' ' + randomUUID() } }))
      if (actor.role === 'stop') {
        const active = await waitRound(actor, row => !actor.seen.has(row.id) && ['CLAIMED', 'RUNNING'].includes(row.status))
        await delay(Math.random() * 900)
        const start = performance.now()
        await json(await request.post(`/api/chat/rooms/${actor.room}/activity/${active.id}/control`, {
          headers: actor.headers, data: { action: 'stop', expected_attempt: 1 },
        }))
        await waitRound(actor, row => row.id === active.id && row.status === 'CANCELLED')
        stops.push(Math.round(performance.now() - start))
        actor.seen.add(active.id)
      } else {
        const done = await waitRound(actor, row => !actor.seen.has(row.id) && row.status === 'SUCCEEDED')
        actor.seen.add(done.id)
      }
    }
    counts[actor.role]++
    await delay(actor.role === 'document' ? 500 : chatThinkTime)
  } while (performance.now() < end)
}

async function browserProbe(page, end, samples) {
  const input = page.locator('.composer-fields textarea')
  const replies = page.locator('.message-row').filter({ hasText: 'Réponse progressive terminée.' })
  let previous = null
  do {
    await input.fill('Sonde de charge ' + randomUUID())
    // Measure in the browser clock, from the real key event to a rendered response.
    await page.evaluate(previous => {
      window.loadFirstTextMs = null
      const timeline = document.querySelector('.message-timeline')
      document.querySelector('.composer-fields textarea').addEventListener('keydown', () => {
        const start = performance.now()
        const observer = new MutationObserver(() => {
          const rows = [...timeline.querySelectorAll('.message-row')]
          const last = rows.at(-1)
          if (!last?.textContent.includes('Réponse progressive') ||
              (previous && last.dataset.messageId === previous)) return
          observer.disconnect()
          requestAnimationFrame(() => { window.loadFirstTextMs = performance.now() - start })
        })
        observer.observe(timeline, { childList: true, characterData: true, subtree: true })
      }, { once: true })
    }, previous)
    await input.press('Enter')
    await page.waitForFunction(() => window.loadFirstTextMs !== null, null, { timeout: observationTimeout })
    samples.push(Math.round(await page.evaluate(() => window.loadFirstTextMs)))
    await expect.poll(async () => {
      const current = await replies.last().getAttribute('data-message-id', { timeout: observationTimeout })
      return Boolean(current && current !== previous)
    }, { timeout: observationTimeout }).toBe(true)
    previous = await replies.last().getAttribute('data-message-id')
    await delay(chatThinkTime)
  } while (performance.now() < end)
}

function p95(samples) {
  return [...samples].sort((a, b) => a - b)[Math.ceil(samples.length * .95) - 1] ?? null
}

for (const users of [30, 50]) test(users + ' authenticated users sustain mixed agent traffic', async ({ playwright, browser, baseURL }, info) => {
  const provider = await startProvider()
  const actors = []
  const probes = []
  const inboxPages = []
  const contexts = []
  try {
    for (let i = 0; i < users; i++) {
      const role = roles[i % roles.length]
      const session = await playwright.request.newContext({ baseURL })
      contexts.push(session)
      const actor = await prepare(session, role, provider)
      if (role === 'dialogue' && probes.length < 3) {
        const page = await browser.newPage({ baseURL, serviceWorkers: 'block', viewport: { width: 1440, height: 1000 },
          storageState: await session.storageState() })
        probes.push({ page, ...actor })
      } else {
        actors.push({ ...actor, session })
      }
    }
    const traffic = { lists: 0, inbox: 0, other_room_details: 0, selected_messages: 0, other_messages: 0,
      impersonated_messages: 0, document_rate_limits: 0, api_errors: 0, browser_rate_limits: 0 }
    const subscriptions = new Map()
    function observe(page, room) {
      page.on('response', response => {
        const path = new URL(response.url()).pathname
        if (!path.startsWith('/api/')) return
        if (response.status() === 429) {
          traffic.browser_rate_limits++
          const route = response.request().method() + ' ' + path
            .replace(/\b[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}\b/gi, ':uuid')
            .replace(/\/\d+(?=\/|$)/g, '/:id')
          traffic.limited_routes[route] = (traffic.limited_routes[route] ?? 0) + 1
        }
        if (response.status() >= 500) {
          if (traffic.api_errors++ < 10) console.warn('Load API error', response.status(), path)
        }
      })
      page.on('request', request => {
        if (request.method() !== 'GET') return
        const path = new URL(request.url()).pathname
        if (path === '/api/chat/rooms') traffic.lists++
        if (path === '/api/chat/inbox') traffic.inbox++
        if (/^\/api\/chat\/rooms\/[\w-]+$/.test(path) && !path.endsWith('/' + room)) traffic.other_room_details++
      })
      page.on('websocket', socket => {
        const current = { personal: false, joined: false }
        socket.on('framesent', ({ payload }) => {
          const frame = String(payload)
          if (!frame.startsWith('42[')) return
          const [event, data] = JSON.parse(frame.slice(2))
          if (event === 'events.subscribe') {
            current.personal = data.events.includes('chat.personal_message')
            subscriptions.set(room, current)
          }
          if (data?.room === 'ChatRoom:' + room) {
            if (event === 'room.join') current.joined = true
            if (event === 'room.leave') current.joined = false
          }
        })
        socket.on('close', () => {
          if (subscriptions.get(room) === current) subscriptions.delete(room)
        })
        socket.on('framereceived', ({ payload }) => {
          const frame = String(payload)
          if (!frame.startsWith('42[')) return
          const [name, message] = JSON.parse(frame.slice(2))
          if (name !== 'chat.message' && name !== 'chat.personal_message') return
          if (message.data.personal_room === false) traffic.impersonated_messages++
          if (message.data.room_id === room) traffic.selected_messages++
          else traffic.other_messages++
        })
      })
    }
    traffic.limited_routes = {}
    for (const probe of probes) {
      observe(probe.page, probe.room)
      await openRoom(probe)
      await expect.poll(() => subscriptions.get(probe.room)?.joined).toBe(true)
    }
    // The API workers exercise mixed traffic while their actual browser tabs
    // keep the application's personal inbox mounted outside Chat.
    for (let i = 0; i < actors.length; i += 4) {
      await Promise.all(actors.slice(i, i + 4).map(async actor => {
        const page = await browser.newPage({ baseURL, serviceWorkers: 'block',
          storageState: await actor.session.storageState() })
        inboxPages.push(page)
        observe(page, actor.room)
        await Promise.all([page.waitForResponse(r => new URL(r.url()).pathname === '/api/chat/inbox' && r.ok()), page.goto('/params')])
      }))
    }
    const connected = () => [...subscriptions.values()].filter(state => state.personal).length
    await expect.poll(connected).toBe(users)
    for (const key of Object.keys(traffic)) traffic[key] = key === 'limited_routes' ? {} : 0
    await runLoad({ actors, probes, info, users, traffic })
    expect(connected()).toBe(users)
    expect(traffic.api_errors).toBe(0)
    expect(traffic.browser_rate_limits).toBe(0)
    expect(traffic.impersonated_messages).toBe(0)
    expect(traffic.selected_messages).toBeGreaterThan(0)
  } finally {
    await Promise.all(inboxPages.map(page => page.close()))
    await Promise.all(probes.map(probe => probe.page.close()))
    await Promise.all(contexts.map(context => context.dispose()))
    await provider.close()
  }
})

async function openRoom(probe) {
  const { page } = probe
  await page.addLocatorHandler(notificationPrompt(page), modal => modal.getByRole('button', { name: 'Plus tard' }).click())
  await page.goto('/chat?room=' + probe.room)
  await expect(page.locator('.room-id-copy')).toHaveAttribute('title', probe.room)
}

async function runLoad({ actors, probes, info, users, traffic }) {
  const ids = actors.filter(actor => actor.role === 'mission').map(actor => actor.agent_id)
  const rooms = [...probes, ...actors].map(actor => actor.room)
  const counts = { dialogue: 0, mission: 0, document: 0, stop: 0 }
  const samples = [], stops = [], documentReads = [], queue = []
  const initialDeadlocks = await deadlocks()
  const started = performance.now()
  const end = started + duration
  async function sampleQueue() {
    const { work_items: groups, rounds, worker_slots, notifications } = await queueCounts(ids, rooms)
    const pending = Object.entries(groups).filter(([phase]) => !['SUCCESS', 'ERROR'].includes(phase))
    const point = { ms: Math.round(performance.now() - started), pending: pending.reduce((n, [, v]) => n + v, 0),
      worker_slots, notifications, waiting_rounds: rounds.FROZEN ?? 0,
      failed_rounds: (rounds.FAILED ?? 0) + (rounds.ERROR_RESOLVED ?? 0),
      success: groups.SUCCESS ?? 0, error: groups.ERROR ?? 0 }
    queue.push(point)
    return point
  }
  async function sampleWindow() {
    do {
      await sampleQueue()
      await delay(1000)
    } while (performance.now() < end)
    return sampleQueue()
  }
  const [windowResult, ...work] = await Promise.allSettled([sampleWindow(), ...probes.map(({ page }) => browserProbe(page, end, samples)),
    ...actors.map(actor => exercise(actor.session, actor, end, counts, stops, documentReads, traffic))])
  if (windowResult.status === 'rejected') throw windowResult.reason
  const failures = work.filter(result => result.status === 'rejected').map(result => String(result.reason))
  const last = windowResult.value
  // Keep the measurements even if workers do not catch up within the deadline.
  await expect.configure({ soft: true }).poll(async () => {
    const point = await sampleQueue()
    const settled = ['DELIVERED', 'SKIPPED', 'UNKNOWN'].reduce((n, state) => n + (point.notifications[state] ?? 0), 0)
    return point.pending === 0 && point.success + point.error >= counts.mission && settled >= counts.mission
  }, { timeout: observationTimeout }).toBe(true)
  const drained = queue.at(-1)
  const { timings, attempts_ms } = await loadTimings(ids, rooms, probes.map(probe => probe.room),
    actors.filter(actor => actor.role === 'stop').map(actor => actor.room))
  const report = { users, browser_sessions: users, interactive_chat_probes: probes.length, worker_slots: last.worker_slots,
    durable_p95_ms: Object.fromEntries(Object.entries(timings).map(([name, values]) => [name, p95(values)])),
    attempts: Object.fromEntries(Object.entries(attempts_ms).map(([role, values]) => [
      role, { count: values.length, total_ms: values.reduce((sum, value) => sum + value, 0), p95_ms: p95(values) },
    ])),
    deadlocks: await deadlocks() - initialDeadlocks, backlog_after_drain: drained.pending, failed_rounds: drained.failed_rounds,
    notifications_at_window_end: last.notifications, notifications_after_drain: drained.notifications,
    window_ms: last.ms, chat_think_ms: chatThinkTime, counts_including_drain: counts, probe_samples: samples.length,
    first_visible_ms_p95: p95(samples), stop_samples: stops.length, stop_ms_p95: p95(stops),
    first_visible_over_65s: samples.filter(ms => ms > 65_000).length, document_ms_p95: p95(documentReads),
    document_max_ms: documentReads.length ? Math.max(...documentReads) : null,
    missions_per_minute: +(60_000 * last.success / last.ms).toFixed(1), backlog_at_window_end: last.pending,
    backlog_peak: Math.max(...queue.map(point => point.pending)), drain_ms: drained.ms - last.ms,
    completed_at_window_end: last.success,
    reads_per_chat_event: Object.fromEntries(['lists', 'inbox', 'other_room_details'].map(key => {
      const events = traffic.selected_messages + traffic.other_messages
      return [key, events ? +(traffic[key] / events).toFixed(3) : null]
    })),
    waiting_rounds_peak: Math.max(...queue.map(point => point.waiting_rounds)),
    waiting_rounds_at_window_end: last.waiting_rounds, completed_after_drain: drained.success, traffic, failures }
  console.log('AGENT_LOAD ' + JSON.stringify(report))
  await info.attach('agent-load', { body: JSON.stringify({ ...report, queue, timings, first_visible_ms: samples, stop_ms: stops, document_ms: documentReads }), contentType: 'application/json' })
  expect(failures).toEqual([])
  expect(report.deadlocks).toBe(0)
  expect(drained.failed_rounds).toBe(0)
  expect(drained.pending).toBe(0)
  expect(drained.error).toBe(0)
  expect(drained.notifications.UNKNOWN ?? 0).toBe(0)
  // The synthetic mission produces a reply and never sends it through a tool.
  expect(drained.notifications.DELIVERED ?? 0).toBe(counts.mission)
  expect(timings.notification).toHaveLength(drained.notifications.DELIVERED ?? 0)
  expect(timings.mission_queue).toHaveLength(counts.mission)
  expect(timings.browser_queue).toHaveLength(samples.length)
  expect(attempts_ms.dialogue.length).toBeGreaterThanOrEqual(counts.dialogue + samples.length)
  expect(attempts_ms.mission.length).toBeGreaterThanOrEqual(counts.mission)
  expect(attempts_ms.stop.length).toBeGreaterThanOrEqual(counts.stop)
  expect(drained.waiting_rounds).toBe(0)
  expect(drained.success).toBe(counts.mission)
  for (const count of [...Object.values(counts), samples.length]) expect(count).toBeGreaterThan(0)
}
