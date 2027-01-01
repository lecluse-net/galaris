import { test, expect, mount, jsonRoute, setPageHidden, setPrivileges } from './fixtures.mjs'
import { agent, document, goal, result } from './data.mjs'

const id = '00000000-0000-0000-0000-000000000091'
const workId = '00000000-0000-0000-0000-000000000092'
const feed = { id: 9, connection_id: 42, agent_id: 7, label: 'Synthetic agenda', service_label: 'Synthetic Calendar', source_kind: 'internal', timezone: 'Europe/Paris', is_default: true, active: true, writable: true, initialized: true, actions_enabled: true, last_synced_at: null, last_error: null }
const event = { event_id: id, occurrence_id: id, recurrence_key: '20261112T090000Z', revision: 1, recurring: false, sync_state: 'local', calendar_id: 9, calendar_label: feed.label, uid: 'synthetic-event@example.test', summary: 'Prepare synthetic review', description: 'Synthetic event content', location: 'Meeting room', start: '2026-11-12T09:00:00Z', end: '2026-11-12T10:00:00Z', all_day: false, start_date: null, end_date: null, timezone_name: 'Europe/Paris', status: '', transparent: false }
const detail = { ...event, timezone: 'Europe/Paris', deleted: false, rrule: null, rdates: [], exdates: [], alarms: [], ical: 'BEGIN:VCALENDAR\nEND:VCALENDAR' }
const execution = { id: '00000000-0000-0000-0000-000000000093', calendar_id: 9, calendar_label: feed.label, event_id: id, recurrence_key: event.recurrence_key, action_key: 'synthetic-action', event_summary: event.summary, reminder_at: event.start, work_uri: `galaris://work/${workId}`, state: 'done', work_status: 'SUCCESS', dispatch_status: 'submitted', treated: true }
const syncProgress = (changes = {}) => ({ calendar_changed: false, steps: [], server_reached: false, network_phase: null,
  http_requests: 0, last_http_status: null, calendars: 0, downloaded: 0, download_total: null, applied: 0, apply_total: null,
  uploaded: 0, upload_total: null, upload_succeeded: 0, conflicts: 0, deleted: 0, bytes_received: 0, bytes_sent: 0,
  transfer_completed: 0, transfer_total: null, ...changes })

async function calendar(page, changes = {}) {
  const model = { feeds: [{ ...feed }], events: [{ ...event }], detail: { ...detail }, actions: [], executions: [{ ...execution }], writes: [], queries: [], stateReads: [], ...changes }
  await jsonRoute(page, '**/api/calendars/connection-options', [{ id: 42, agent_id: 7, label: 'Alice Example' }])
  await jsonRoute(page, '**/api/calendars/9/sync-runs?*', [])
  await page.route('**/api/calendars?*', route => route.fulfill({ json: model.feeds }))
  await page.route('**/api/calendars/events?*', route => {
    const url = new URL(route.request().url()); model.queries.push(url)
    return route.fulfill({ json: { items: model.events.filter(row => row.start < url.searchParams.get('end') && row.end > url.searchParams.get('start') && url.searchParams.getAll('calendar_ids').includes(String(row.calendar_id))), total: model.events.length, complete: true, stale_calendar_ids: [] } })
  })
  await page.route('**/api/calendars/execution-states', route => {
    const body = route.request().postDataJSON(); model.stateReads.push(body)
    return route.fulfill({ json: body.occurrences.map(row => ({ ...row, total: 1, states: { done: 1 } })) })
  })
  await page.route('**/api/calendars/9/events', route => {
    const body = route.request().postDataJSON(); model.writes.push({ method: 'create', body })
    if (model.createFailure) return route.fulfill({ status: 503, json: { detail: 'Synthetic event save failure' } })
    const row = { ...event, ...body, all_day: body.start.length === 10, start_date: body.start.length === 10 ? body.start : null, end_date: body.start.length === 10 ? body.end : null }
    model.detail = { ...detail, ...row, recurring: Boolean(body.rrule) }; model.events = [row]
    return route.fulfill({ json: { event_id: id, calendar_id: 9, uid: row.uid, revision: 1, sync_state: 'local', state: 'created' } })
  })
  await page.route(new RegExp(`/api/calendars/9/events/${id}(?:\\?.*)?$`), route => {
    if (route.request().method() === 'GET') return route.fulfill({ json: !new URL(route.request().url()).searchParams.has('recurrence_key') && model.master ? model.master : model.detail })
    const body = route.request().postDataJSON(); model.writes.push({ method: route.request().method(), body })
    if (model.writeFailure) return route.fulfill({ status: model.writeFailure, json: { detail: 'Synthetic concurrent edit' } })
    model.detail = { ...model.detail, ...body, revision: model.detail.revision + 1 }
    if (route.request().method() === 'DELETE') model.events = []
    else model.events = model.events.map(row => row.event_id === id ? { ...row, ...body, revision: model.detail.revision } : row)
    return route.fulfill({ json: { event_id: id, calendar_id: 9, uid: event.uid, revision: model.detail.revision, sync_state: 'local', state: 'updated' } })
  })
  await page.route(`**/api/calendars/9/events/${id}/actions**`, route => {
    if (route.request().method() === 'GET') return route.fulfill({ json: model.actions })
    const body = route.request().postDataJSON(); model.writes.push({ method: 'action', body })
    if (model.actionFailure) return route.fulfill({ status: 503, json: { detail: 'Synthetic launch save failure' } })
    const action = { ...body, id: 'synthetic-action', event_id: id, revision: 1 }; model.actions = [action]
    return route.fulfill({ json: action })
  })
  await page.route('**/api/calendars/reminders?*', route => route.fulfill({ json: { items: model.executions, total: model.executions.length } }))
  await page.route('**/api/calendars/9/executions/*/relaunch', route => {
    model.writes.push({ method: 'relaunch', body: route.request().postDataJSON() }); return route.fulfill({ json: { id: 'synthetic-relaunch', state: 'scheduled', work_uri: null } })
  })
  await page.route('**/api/calendars/9', route => {
    if (route.request().method() === 'GET') return route.fulfill({ json: model.feeds.find(row => row.id === 9) })
    const body = route.request().postDataJSON(); model.writes.push({ method: 'settings', body }); model.feeds[0] = { ...model.feeds[0], ...body }; return route.fulfill({ json: model.feeds[0] })
  })
  await jsonRoute(page, `**/api/calendars/9/events/${id}/history*`, [{ revision: 1, deleted: false, created_at: event.start, ical: detail.ical }])
  return model
}
async function start(page, options = {}) {
  await mount(page, 'app/calendar/pages/index.vue', { route: '/calendar?agent_id=7&date=2026-11-12&view=month&timezone=Europe%2FParis', privileges: ['CALENDAR_EDIT', 'WORK_ACCESS'], ...options })
}

const personal = { ...feed, id: 12, connection_id: 45, agent_id: null, label: 'Private calendar', actions_enabled: false }
const appointment = { ...event, event_id: '00000000-0000-0000-0000-000000000094', calendar_id: personal.id, calendar_label: personal.label, summary: 'Personal appointment' }

test('the calendar opens my appointments and switches to an agent and back without mixing owners', async ({ page }) => {
  const model = await calendar(page, { events: [appointment, event] })
  await jsonRoute(page, '**/api/calendars/personal', [personal])
  await jsonRoute(page, `**/api/calendars/12/events/${appointment.event_id}*`, { ...detail, ...appointment })
  await jsonRoute(page, `**/api/calendars/12/events/${appointment.event_id}/history?*`, [
    { revision: 1, created_at: appointment.start, ical: detail.ical },
  ])
  const route = '/calendar?date=2026-11-12&view=day&timezone=Europe%2FParis'
  await start(page, { route, privileges: ['CALENDAR_EDIT', 'PROCESS_LAUNCH'] })
  const owner = page.getByRole('combobox', { name: 'Calendar owner', exact: true })
  const mine = page.getByRole('button', { name: /Personal appointment/ })
  const theirs = page.getByRole('button', { name: /Prepare synthetic review/ })
  await expect(mine).toBeVisible()
  await expect(theirs).toHaveCount(0)
  expect(model.queries[0].searchParams.has('agent_id')).toBe(false)
  expect(model.stateReads).toEqual([])
  await mine.click()
  const panel = page.getByRole('dialog')
  await panel.getByRole('button', { name: 'Event revisions', exact: true }).click()
  await expect(panel.getByText('Revision 1', { exact: true })).toBeVisible()
  await panel.getByRole('button', { name: 'Edit', exact: true }).click()
  await expect(panel.getByLabel('Title', { exact: true })).toHaveValue(appointment.summary)
  await panel.getByRole('button', { name: 'Cancel', exact: true }).click()
  await page.keyboard.press('Escape')
  await owner.click()
  await page.getByRole('option', { name: 'Alice Example', exact: true }).click()
  await expect(theirs).toBeVisible()
  await expect(mine).toHaveCount(0)
  expect(model.queries.at(-1).searchParams.get('agent_id')).toBe('7')
  await owner.click()
  await page.getByRole('option', { name: 'Me', exact: true }).click()
  await expect(mine).toBeVisible()
  await expect(theirs).toHaveCount(0)
  expect(model.queries.at(-1).searchParams.has('agent_id')).toBe(false)
  expect(model.stateReads.every(read => read.connection_id === feed.connection_id)).toBe(true)
  await page.evaluate(() => window.testApp.navigate('/calendar?agent_id=7&date=2026-11-12&view=day'))
  await expect(theirs).toBeVisible()
  await page.evaluate(path => window.testApp.navigate(path), route)
  await expect(mine).toBeVisible()
  await expect(theirs).toHaveCount(0)
  await page.getByRole('group', { name: 'Calendar view', exact: true }).getByRole('button', { name: 'Schedule', exact: true }).click()
  await page.getByRole('button', { name: 'Create event', exact: true }).press('Enter')
  await expect(panel.getByLabel('Title', { exact: true })).toBeEditable()
  await panel.getByRole('button', { name: 'Cancel', exact: true }).click()
})

test('my calendar includes my connected sources and stays usable when a new one needs repair', async ({ page }) => {
  const ready = { ...personal, id: 13, connection_id: 46, label: 'Work account', source_kind: 'caldav', is_default: false }
  const added = { ...ready, id: 14, connection_id: 47, label: 'School dates', source_kind: 'ical', writable: false }
  const external = { ...appointment, calendar_id: added.id, event_id: '00000000-0000-0000-0000-000000000095', summary: 'School holiday' }
  const model = await calendar(page, { events: [appointment, external] })
  await jsonRoute(page, '**/api/agents/selection?*', [])
  await jsonRoute(page, '**/api/calendars/personal', [personal, ready])
  await jsonRoute(page, '**/api/calendars/connection-options', [ready, added].map(row => ({
    id: row.connection_id, agent_id: null, label: row.label,
  })))
  const reads = []
  let repaired = false
  await page.route('**/api/calendars?*', route => {
    reads.push(new URL(route.request().url()).searchParams.get('connection_id'))
    return route.fulfill(repaired ? { json: [added] } : { status: 422, json: { detail: 'Missing source URL' } })
  })
  await start(page, { route: '/calendar?date=2026-11-12&view=day' })
  await expect(page.getByRole('button', { name: /Personal appointment/ })).toBeVisible()
  await expect(page.getByRole('checkbox', { name: ready.label })).toBeChecked()
  await expect(page.getByRole('alert')).toContainText('Missing source URL')
  repaired = true
  await page.getByRole('button', { name: 'Retry' }).click()
  await expect(page.getByRole('button', { name: /School holiday/ })).toBeVisible()
  await expect(page.getByRole('alert')).toHaveCount(0)
  expect(reads).toEqual(['47', '47'])
  expect(model.queries.at(-1).searchParams.getAll('calendar_ids')).toEqual(['12', '13', '14'])
  expect(model.queries.at(-1).searchParams.has('agent_id')).toBe(false)
  expect(model.stateReads).toEqual([])
  await page.getByRole('checkbox', { name: ready.label }).uncheck()
  await jsonRoute(page, '**/api/calendars/connection-options', [{ id: ready.connection_id, agent_id: null, label: ready.label }])
  await page.evaluate(async () => {
    const { notifyConnectionsChanged } = await import('/app/connection/services/connectionService.ts')
    notifyConnectionsChanged('personal')
  })
  await expect(page.getByRole('checkbox', { name: added.label })).toHaveCount(0)
  await expect(page.getByRole('button', { name: /School holiday/ })).toHaveCount(0)
  await expect(page.getByRole('button', { name: /Personal appointment/ })).toBeVisible()
  await expect(page.getByRole('checkbox', { name: ready.label })).not.toBeChecked()
  expect(model.queries.at(-1).searchParams.getAll('calendar_ids')).toEqual(['12'])
})

test('a user without agents can retry opening their own calendar with read-only privileges', async ({ page }) => {
  await calendar(page, { events: [appointment] })
  await jsonRoute(page, '**/api/agents/selection?*', [])
  await jsonRoute(page, '**/api/calendars/connection-options', [])
  let unavailable = true
  await page.route('**/api/calendars/personal', route => route.fulfill(unavailable
    ? { status: 503, json: { detail: 'Synthetic personal calendar unavailable' } } : { json: [personal] }))
  await start(page, { route: '/calendar?date=2026-11-12&view=day', privileges: ['CALENDAR_ACCESS', 'MEMORY_ACCESS', 'GOAL_ACCESS'] })
  await expect(page.getByRole('alert')).toContainText('Synthetic personal calendar unavailable')
  unavailable = false
  await page.getByRole('button', { name: 'Retry', exact: true }).click()
  await expect(page.getByRole('button', { name: /Personal appointment/ })).toBeVisible()
  await expect(page.getByRole('button', { name: /Create event/ })).toHaveCount(0)
  await page.getByRole('group', { name: 'Calendar view', exact: true }).getByRole('button', { name: 'Schedule', exact: true }).click()
  await expect(page.getByRole('region', { name: 'Schedule', exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Create event', exact: true })).toHaveCount(0)
  await expect(page.getByRole('alert')).toHaveCount(0)
})

test('a sole new calendar source initializes in one request', async ({ page }) => {
  await calendar(page)
  let source = feed, optionReads = 0, denied = false
  const reads = []
  await page.route('**/api/calendars/connection-options', route => {
    optionReads++
    if (denied) return route.fulfill({ status: 403, json: { detail: 'Synthetic access denied' } })
    return route.fulfill({ json: source ? [{ id: source.connection_id, agent_id: source.agent_id, label: source.label }] : [] })
  })
  await page.route('**/api/calendars?*', route => {
    const connection = new URL(route.request().url()).searchParams.get('connection_id')
    reads.push(connection)
    return route.fulfill({ json: source && connection === String(source.connection_id) ? [source] : [] })
  })
  await start(page)
  const initial = page.getByRole('checkbox', { name: feed.label, exact: true })
  const refresh = page.getByRole('button', { name: 'Refresh', exact: true })
  await expect(initial).toBeVisible()
  expect(reads).toEqual(['42'])
  expect(optionReads).toBe(1)

  // Another session can replace a connection and even remove the last source.
  source = { ...feed, id: 10, connection_id: 43, label: 'Replacement calendar' }
  await refresh.click()
  const replacement = page.getByRole('checkbox', { name: source.label, exact: true })
  await expect(replacement).toBeChecked()
  await expect(initial).toHaveCount(0)
  source = null
  await refresh.click()
  await expect(replacement).toHaveCount(0)
  await expect(page.getByText('Alice Example', { exact: true })).toBeVisible()
  source = feed
  await refresh.click()
  await expect(initial).toBeChecked()
  expect(reads).toEqual(['42', '43', '42'])
  expect(optionReads).toBe(4)

  const appointment = page.getByRole('button', { name: /Prepare synthetic review/ })
  await expect(appointment).toBeVisible()
  denied = true
  await refresh.click()
  await expect(page.getByRole('alert').filter({ hasText: 'Synthetic access denied' })).toBeVisible()
  await expect(initial).toHaveCount(0)
  await expect(appointment).toHaveCount(0)
  expect(reads).toHaveLength(3)
  denied = false
  await page.getByRole('button', { name: 'Retry', exact: true }).click()
  await expect(appointment).toBeVisible()
  expect(reads).toEqual(['42', '43', '42', '42'])
  expect(optionReads).toBe(6)
})

for (const mode of ['complete', 'missing', 'fallback']) test(`calendar groups existing source reads and preserves initialization and retry: ${mode}`, async ({ page }) => {
  const feeds = [feed, { ...feed, id: 10, connection_id: 43, label: 'Synthetic second source', source_kind: 'caldav', is_default: false },
    { ...feed, id: 11, connection_id: 44, label: 'Synthetic third source', source_kind: 'caldav', is_default: false }]
  if (mode === 'complete') for (let n = 0; n < 9; n++) feeds.push({ ...feed, id: 12 + n, connection_id: 45 + n, label: `Synthetic additional source ${n}`, source_kind: 'caldav', is_default: false })
  const model = await calendar(page, { feeds })
  await jsonRoute(page, '**/api/calendars/connection-options', feeds.map(feed => ({ id: feed.connection_id, agent_id: 7, label: `Synthetic connection ${feed.connection_id}` })))
  let recovered = false, groupedReads = 0
  let failureStatus = 503
  const individualReads = []
  await page.route('**/api/calendars?*', route => {
    const params = new URL(route.request().url()).searchParams
    const connection = Number(params.get('connection_id'))
    if (connection) {
      individualReads.push(connection)
      if (mode === 'fallback' && connection === 43 && !recovered) return route.fulfill({ status: failureStatus, json: { detail: 'Synthetic unavailable source' } })
      return route.fulfill({ json: model.feeds.filter(feed => feed.connection_id === connection) })
    }
    groupedReads++
    expect(params.get('agent_id')).toBe('7')
    if (mode === 'fallback' && !recovered) return route.fulfill({ status: 503, json: { detail: 'Synthetic grouped read failure' } })
    const selected = mode === 'missing' && !recovered ? model.feeds.filter(feed => feed.connection_id !== 43) : model.feeds
    return route.fulfill({ json: [...selected, { ...feed, id: 99, agent_id: 8, connection_id: 99, label: 'Synthetic other context' }] })
  })
  await start(page)
  await expect(page.getByRole('checkbox', { name: feed.label, exact: true })).toBeVisible()
  await expect(page.getByRole('checkbox', { name: 'Synthetic third source', exact: true })).toBeVisible()
  await expect(page.getByText('Synthetic other context', { exact: true })).toHaveCount(0)
  expect(groupedReads).toBe(1)
  expect(individualReads).toEqual(mode === 'complete' ? [] : mode === 'missing' ? [43] : [42, 43, 44])
  if (mode === 'fallback') {
    await expect(page.getByRole('alert')).toBeVisible()
    recovered = true
    await page.getByRole('button', { name: 'Retry', exact: true }).click()
    await expect(page.getByRole('alert')).toHaveCount(0)
  } else {
    recovered = true
    model.feeds[1].label = 'Synthetic renamed source'
    await page.getByRole('button', { name: 'Refresh', exact: true }).click()
    await expect(page.getByRole('checkbox', { name: 'Synthetic renamed source', exact: true })).toBeVisible()
  }
  await expect(page.getByRole('checkbox', { name: model.feeds[1].label, exact: true })).toBeVisible()
  expect(groupedReads).toBe(2)
  if (mode === 'fallback') {
    recovered = false
    await page.getByRole('button', { name: 'Refresh', exact: true }).click()
    await expect(page.getByRole('alert')).toBeVisible()
    const second = page.getByRole('checkbox', { name: model.feeds[1].label, exact: true })
    await expect(second).toBeVisible()
    failureStatus = 403
    await page.getByRole('button', { name: 'Retry', exact: true }).click()
    await expect(second).toHaveCount(0)
    await expect(page.getByRole('checkbox', { name: feed.label, exact: true })).toBeVisible()
    expect(groupedReads).toBe(4)
  }
})

for (const width of [390, 1440]) test(`calendar reference menu works with button, right click and keyboard at ${width}px`, async ({ page }, testInfo) => {
  await page.setViewportSize({ width, height: 950 })
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write'])
  await calendar(page)
  await start(page)
  if (width < 1024) await page.getByRole('button', { name: 'Show calendars', exact: true }).click()
  const row = page.locator('.calendar-choice').filter({ hasText: feed.label })
  await row.hover()
  await row.getByRole('button', { name: `Calendar settings · ${feed.label}`, exact: true }).click()
  await expect(page.getByRole('menuitem', { name: 'Hide calendar', exact: true })).toBeVisible()
  await expect(page.getByRole('menuitem', { name: 'Request synchronization', exact: true })).toHaveCount(0)
  await page.getByRole('menuitem', { name: 'Copy reference', exact: true }).click()
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe('galaris://calendar/9')
  await row.getByText(feed.label, { exact: true }).click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Hide calendar', exact: true }).click()
  await expect(row.getByRole('checkbox')).not.toBeChecked()
  await expect(page.getByRole('button', { name: /Prepare synthetic review/ })).toHaveCount(0)
  await row.press('Shift+F10')
  await page.getByRole('menuitem', { name: 'Show calendar', exact: true }).click()
  await expect(row.getByRole('checkbox')).toBeChecked()
  await row.getByText(feed.label, { exact: true }).click({ button: 'right' })
  await page.screenshot({ path: testInfo.outputPath('calendar-context-menu.png'), fullPage: true })
  await page.getByRole('menuitem', { name: 'Calendar settings', exact: true }).click()
  await expect(page.getByRole('dialog').getByRole('textbox', { name: 'Label', exact: true })).toHaveValue(feed.label)
})

test('external calendar menu starts synchronization and respects edit permission', async ({ page }) => {
  const model = await calendar(page, { feeds: [{ ...feed, source_kind: 'caldav', is_default: false }] })
  let requests = 0, historyReads = 0, run = null
  await page.route('**/api/calendars/9/sync-runs?*', route => { historyReads++; return route.fulfill({ json: run ? [run] : [] }) })
  await page.route('**/api/calendars/9/test', route => {
    requests++
    run = { id: `00000000-0000-0000-0000-${String(requests).padStart(12, '0')}`, state: 'running', stage: 'read',
      started_at: new Date().toISOString(), finished_at: null, error_category: null, progress: null }
    return route.fulfill({ json: { calendar_id: 9, ok: true, sync_run_id: run.id, events_seen: 1, next_events: [] } })
  })
  await start(page)
  const row = page.locator('.calendar-choice').filter({ hasText: feed.label })
  await row.getByText(feed.label, { exact: true }).click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Request synchronization', exact: true }).click()
  await expect.poll(() => requests).toBe(1)
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByRole('status')).toContainText('In progress')
  const eventReads = model.queries.length
  Object.assign(run, { state: 'success', stage: 'complete', finished_at: new Date().toISOString(), progress: syncProgress({ calendar_changed: true, applied: 1 }) })
  await expect(dialog.getByRole('button', { name: /Completed/ })).toBeVisible()
  await expect.poll(() => model.queries.length).toBeGreaterThan(eventReads)
  await expect(dialog).toBeVisible()
  await dialog.getByRole('button', { name: 'New synchronization', exact: true }).click()
  await expect.poll(() => requests).toBe(2)
  await expect(dialog.getByRole('status')).toContainText('In progress')
  const unchangedEventReads = model.queries.length
  Object.assign(run, { state: 'success', stage: 'complete', finished_at: new Date().toISOString(), progress: syncProgress({ applied: 2, downloaded: 2 }) })
  await expect(dialog.getByRole('button', { name: /Completed/ })).toBeVisible()
  const unchangedHistoryReads = historyReads
  await expect.poll(() => historyReads).toBeGreaterThan(unchangedHistoryReads)
  expect(model.queries.length).toBe(unchangedEventReads)
  await expect(dialog).toBeVisible()
  await dialog.getByRole('button', { name: 'New synchronization', exact: true }).click()
  await expect.poll(() => requests).toBe(3)
  await expect(dialog.getByRole('status')).toContainText('In progress')
  Object.assign(run, { state: 'error', error_category: 'Synthetic sync failure', finished_at: new Date().toISOString(), progress: syncProgress({ calendar_changed: true, applied: 1 }) })
  await expect(dialog.getByRole('alert')).toContainText('Synthetic sync failure')
  await expect.poll(() => model.queries.length).toBeGreaterThan(unchangedEventReads)
  await expect(dialog).toBeVisible()
  await dialog.getByRole('button', { name: 'Close', exact: true }).click()
  await setPrivileges(page, ['CALENDAR_ACCESS'])
  await row.getByText(feed.label, { exact: true }).click({ button: 'right' })
  await expect(page.getByRole('menuitem', { name: 'Request synchronization', exact: true })).toHaveCount(0)
})

test('calendar resource opens its real calendar through a deep link and supports retry', async ({ page }) => {
  await calendar(page, { feeds: [{ ...feed }, { ...feed, id: 10, label: 'Synthetic second calendar' }] })
  let unavailable = true
  await page.route('**/api/calendars/9', route => route.fulfill(unavailable ? { status: 404, json: { detail: 'Synthetic calendar unavailable' } } : { json: feed }))
  await mount(page, 'app/calendar/components/CalendarResourceDialog.vue', { props: { calendarId: 9 }, route: '/chat', privileges: ['CALENDAR_ACCESS'] })
  await expect(page.getByRole('alert')).toContainText('Synthetic calendar unavailable')
  unavailable = false
  await page.getByRole('button', { name: 'Retry', exact: true }).click()
  await expect(page.getByRole('link', { name: 'Open calendar', exact: true })).toHaveAttribute('href', '/calendar?calendar_id=9&agent_id=7')
  await expect(page.getByRole('dialog').locator('img')).toHaveCount(0)
  await start(page, { route: '/calendar?calendar_id=9&date=2026-11-12&view=month&timezone=Europe%2FParis' })
  await expect(page.getByRole('checkbox', { name: feed.label, exact: true })).toBeChecked()
  await expect(page.getByRole('checkbox', { name: 'Synthetic second calendar', exact: true })).not.toBeChecked()
  await expect(page.getByRole('button', { name: /Prepare synthetic review/ })).toBeVisible()
})

test('calendar color choices survive reopening and stay private to each user', async ({ page }, testInfo) => {
  await page.setViewportSize({ width: 390, height: 950 })
  await calendar(page)
  await jsonRoute(page, '**/api/memory/agenda?*', { items: [], complete: true })
  await jsonRoute(page, '**/api/goals/agenda?*', { items: [], complete: true })
  const settingsOptions = { privileges: ['CALENDAR_EDIT', 'MEMORY_ACCESS', 'GOAL_ACCESS'] }
  const openPalette = async () => {
    await page.getByRole('button', { name: 'Show calendars', exact: true }).click()
    await page.getByText('Synthetic agenda', { exact: true }).click()
  }
  const choose = async color => {
    await page.getByRole('combobox', { name: 'Calendar color', exact: true }).click()
    await page.getByRole('option', { name: color, exact: true }).click()
    await page.getByRole('dialog').getByRole('button', { name: 'Save', exact: true }).click()
  }
  await start(page, settingsOptions)
  await openPalette()
  await choose('Green')
  await expect(page.getByRole('combobox', { name: 'Calendar color', exact: true })).toHaveValue('Green')
  await page.screenshot({ path: testInfo.outputPath('calendar-colors-mobile.png'), fullPage: true })
  await start(page, settingsOptions)
  await openPalette()
  await expect(page.getByRole('combobox', { name: 'Calendar color', exact: true })).toHaveValue('Green')
  await start(page, { ...settingsOptions, user: { id: 2 } })
  await openPalette()
  await expect(page.getByRole('combobox', { name: 'Calendar color', exact: true })).not.toHaveValue('Green')
  await choose('Violet')
  await start(page, settingsOptions)
  await openPalette()
  await expect(page.getByRole('combobox', { name: 'Calendar color', exact: true })).toHaveValue('Green')
  for (const [layer, color] of [['Goals', 'Orange'], ['Memory', 'Red']]) {
    await page.getByRole('dialog').getByRole('button', { name: 'Close', exact: true }).last().click()
    await page.getByRole('button', { name: `Calendar settings: ${layer}`, exact: true }).click()
    await choose(color)
  }
  await start(page, settingsOptions)
  await page.getByRole('button', { name: 'Show calendars', exact: true }).click()
  for (const [layer, color] of [['Goals', 'Orange'], ['Memory', 'Red']]) {
    await page.getByRole('button', { name: `Calendar settings: ${layer}`, exact: true }).press('Enter')
    await expect(page.getByRole('combobox', { name: 'Calendar color', exact: true })).toHaveValue(color)
    await page.getByRole('dialog').getByRole('button', { name: 'Close', exact: true }).last().click()
  }
})

test('future Goal months render while Memory is pending and late Memory responses cannot restore another month', async ({ page }) => {
  await calendar(page)
  const pending = []
  await page.route('**/api/memory/agenda?*', async route => {
    await new Promise(resolve => pending.push(resolve))
    try { await route.fulfill({ json: { items: [], complete: true } }) } catch { /* Navigation may abort the old month. */ }
  })
  await page.route('**/api/goals/agenda?*', route => {
    const url = new URL(route.request().url())
    const items = ['2026-12-12T09:00:00Z', '2027-01-12T09:00:00Z']
      .filter(at => Date.parse(at) >= Date.parse(url.searchParams.get('start')) && Date.parse(at) < Date.parse(url.searchParams.get('end')))
      .map(scheduled => ({ id: scheduled, goal_id: goal.id,
      title: `Synthetic future Goal ${scheduled.slice(0, 7)}`, scheduled_at: scheduled,
      timezone: 'UTC', projected: true, state: 'scheduled' }))
    return route.fulfill({ json: { items, complete: true } })
  })
  await start(page, { route: '/calendar?agent_id=7&date=2026-12-12&view=month&timezone=UTC',
    privileges: ['CALENDAR_EDIT', 'GOAL_ACCESS', 'MEMORY_ACCESS'] })
  await expect(page.getByRole('button', { name: /Synthetic future Goal 2026-12/ })).toBeVisible()
  await page.getByRole('button', { name: 'Next period', exact: true }).click()
  await expect(page.getByRole('button', { name: /Synthetic future Goal 2027-01/ })).toBeVisible()
  for (const release of pending) release()
  await expect(page.getByRole('button', { name: 'Refresh', exact: true })).toBeEnabled()
  await expect(page.getByRole('button', { name: /Synthetic future Goal 2026-12/ })).toHaveCount(0)
})

for (const width of [390, 1440]) for (const editable of [false, true]) test(`Memory agenda opens the full item, retries and stays informational at ${width}px (${editable ? 'edit' : 'read'})`, async ({ page }, testInfo) => {
  await page.setViewportSize({ width, height: 950 })
  const model = await calendar(page)
  const memoryId = '00000000-0000-0000-0000-000000000101'
  const memory = { ...document, id: memoryId, title: 'Synthetic annual memory', node_kind: 'memory', media_type: 'text/html',
    payload: { text: '<p>Synthetic annual observation preserved in Memory.</p>' } }
  const occurrence = { id: '00000000-0000-0000-0000-000000000102', memory_id: memoryId, uri: `memory://${memoryId}`,
    title: memory.title, excerpt: 'Synthetic annual observation', revision: 3,
    start: '2026-11-12T00:00:00+01:00', end: '2026-11-13T00:00:00+01:00', all_day: true,
    timezone: 'Europe/Paris', temporal: { month: 11, day: 12 } }
  let failure = true, readCount = 0
  await page.route('**/api/memory/agenda?*', route => {
    readCount++
    if (failure) return route.fulfill({ status: 503, json: { detail: 'Synthetic memory read failure' } })
    const url = new URL(route.request().url())
    return route.fulfill({ json: { items: occurrence.start < url.searchParams.get('end') && occurrence.end > url.searchParams.get('start') ? [occurrence] : [], complete: true } })
  })
  let saves = 0
  await page.route(`**/api/memory/items/${memoryId}?*`, route => {
    expect(new URL(route.request().url()).searchParams.get(route.request().method() === 'PUT' ? 'actor_agent_id' : 'agent_id')).toBe('7')
    if (route.request().method() === 'PUT') {
      const body = route.request().postDataJSON()
      expect(body.expected_revision).toBe(memory.revision)
      Object.assign(memory, { payload: body.payload, keywords: body.keywords, temporal: body.temporal, revision: memory.revision + 1, lock_version: memory.lock_version + 1 })
      saves++
    }
    return route.fulfill({ json: memory })
  })
  await jsonRoute(page, `**/api/memory/items/${memoryId}/links?*`, [])
  await jsonRoute(page, `**/api/memory/items/${memoryId}/revisions?*`, [{ revision: 3, created_at: memory.created_at, keywords: [], author_agent_id: 7, work_id: null, content_hash: 'synthetic' }])
  await jsonRoute(page, '**/api/memory/findings?*', [])
  await start(page, { privileges: ['CALENDAR_EDIT', editable ? 'MEMORY_EDIT' : 'MEMORY_ACCESS'] })
  await expect(page.getByText('Unable to load the Memory agenda.', { exact: true })).toBeVisible()
  failure = false
  await page.getByRole('button', { name: 'Retry', exact: true }).click()
  const chip = page.getByRole('button', { name: /Synthetic annual memory/ })
  await expect(chip).toBeVisible()
  expect(model.stateReads.every(body => body.occurrences.every(row => row.event_id !== occurrence.id))).toBe(true)
  if (width < 1024) await page.getByRole('button', { name: 'Show calendars', exact: true }).click()
  await page.getByRole('checkbox', { name: 'Memory', exact: true }).uncheck()
  await expect(chip).toHaveCount(0)
  await page.getByRole('checkbox', { name: 'Memory', exact: true }).check()
  await expect(chip).toBeVisible()
  expect(readCount).toBeGreaterThan(1)
  expect(model.writes).toEqual([])
  await page.screenshot({ path: testInfo.outputPath('memory-agenda.png'), fullPage: true, animations: 'disabled' })
  await page.evaluate(() => window.testApp.dark(true))
  await page.screenshot({ path: testInfo.outputPath('memory-agenda-dark.png'), fullPage: true, animations: 'disabled' })
  const agendaRoute = await page.evaluate(() => window.testApp.router.currentRoute.value.fullPath)
  await chip.click()
  const dialog = page.getByRole('dialog')
  await expect(dialog.locator('[data-editor-surface]')).toHaveText('Synthetic annual observation preserved in Memory.')
  await expect(dialog.locator('[data-editor-surface]')).toHaveAttribute('contenteditable', String(editable))
  await dialog.getByRole('tab', { name: 'Links and relations', exact: true }).click()
  await expect(dialog.getByText('No explicit relation.', { exact: true })).toBeVisible()
  await dialog.getByRole('tab', { name: 'History', exact: true }).click()
  await expect(dialog.getByRole('button', { name: /^Version 3/ })).toBeVisible()
  await dialog.getByRole('tab', { name: 'Memory', exact: true }).click()
  if (editable) {
    await dialog.locator('[data-editor-surface]').fill('Synthetic memory updated from the agenda.')
    await dialog.getByRole('button', { name: 'Save', exact: true }).click()
    await expect.poll(() => saves).toBe(1)
    await expect(dialog.locator('[data-editor-surface]')).toHaveText('Synthetic memory updated from the agenda.')
  } else await expect(dialog.getByRole('button', { name: 'Save', exact: true })).toHaveCount(0)
  await page.screenshot({ path: testInfo.outputPath('memory-item-dark.png'), animations: 'disabled' })
  await page.evaluate(() => window.testApp.dark(false))
  await page.screenshot({ path: testInfo.outputPath('memory-item-light.png'), animations: 'disabled' })
  await dialog.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(dialog).toHaveCount(0)
  await expect(chip).toBeVisible()
  expect(await page.evaluate(() => window.testApp.router.currentRoute.value.fullPath)).toBe(agendaRoute)
  await chip.click()
  await expect(dialog.locator('[data-editor-surface]')).toHaveText(editable ? 'Synthetic memory updated from the agenda.' : 'Synthetic annual observation preserved in Memory.')
  await dialog.getByRole('button', { name: 'Close', exact: true }).click()
  expect(model.writes).toEqual([])
})
async function workDetails(page) {
  const work = { id: workId, label: 'Synthetic agenda Work', objective: '<p>Synthetic appointment work</p>', status: 'SUCCESS', paused: false, agent_id: null,
    tree_parent_id: null, parent_id: null, directly_linked: true, topic_id: null, data: {}, execution_result: result,
    revision: 1, created_at: event.start, updated_at: null, effort: 'standard', ai: true, cost: 0, messages: [] }
  await jsonRoute(page, `**/api/work/${workId}/full`, work)
  await jsonRoute(page, `**/api/work/${workId}`, work)
  await jsonRoute(page, `**/api/work/${workId}/children?summary=true`, [])
  await jsonRoute(page, `**/api/work/${workId}/budget`, { enabled: false, scope: 'work_tree', provider_hard_cap: false,
    recorded_tokens: 0, recorded_cost: 0, active_phases: 0, reserved_tokens: 0, reserved_cost: 0,
    remaining_tokens: null, remaining_cost: null, remaining_seconds: null })
  await jsonRoute(page, '**/api/work/activity', [])
  await jsonRoute(page, '**/api/topics?*', [])
}
async function openWorkInAgenda(page, buttonName, workLabel) {
  const agendaUrl = page.url()
  await page.getByRole('dialog').getByRole('button', { name: buttonName, exact: true }).click()
  const workDialog = page.getByRole('dialog').last()
  await expect(workDialog.getByText(workLabel, { exact: true })).toBeVisible()
  await expect(page).toHaveURL(agendaUrl)
  await page.screenshot({ path: test.info().outputPath(`${workLabel.replaceAll(' ', '-')}-modal.png`), fullPage: true, animations: 'disabled' })
  await workDialog.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(page.getByRole('dialog')).toHaveCount(1)
  await expect(page).toHaveURL(agendaUrl)
}

for (const width of [390, 1440]) test(`Goal agenda passages open their exact Work and refresh without duplicate calendar launches at ${width}px`, async ({ page }, testInfo) => {
  await page.setViewportSize({ width, height: 950 })
  const model = await calendar(page)
  await workDetails(page)
  const goalId = '00000000-0000-0000-0000-000000000095'
  const currentGoal = { ...goal, id: goalId, title: 'Synthetic daily Goal passage' }
  await jsonRoute(page, `**/api/goals/${goalId}`, currentGoal)
  await jsonRoute(page, `**/api/goals/${goalId}/cycles?*`, { items: [], total: 0, page: 1, page_size: 50 })
  await jsonRoute(page, '**/api/goals/tree', { items: [currentGoal], total: 1 })
  await jsonRoute(page, '**/api/goals/runtime-status', { globally_paused: false, schedule_enabled: false, timezone: 'UTC', is_active: true, inactive_reason: null, next_active_at: null })
  await jsonRoute(page, '**/api/agents?*', [agent])
  await jsonRoute(page, '**/api/agents/titles?*', [])
  const passage = { id: '00000000-0000-0000-0000-000000000096', goal_id: goalId,
    title: 'Synthetic daily Goal passage', scheduled_at: '2026-11-12T08:00:00Z', timezone: 'Europe/Paris',
    projected: true, state: 'scheduled', cycle_id: null, sequence: null, work_uri: null,
    started_at: null, finished_at: null, verdict: null, reason: null }
  await page.route('**/api/goals/agenda?*', route => {
    const url = new URL(route.request().url())
    return route.fulfill({ json: { items: passage.scheduled_at >= url.searchParams.get('start') && passage.scheduled_at < url.searchParams.get('end') ? [passage] : [], complete: true } })
  })
  await start(page, { privileges: ['CALENDAR_EDIT', 'GOAL_ACCESS', 'WORK_ACCESS'] })
  await page.getByRole('button', { name: /Synthetic daily Goal passage/ }).click()
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByText(/Projected passage/)).toBeVisible()
  await expect(dialog.getByRole('button', { name: 'Open Work', exact: true })).toHaveCount(0)
  await dialog.getByRole('button', { name: 'Close', exact: true }).click()
  Object.assign(passage, { projected: false, state: 'running', cycle_id: 'synthetic-cycle', sequence: 4,
    work_uri: `galaris://work/${workId}`, started_at: '2026-11-12T08:10:00Z' })
  await page.getByRole('button', { name: 'Refresh', exact: true }).click()
  await page.getByRole('button', { name: /Synthetic daily Goal passage/ }).click()
  await expect(dialog.getByText('Cycle 4', { exact: true })).toBeVisible()
  await openWorkInAgenda(page, 'Open Work', 'Synthetic agenda Work')
  const agendaUrl = page.url()
  await dialog.getByRole('button', { name: 'Open Goal', exact: true }).click()
  const goalDialog = page.getByRole('dialog').last()
  await expect(goalDialog.getByRole('tab', { name: 'Goal', exact: true })).toBeVisible()
  await expect(goalDialog.getByText(currentGoal.title, { exact: true })).toBeVisible()
  await expect(page).toHaveURL(agendaUrl)
  await page.screenshot({ path: testInfo.outputPath('goal-modal.png'), fullPage: true, animations: 'disabled' })
  await goalDialog.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(dialog).toHaveCount(1)
  await expect(page).toHaveURL(agendaUrl)
  for (const dark of [false, true]) {
    await page.evaluate(dark => window.testApp.dark(dark), dark)
    await page.screenshot({ path: testInfo.outputPath(`goal-passage-${dark ? 'dark' : 'light'}.png`), fullPage: true, animations: 'disabled' })
  }
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)
  expect(model.stateReads.every(batch => batch.occurrences.every(row => row.event_id !== passage.id))).toBeTruthy()
  expect(model.writes).toEqual([])
})

for (const width of [390, 1440]) test(`calendar opens an event, shows its work item and preserves event actions at ${width}px`, async ({ page }, testInfo) => {
  await page.setViewportSize({ width, height: 1000 })
  const model = await calendar(page, { actions: [{ id: 'synthetic-action', event_id: id, revision: 1, instructions: 'Existing synthetic instructions', anchor: 'start', offset_minutes: -10, active: true, recurrence_key: null, max_lateness_minutes: 60 }] })
  await workDetails(page)
  await start(page)
  await expect(page.getByRole('button', { name: /Prepare synthetic review/ })).toBeVisible()
  await expect.poll(() => model.stateReads.length).toBeGreaterThan(0)
  await page.getByRole('button', { name: /Prepare synthetic review/ }).click()
  const panel = page.getByRole('dialog')
  await expect(panel.getByText('Synthetic event content')).toBeVisible()
  const exported = page.waitForEvent('download')
  await panel.getByRole('button', { name: 'Download event (.ics)', exact: true }).click()
  const calendarFile = await exported, chunks = []
  for await (const chunk of await calendarFile.createReadStream()) chunks.push(chunk)
  expect(Buffer.concat(chunks).toString('utf8')).toBe(detail.ical)
  await expect(panel.getByText('Completed', { exact: true })).toBeVisible()
  await openWorkInAgenda(page, 'Open Work', 'Synthetic agenda Work')
  await panel.getByRole('button', { name: 'Edit launch', exact: true }).click()
  const action = page.getByRole('dialog').last()
  await action.getByLabel('Work instructions', { exact: true }).fill('Prepare the synthetic review with its agenda')
  await action.getByLabel('Minutes', { exact: true }).fill('20')
  await action.getByRole('button', { name: 'Save launch', exact: true }).click()
  await expect.poll(() => model.writes.find(row => row.method === 'action')?.body).toMatchObject({ anchor: 'start', offset_minutes: -20, instructions: 'Prepare the synthetic review with its agenda', recurrence_key: null })
  await expect(page.getByRole('dialog')).toHaveCount(1)
  await panel.getByRole('button', { name: 'Launch again', exact: true }).click()
  await page.getByRole('dialog').last().getByRole('button', { name: 'Launch again', exact: true }).click()
  await expect.poll(() => model.writes.find(row => row.method === 'relaunch')?.body).toMatchObject({ expected_event_revision: 1 })
  await expect(page.getByRole('dialog')).toHaveCount(1)
  await page.keyboard.press('Escape')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  for (const dark of [false, true]) {
    await page.evaluate(dark => window.testApp.dark(dark), dark)
    await page.screenshot({ path: testInfo.outputPath(`calendar-month-${dark ? 'dark' : 'light'}.png`), fullPage: true, animations: 'disabled' })
  }
  expect(model.queries.every(url => Date.parse(url.searchParams.get('end')) - Date.parse(url.searchParams.get('start')) <= 32 * 86400000)).toBe(true)
})

test('creating an event preserves all-day inclusive dates, recurrence and a failed event draft on retry', async ({ page }) => {
  const model = await calendar(page, { events: [], createFailure: true })
  const contactId = '00000000-0000-0000-0000-000000000105'
  const linked = { memory_item_id: contactId, owner_agent_id: 7, display_name: 'Synthetic calendar contact', identities: [], coordinates: { phone_numbers: [], postal_addresses: [] } }
  await jsonRoute(page, '**/api/contacts?*', { items: [linked], total: 1, limit: 50, offset: 0, has_more: false })
  await jsonRoute(page, `**/api/contacts/${contactId}`, linked)
  await start(page, { privileges: ['CALENDAR_EDIT', 'WORK_ACCESS', 'CONTACT_ACCESS'] })
  await page.getByRole('group', { name: 'Create event · Thursday, November 12, 2026', exact: true }).press('Enter')
  const editor = page.getByRole('dialog')
  await editor.getByLabel('Title', { exact: true }).fill('Synthetic workshop')
  await editor.getByRole('combobox', { name: 'Linked contact (optional)' }).click()
  await page.getByRole('option', { name: 'Synthetic calendar contact', exact: true }).click()
  await editor.getByRole('checkbox', { name: 'All day', exact: true }).check()
  await editor.getByLabel('Start date', { exact: true }).fill('2026-11-12')
  await editor.getByLabel('End date (inclusive)', { exact: true }).fill('2026-11-14')
  await editor.getByLabel('Repeat', { exact: true }).click(); await page.getByRole('option', { name: 'Weekly', exact: true }).click()
  await editor.getByLabel('Description', { exact: true }).fill('Prepare synthetic workshop')
  await editor.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(editor.getByRole('alert')).toContainText('Synthetic event save failure')
  await expect(editor.getByLabel('Description', { exact: true })).toHaveValue('Prepare synthetic workshop')
  expect(model.writes.filter(row => row.method === 'create')).toHaveLength(1)
  expect(model.writes[0].body).toMatchObject({ start: '2026-11-12', end: '2026-11-15', rrule: 'FREQ=WEEKLY;INTERVAL=1', contact_id: contactId })
  model.createFailure = false
  await editor.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(editor.getByText('Synthetic workshop', { exact: true })).toBeVisible()
  expect(model.writes.filter(row => row.method === 'create')).toHaveLength(2)
  expect(model.writes.filter(row => row.method === 'action')).toHaveLength(0)
  expect(model.detail.contact_id).toBe(contactId)
})

for (const width of [390, 1440]) test(`calendar saves the selected process on an event and shows its run at ${width}px`, async ({ page }, testInfo) => {
  await page.setViewportSize({ width, height: 900 })
  const processName = 'Synthetic stock check'
  const processId = 196
  const runId = '00000000-0000-0000-0000-000000000196'
  const model = await calendar(page, { events: [], executions: [{ ...execution, work_uri: null,
    process_run_id: runId, process_run_engine: 'galaris' }] })
  await jsonRoute(page, '**/api/calendars/9/process-options', [{ id: processId, label: processName }])
  await start(page, { privileges: ['CALENDAR_EDIT', 'PROCESS_LAUNCH', 'PROCESS_READ'] })
  await page.getByRole('group', { name: 'Create event · Thursday, November 12, 2026', exact: true }).press('Enter')
  const editor = page.getByRole('dialog')
  const selector = editor.getByRole('combobox', { name: 'Action to trigger' })
  await expect(editor.getByText('No process, launch a work')).toBeVisible()
  await editor.getByLabel('Title', { exact: true }).fill('Synthetic scheduled review')
  await selector.click()
  await page.getByRole('option', { name: processName, exact: true }).click()
  await expect(page.getByRole('option', { name: processName, exact: true })).toBeHidden()
  for (const dark of [false, true]) {
    await page.evaluate(dark => window.testApp.dark(dark), dark)
    await page.screenshot({ path: testInfo.outputPath(`calendar-editor-${dark ? 'dark' : 'light'}.png`), animations: 'disabled' })
  }
  await page.route(new RegExp(`/api/calendars/9/events/${id}(?:\\?.*)?$`), route => route.fulfill({
    json: { ...model.detail, process_label: processName },
  }))
  await editor.getByRole('button', { name: 'Save', exact: true }).click()
  await expect.poll(() => model.writes.find(row => row.method === 'create')?.body.process_definition_id).toBe(processId)
  const detailPanel = page.getByRole('dialog')
  await expect(detailPanel.getByText(processName, { exact: true })).toBeVisible()
  await expect(detailPanel.getByRole('button', { name: 'Open Work', exact: true })).toHaveCount(0)
  const runUri = `galaris://processes/runs/${runId}`
  await jsonRoute(page, `**/api/processes/internal/runs/${runId}?*`, { id: runId, label: processName, status: 'success',
    graph: { schema_version: 'galaris.bpmn/v2', nodes: [], flows: [], actors: [] }, nodes: [], total: 0,
    page: 1, page_size: 50, events: [], event_cursor: 0, breakpoints: [], node_statuses: {}, can_control: false, paused: false,
    data: {}, files: [], data_revision: 1, data_uri: `${runUri}/data`, attachments_uri: `${runUri}/attachments/` })
  await jsonRoute(page, `**/api/processes/internal/runs/${runId}/metrics*`, { direct: {}, inclusive: {}, work_items: {}, nodes: {}, partial: false })
  await detailPanel.getByRole('button', { name: 'View process run', exact: true }).click()
  await expect(page.getByRole('dialog').last().getByRole('link', { name: `Copy run URL: ${runId}`, exact: true })).toHaveAttribute('href', runUri)
})

test('clicking a blank day creates an all-day appointment while existing events and day navigation remain usable', async ({ page }) => {
  const model = await calendar(page)
  await start(page)
  const dayNumber = page.getByRole('button', { name: 'Thursday, November 12, 2026', exact: true })
  await expect(dayNumber).toBeVisible()
  const borders = await dayNumber.evaluate(button => [getComputedStyle(button).borderTopWidth, getComputedStyle(button, '::before').borderTopWidth])
  expect(borders).toEqual(['0px', '0px'])
  const day = page.locator('.month-cell').filter({ has: dayNumber })
  await day.click({ position: { x: 8, y: 115 } })
  const editor = page.getByRole('dialog')
  await expect(editor.getByRole('checkbox', { name: 'All day', exact: true })).toBeChecked()
  await expect(editor.getByLabel('Start date', { exact: true })).toHaveValue('2026-11-12')
  await editor.getByLabel('Title', { exact: true }).fill('Synthetic whole-day appointment')
  await editor.getByRole('button', { name: 'Save', exact: true }).click()
  await expect.poll(() => model.writes.find(row => row.method === 'create')?.body).toMatchObject({ start: '2026-11-12', end: '2026-11-13' })
  await expect(page.getByRole('dialog').getByText('Synthetic whole-day appointment', { exact: true })).toBeVisible()
  await page.keyboard.press('Escape')
  await dayNumber.click()
  await expect(page.getByRole('region', { name: 'Day', exact: true })).toBeVisible()
})

for (const view of ['week', 'day']) test(`selecting 9–11 in ${view} opens and saves a two-hour appointment`, async ({ page }, testInfo) => {
  const model = await calendar(page, { events: [] })
  await start(page, { route: `/calendar?agent_id=7&date=2026-11-12&view=${view}&timezone=Europe%2FParis` })
  const startSlot = page.getByRole('button', { name: 'Create event · 2026-11-12 09:00', exact: true })
  const endSlot = page.getByRole('button', { name: 'Create event · 2026-11-12 11:00', exact: true })
  const startBox = await startSlot.boundingBox(), endBox = await endSlot.boundingBox()
  expect(startBox).not.toBeNull(); expect(endBox).not.toBeNull()
  await page.mouse.move(startBox.x + startBox.width / 2, startBox.y + startBox.height / 2)
  await page.mouse.down()
  await page.mouse.move(endBox.x + endBox.width / 2, endBox.y + endBox.height / 2, { steps: 8 })
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page.getByRole('status').filter({ hasText: '09:00 – 11:00' })).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath(`calendar-${view}-selection.png`), animations: 'disabled' })
  await page.mouse.up()
  const editor = page.getByRole('dialog')
  await expect(editor.getByLabel('Start time', { exact: true })).toHaveValue('09:00')
  await expect(editor.getByLabel('End time', { exact: true })).toHaveValue('11:00')
  await expect(editor.getByRole('checkbox', { name: 'All day', exact: true })).not.toBeChecked()
  await editor.getByLabel('Title', { exact: true }).fill('Synthetic selected appointment')
  await editor.getByRole('button', { name: 'Save', exact: true }).click()
  await expect.poll(() => model.writes.find(row => row.method === 'create')?.body).toMatchObject({ start: '2026-11-12T08:00:00.000Z', end: '2026-11-12T10:00:00.000Z' })
})

test.describe('event editing in another browser timezone', () => {
  test.use({ timezoneId: 'America/New_York' })
  test('a concurrent revision preserves the typed draft and reload restores the latest event', async ({ page }) => {
    const model = await calendar(page, { writeFailure: 409 })
    await start(page)
    await page.getByRole('button', { name: /Prepare synthetic review/ }).click()
    await page.getByRole('dialog').getByRole('button', { name: 'Edit', exact: true }).click()
    const editor = page.getByRole('dialog')
    await expect(editor.getByLabel('Start time', { exact: true })).toHaveValue('10:00')
    await editor.getByLabel('Title', { exact: true }).fill('Synthetic local draft')
    await editor.getByRole('button', { name: 'Save', exact: true }).click()
    await expect(editor.getByText(/This event changed/)).toBeVisible()
    await expect(editor.getByLabel('Title', { exact: true })).toHaveValue('Synthetic local draft')
    expect(model.writes[0].body).toMatchObject({ expected_revision: 1, start: event.start, end: event.end })
    model.detail = { ...model.detail, revision: 2, summary: 'Synthetic remote update' }
    await editor.getByRole('button', { name: 'Reload current version', exact: true }).click()
    await expect(page.getByRole('dialog').getByLabel('Title', { exact: true })).toHaveValue('Synthetic remote update')
  })
})

test('read-only subscriptions still permit local Work instructions; read-only privileges hide mutations', async ({ page }) => {
  const model = await calendar(page, { feeds: [{ ...feed, writable: false, source_kind: 'ical' }], actions: [{ id: 'synthetic-action', event_id: id, revision: 1, instructions: 'Existing synthetic instructions', anchor: 'start', offset_minutes: -10, active: true, recurrence_key: null, max_lateness_minutes: 60 }] })
  await start(page, { privileges: ['CALENDAR_ACCESS'] })
  await expect(page.getByRole('button', { name: 'Create event', exact: true })).toHaveCount(0)
  await page.getByRole('button', { name: /Prepare synthetic review/ }).click()
  await expect(page.getByRole('dialog').getByText('Read-only calendar')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Edit', exact: true })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Edit launch', exact: true })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Open Work' })).toHaveCount(0)
  await page.keyboard.press('Escape')
  await setPrivileges(page, ['CALENDAR_EDIT'])
  await page.getByRole('button', { name: /Prepare synthetic review/ }).click()
  await expect(page.getByRole('button', { name: 'Edit', exact: true })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Edit launch', exact: true })).toBeVisible()
  expect(model.writes).toEqual([])
})

test('calendar timezone selection, date navigation, all views and event deletion retain their event identities', async ({ page }, testInfo) => {
  const model = await calendar(page, { events: [event, { ...event, event_id: workId, summary: 'Synthetic overlapping appointment', start: '2026-11-12T09:30:00Z' }] })
  await start(page)
  const timezone = page.getByRole('combobox', { name: 'Display timezone', exact: true })
  await timezone.click()
  const zoneSearch = page.getByRole('textbox', { name: 'Search', exact: true })
  await expect(zoneSearch).toBeFocused()
  await zoneSearch.fill('synthetic-zone-that-does-not-exist')
  await expect(page.getByText('No data', { exact: true })).toBeVisible()
  await expect(timezone).toHaveValue('Europe/Paris')
  await zoneSearch.fill('addis')
  await zoneSearch.press('ArrowDown')
  await zoneSearch.press('Enter')
  await expect(timezone).toHaveValue('Africa/Addis_Ababa')
  await expect(zoneSearch).toHaveCount(0)
  await timezone.click()
  await expect(zoneSearch).toHaveValue('')
  await zoneSearch.fill('Europe/Paris')
  await page.getByRole('option', { name: 'Europe/Paris', exact: true }).click()
  for (const view of ['Week', 'Day', 'Schedule', 'Month']) {
    await page.getByRole('group', { name: 'Calendar view', exact: true }).getByRole('button', { name: view, exact: true }).click()
    await expect(page.getByRole('button', { name: /Synthetic overlapping appointment/ })).toBeVisible()
    await page.screenshot({ path: testInfo.outputPath(`calendar-${view.toLowerCase()}.png`), fullPage: true })
    if (view === 'Week') {
      await page.getByRole('region', { name: 'Week', exact: true }).getByRole('button', { name: /\bThursday\b/ }).press('Enter')
      const day = page.getByRole('region', { name: 'Day', exact: true })
      await expect(day.getByText(/\bThursday\b/)).toBeVisible()
      await expect(day.getByRole('button', { name: /\bThursday\b/ })).toHaveCount(0)
    }
  }
  await page.getByRole('button', { name: /Prepare synthetic review/ }).click()
  await page.getByRole('button', { name: 'Delete event', exact: true }).click()
  await page.getByRole('dialog').last().getByRole('button', { name: 'Delete event', exact: true }).click()
  await expect.poll(() => model.writes.find(row => row.method === 'DELETE')?.body).toEqual({ expected_revision: 1, scope: 'series' })
  await expect(page.getByRole('dialog')).toHaveCount(0)
})

for (const [width, view] of [[390, 'day'], [1440, 'week']]) test(`overlapping appointments remain individually reachable by pointer and keyboard in ${view}`, async ({ page }, testInfo) => {
  await page.setViewportSize({ width, height: 1000 })
  const events = [
    { ...event, event_id: 'long', summary: 'Synthetic long appointment', start: '2026-11-12T09:00:00Z', end: '2026-11-12T12:00:00Z' },
    { ...event, event_id: 'short', summary: 'Synthetic short appointment', start: '2026-11-12T09:00:00Z', end: '2026-11-12T09:05:00Z' },
    { ...event, event_id: 'next', summary: 'Synthetic next appointment', start: '2026-11-12T09:10:00Z', end: '2026-11-12T10:00:00Z' },
  ]
  await mount(page, 'app/calendar/components/CalendarBoard.vue', { props: {
    view, days: view === 'day' ? ['2026-11-12'] : ['2026-11-09', '2026-11-10', '2026-11-11', '2026-11-12', '2026-11-13', '2026-11-14', '2026-11-15'],
    date: '2026-11-12', timezone: 'UTC', events, feeds: [feed], executions: {}, canCreate: true, canEdit: true,
  } })
  for (const row of events) {
    const button = page.getByRole('button', { name: new RegExp(row.summary) })
    await button.scrollIntoViewIfNeeded()
    await page.mouse.move(0, 0)
    const point = await button.evaluate(element => {
      const box = element.getBoundingClientRect()
      return { x: box.x + box.width / 2, y: box.top + Math.min(12, box.height / 2) }
    })
    await expect.poll(() => page.evaluate(point => document.elementFromPoint(point.x, point.y)?.closest('button')?.getAttribute('aria-label'), point)).toContain(row.summary)
    await page.mouse.click(point.x, point.y)
    await expect.poll(() => page.evaluate(() => window.testApp.events.filter(event => event.name === 'open').at(-1)?.value.event_id)).toBe(row.event_id)
    await button.focus()
    await button.press('Enter')
    await expect.poll(() => page.evaluate(() => window.testApp.events.filter(event => event.name === 'open').at(-1)?.value.event_id)).toBe(row.event_id)
    await button.evaluate(element => element.blur())
  }
  await page.mouse.move(0, 0)
  for (const dark of [false, true]) {
    await page.evaluate(dark => window.testApp.dark(dark), dark)
    await page.screenshot({ path: testInfo.outputPath(`overlaps-${dark ? 'dark' : 'light'}.png`), animations: 'disabled' })
    await page.getByRole('button', { name: /Synthetic short appointment/ }).focus()
    await page.screenshot({ path: testInfo.outputPath(`overlaps-focus-${dark ? 'dark' : 'light'}.png`), animations: 'disabled' })
    await page.getByRole('button', { name: /Synthetic short appointment/ }).evaluate(element => element.blur())
  }
})

test('mini calendar reaches both ends of its four-century year range and preserves the date until a day is chosen', async ({ page }, testInfo) => {
  const currentYear = new Date().getFullYear()
  await calendar(page)
  await start(page)
  const mini = page.locator('.calendar-mini-date')
  const selectedDate = page.getByLabel('Go to date', { exact: true })
  await mini.getByRole('button', { name: 'November', exact: true }).click()
  await mini.locator('.q-date__calendar').waitFor({ state: 'hidden' })
  await expect(mini.getByRole('button', { name: 'January', exact: true })).toBeVisible()
  await mini.screenshot({ path: testInfo.outputPath('mini-months.png'), animations: 'disabled' })
  await mini.getByRole('button', { name: 'Back', exact: true }).click()
  await mini.locator('.q-date__months').waitFor({ state: 'hidden' })
  await expect(mini.getByRole('button', { name: 'November', exact: true })).toBeFocused()
  await expect(selectedDate).toHaveValue('2026-11-12')
  await mini.getByRole('button', { name: 'November', exact: true }).click()
  await mini.locator('.q-date__calendar').waitFor({ state: 'hidden' })
  await mini.getByRole('button', { name: 'November', exact: true }).click()
  await mini.getByRole('button', { name: '2026', exact: true }).click()
  const active = mini.getByRole('button', { name: '2026', exact: true })
  await expect(active).toBeFocused()
  await mini.screenshot({ path: testInfo.outputPath('mini-years.png'), animations: 'disabled' })
  await active.press('Home')
  const firstYear = mini.getByRole('button', { name: String(currentYear - 200), exact: true })
  await expect(firstYear).toBeFocused()
  await firstYear.press('Enter')
  await expect(selectedDate).toHaveValue('2026-11-12')
  await mini.getByRole('button', { name: String(currentYear - 200), exact: true }).click()
  await mini.getByRole('button', { name: String(currentYear - 200), exact: true }).press('End')
  const lastYear = mini.getByRole('button', { name: String(currentYear + 200), exact: true })
  await expect(lastYear).toBeFocused()
  await lastYear.press('Enter')
  await expect(selectedDate).toHaveValue('2026-11-12')
  await mini.getByRole('button', { name: `12 November ${currentYear + 200}`, exact: true }).click()
  await expect(selectedDate).toHaveValue(`${currentYear + 200}-11-12`)
  await expect(page.getByRole('heading', { name: `November ${currentYear + 200}`, exact: true })).toBeVisible()
})

test('series editing preserves text drafts and uses the original series date, while dragging moves only the selected occurrence', async ({ page }) => {
  const series = { ...detail, timezone: 'America/Santiago', recurring: true, rrule: 'FREQ=WEEKLY;BYDAY=TH;UNTIL=20261120T025959Z' }
  const model = await calendar(page, { events: [{ ...event, recurring: true }], detail: series, master: { ...series, start: '2026-10-29T09:00:00Z', end: '2026-10-29T10:00:00Z' } })
  await start(page)
  await page.getByRole('button', { name: /Prepare synthetic review/ }).click()
  await page.getByRole('button', { name: 'Edit', exact: true }).click()
  const editor = page.getByRole('dialog')
  await editor.getByLabel('Title', { exact: true }).fill('Synthetic series draft')
  await editor.getByLabel('Apply changes to', { exact: true }).click(); await page.getByRole('option', { name: 'All events in the series', exact: true }).click()
  await expect(editor.getByLabel('Start date', { exact: true })).toHaveValue('2026-10-29')
  await expect(editor.getByLabel('Title', { exact: true })).toHaveValue('Synthetic series draft')
  const lastDate = editor.getByLabel('Last recurrence date', { exact: true })
  await expect(lastDate).toHaveValue('2026-11-19')
  // Santiago jumps from 23:59:59 to 01:00:00 at this day boundary.
  await lastDate.fill('2027-09-04')
  await editor.getByRole('button', { name: 'Save', exact: true }).click()
  await expect.poll(() => model.writes.find(row => row.method === 'PUT')?.body).toMatchObject({ scope: 'series', start: '2026-10-29T09:00:00Z', expected_revision: 1 })
  expect(model.writes.find(row => row.method === 'PUT').body.rrule).toContain('UNTIL=20270905T035959Z')
  await expect(page.getByRole('dialog').getByRole('button', { name: 'Edit', exact: true })).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  // Move the original occurrence in a fresh workspace so its revision is explicit.
  model.events = [{ ...event, recurring: true }]; model.detail = { ...detail, recurring: true, rrule: 'FREQ=WEEKLY;BYDAY=TH' }
  await page.getByRole('button', { name: 'Refresh', exact: true }).click()
  const chip = page.getByRole('button', { name: /Prepare synthetic review/ })
  const target = page.locator('.month-cell').filter({ has: page.getByRole('button', { name: 'Monday, November 16, 2026', exact: true }) })
  await chip.dragTo(target)
  await page.getByRole('dialog').getByRole('button', { name: 'Move event', exact: true }).click()
  await expect.poll(() => model.writes.filter(row => row.method === 'PUT').at(-1)?.body).toMatchObject({ scope: 'occurrence', recurrence_key: event.recurrence_key, start: '2026-11-16T09:00:00.000Z', end: '2026-11-16T10:00:00.000Z', expected_revision: 1 })
})

test('time selection supports reverse ranges, cancellation, keyboard and midnight without duplicate drafts', async ({ page }) => {
  const model = await calendar(page, { events: [] })
  await start(page, { route: '/calendar?agent_id=7&date=2026-11-12&view=day&timezone=Europe%2FParis' })
  async function drag(from, to, cancel = false) {
    const first = page.getByRole('button', { name: `Create event · 2026-11-12 ${from}`, exact: true })
    const last = page.getByRole('button', { name: `Create event · 2026-11-12 ${to}`, exact: true })
    await first.scrollIntoViewIfNeeded()
    const a = await first.boundingBox(), b = await last.boundingBox()
    await page.mouse.move(a.x + a.width / 2, a.y + a.height / 2)
    await page.mouse.down(); await page.mouse.move(b.x + b.width / 2, b.y + b.height / 2, { steps: 6 })
    if (cancel) await page.keyboard.press('Escape')
    await page.mouse.up()
  }
  await drag('09:00', '11:00', true)
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page.getByRole('status').filter({ hasText: '09:00 – 11:00' })).toHaveCount(0)
  await drag('11:00', '09:00')
  let editor = page.getByRole('dialog')
  await expect(editor.getByLabel('Start time', { exact: true })).toHaveValue('09:00')
  await expect(editor.getByLabel('End time', { exact: true })).toHaveValue('11:00')
  await editor.getByRole('button', { name: 'Cancel', exact: true }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  const late = page.getByRole('button', { name: 'Create event · 2026-11-12 23:00', exact: true })
  await late.scrollIntoViewIfNeeded(); await late.focus(); await page.keyboard.press('Enter')
  editor = page.getByRole('dialog')
  await expect(editor.getByLabel('Start time', { exact: true })).toHaveValue('23:00')
  await expect(editor.getByLabel('End time', { exact: true })).toHaveValue('00:00')
  await expect(editor.getByLabel('End date (inclusive)', { exact: true })).toHaveValue('2026-11-13')
  await editor.getByLabel('Title', { exact: true }).fill('Synthetic midnight appointment')
  await editor.getByRole('button', { name: 'Save', exact: true }).click()
  await expect.poll(() => model.writes.filter(row => row.method === 'create')).toHaveLength(1)
  expect(model.writes.find(row => row.method === 'create').body).toMatchObject({ start: '2026-11-12T22:00:00.000Z', end: '2026-11-12T23:00:00.000Z' })
})

test('calendar settings save action activation and resolve conflicts using an explicit revision', async ({ page }) => {
  const model = await calendar(page, { feeds: [{ ...feed, source_kind: 'caldav', actions_enabled: false }] })
  const feedReads = []
  page.on('request', request => { if (new URL(request.url()).pathname === '/api/calendars') feedReads.push(request) })
  const resolutions = []
  await jsonRoute(page, '**/api/calendars/9/sync-runs?*', [{ id: 'synthetic-conflict-run', started_at: event.start, finished_at: event.end, state: 'conflict', stage: 'push', error_category: 'Synthetic conflict', progress: null }])
  await jsonRoute(page, '**/api/calendars/9/conflicts?*', [{ event_id: id, revision: 3, local_ical: 'Synthetic local revision', remote_ical: 'Synthetic remote revision', local_deleted: false, remote_deleted: false }])
  await page.route(`**/api/calendars/9/events/${id}/resolve`, route => { resolutions.push(route.request().postDataJSON()); return route.fulfill({ json: { event_id: id, revision: 4 } }) })
  await start(page)
  await page.getByRole('checkbox', { name: feed.label, exact: true }).hover()
  await page.getByRole('button', { name: `Calendar settings · ${feed.label}`, exact: true }).click()
  await page.getByRole('menuitem', { name: 'Calendar settings', exact: true }).click()
  const settings = page.getByRole('dialog')
  await settings.getByRole('switch', { name: 'Enable scheduled actions for this calendar', exact: true }).check()
  await settings.getByRole('textbox', { name: 'Label', exact: true }).fill('Renamed synthetic calendar')
  await settings.getByRole('button', { name: 'Save', exact: true }).click()
  await expect.poll(() => model.writes.find(row => row.method === 'settings')?.body).toMatchObject({ actions_enabled: true, label: 'Renamed synthetic calendar' })
  await expect(page.getByRole('checkbox', { name: 'Renamed synthetic calendar', exact: true })).toBeVisible()
  expect(feedReads).toHaveLength(1)
  await settings.getByRole('textbox', { name: 'Label', exact: true }).fill('Unsaved synthetic calendar label')
  await settings.getByRole('tab', { name: 'Synchronization', exact: true }).click()
  await expect(settings.getByRole('spinbutton', { name: 'Automatic synchronization interval (hours)', exact: true })).toHaveCount(0)
  await expect(settings.getByRole('button', { name: 'Save', exact: true })).toHaveCount(0)
  await settings.getByRole('tab', { name: 'Settings', exact: true }).click()
  await expect(settings.getByRole('textbox', { name: 'Label', exact: true })).toHaveValue('Unsaved synthetic calendar label')
  await settings.getByRole('tab', { name: 'Synchronization', exact: true }).click()
  for (const dark of [false, true]) {
    await page.evaluate(dark => window.testApp.dark(dark), dark)
    await page.screenshot({ path: test.info().outputPath(`calendar-sync-tab-${dark ? 'dark' : 'light'}.png`), fullPage: true, animations: 'disabled' })
  }
  await settings.getByRole('button', { name: 'Use remote version', exact: true }).click()
  await page.getByRole('dialog').last().getByRole('button', { name: 'Use remote version', exact: true }).click()
  await expect.poll(() => resolutions).toEqual([{ expected_revision: 3, choice: 'remote' }])
})

test('a personal calendar edits its own connection and preserves its saved secret', async ({ page }) => {
  const source = { ...personal, source_kind: 'caldav', is_default: false }
  const tool = { id: 8, label: 'Synthetic Calendar', code: 'example_calendar', has_calendar: true, can_edit: true, can_disable: true,
    connection_schema: { params: { login: { label: 'Account login', type: 'string' }, password: { label: 'Secret phrase', type: 'password' } } } }
  const connection = { id: source.connection_id, user_id: 1, service_id: tool.id, service_label: tool.label, service_code: tool.code,
    active: true, params: { login: 'owner' }, configured_params: ['password'] }
  await jsonRoute(page, '**/api/connections/service-options', [tool])
  await jsonRoute(page, '**/api/connections/overview?*', [])
  await jsonRoute(page, '**/api/mail/approvers', [])
  const writes = []
  let unavailable = true
  await page.route('**/api/connections/personal?*', route => {
    expect(new URL(route.request().url()).searchParams.get('managed')).toBe('false')
    return route.fulfill(unavailable
      ? { status: 503, json: { detail: 'Synthetic account failure' } }
      : { json: [{ ...connection, id: 46, params: { login: 'secondary' } }, connection] })
  })
  await page.route('**/api/connections/personal/45', route => {
    writes.push([route.request().method(), route.request().postDataJSON()])
    return route.fulfill({ status: 204 })
  })
  await mount(page, 'app/calendar/components/CalendarSettings.vue', {
    props: { feeds: [source], initialId: source.id, canEdit: true },
    user: { id: 1 }, privileges: ['CALENDAR_EDIT', 'CONNECTION_EDIT', 'CONNECTION_MANAGE_ALL'],
  })
  await page.getByRole('button', { name: 'Connection parameters', exact: true }).click()
  const dialog = page.getByRole('dialog').last()
  await expect(dialog.getByRole('alert')).toBeVisible()
  unavailable = false
  await dialog.getByRole('button', { name: 'Retry', exact: true }).click()
  const login = dialog.getByRole('textbox', { name: /Account login/ })
  await expect(login).toHaveValue('owner')
  await login.fill('updated')
  await dialog.getByRole('button', { name: 'Edit', exact: true }).click()
  await expect(page.getByRole('dialog')).toHaveCount(1)
  expect(writes).toEqual([['PATCH', { active: true, params: { login: 'updated' } }]])
})

for (const width of [390, 1440]) test(`synchronized agenda opens its exact connection dialog with retry and saving at ${width}px`, async ({ page }, testInfo) => {
  await page.setViewportSize({ width, height: 1000 })
  await calendar(page, { feeds: [{ ...feed, source_kind: 'caldav' }] })
  await jsonRoute(page, '**/api/calendars/9/conflicts?*', [])
  const connection = { id: 42, agent_id: 7, service_id: 8, active: true }
  const params = { url: 'https://selected.example.test/calendar' }
  const tool = { id: 8, code: 'synthetic_calendar', label: 'Synthetic Calendar', can_edit: true, can_disable: true, has_calendar: true,
    global_params: {}, connection_schema: { params: { url: { type: 'string', label: 'Calendar URL', required: false } } } }
  await jsonRoute(page, '**/api/connections/service-options', [tool])
  await jsonRoute(page, '**/api/mail/approvers', [])
  await page.route('**/api/connections/overview?*', route => route.fulfill({ json: [
    { ...connection, id: 99, agent_id: 8, params: { url: 'https://other.example.test/calendar' }, configured_params: [] },
    { ...connection, params, configured_params: [] },
  ] }))
  let fail = true
  await page.route('**/api/connections/42/params?*', route => {
    if (fail) { fail = false; return route.fulfill({ status: 503, json: { detail: 'Synthetic connection read failure' } }) }
    return route.fulfill({ json: { connection_id: 42, agent_id: 7, service_id: 8, params, configured_params: [] } })
  })
  const writes = []
  await page.route('**/api/connections/42', route => { writes.push(route.request().postDataJSON()); return route.fulfill({ json: connection }) })
  await page.route('**/api/connections/42/params/bulk', route => {
    Object.assign(params, route.request().postDataJSON().params)
    return route.fulfill({ json: [] })
  })
  await start(page, { privileges: ['CALENDAR_EDIT', 'CONNECTION_ACCESS', 'CONNECTION_EDIT'] })
  const agendaRoute = await page.evaluate(() => window.testApp.router.currentRoute.value.fullPath)
  if (width < 1024) await page.getByRole('button', { name: 'Show calendars', exact: true }).click()
  await page.getByRole('checkbox', { name: feed.label, exact: true }).hover()
  await page.getByRole('button', { name: `Calendar settings · ${feed.label}`, exact: true }).click()
  await page.getByRole('menuitem', { name: 'Calendar settings', exact: true }).click()
  const settings = page.getByRole('dialog').first()
  await settings.getByRole('tab', { name: 'Synchronization', exact: true }).click()
  await page.screenshot({ path: testInfo.outputPath('calendar-sync-tab.png'), fullPage: true, animations: 'disabled' })
  await settings.getByRole('button', { name: 'Connection parameters', exact: true }).click()
  let dialog = page.getByRole('dialog').last()
  await expect(dialog.getByRole('alert')).toBeVisible()
  await dialog.getByRole('button', { name: 'Retry', exact: true }).click()
  await expect(dialog.getByLabel('Calendar URL', { exact: true })).toHaveValue(params.url)
  await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.fullPath)).toBe(agendaRoute)
  await page.screenshot({ path: testInfo.outputPath('connection-over-agenda.png'), fullPage: true, animations: 'disabled' })
  await dialog.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(page.getByRole('dialog')).toHaveCount(1)
  expect(writes).toHaveLength(0)
  await settings.getByRole('button', { name: 'Connection parameters', exact: true }).click()
  dialog = page.getByRole('dialog').last()
  await dialog.getByLabel('Calendar URL', { exact: true }).fill('https://updated.example.test/calendar')
  await dialog.getByRole('button', { name: 'Edit', exact: true }).click()
  await expect(page.getByRole('dialog')).toHaveCount(1)
  await expect.poll(() => params.url).toBe('https://updated.example.test/calendar')
  await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.fullPath)).toBe(agendaRoute)
  expect(writes).toHaveLength(1)
})

test('a new synchronization cannot be replaced by an older history response', async ({ page }) => {
  await page.clock.install()
  let held, reads = 0
  const current = { id: 'synthetic-current-run', state: 'running', stage: 'read', started_at: event.start, finished_at: null, progress: null }
  await page.route('**/api/calendars/9/sync-runs?*', route => {
    if (++reads === 1) { held = route; return }
    return route.fulfill({ json: [current] })
  })
  await jsonRoute(page, '**/api/calendars/9/test', { calendar_id: 9, ok: true, sync_run_id: current.id, events_seen: 0, next_events: [] })
  await mount(page, 'app/calendar/components/CalendarSyncMonitor.vue', { props: { calendarId: 9 } })
  await expect.poll(() => Boolean(held)).toBe(true)
  await page.getByRole('button', { name: 'New synchronization', exact: true }).click()
  await expect(page.getByRole('status')).toContainText('In progress')
  await held.fulfill({ json: [{ ...current, id: 'synthetic-old-run', state: 'success' }] }).catch(() => {})
  await expect(page.getByRole('status')).toContainText('In progress')
  await expect(page.getByRole('button', { name: 'New synchronization', exact: true })).toBeDisabled()
  await setPageHidden(page, true)
  const beforeHiding = reads
  Object.assign(current, { state: 'success', stage: 'complete', finished_at: event.end, progress: syncProgress({ calendar_changed: true }) })
  await page.clock.fastForward(60_000)
  expect(reads).toBe(beforeHiding)
  await setPageHidden(page, false)
  await expect(page.getByRole('button', { name: /Completed/ })).toBeVisible()
  await expect(page.getByRole('button', { name: 'New synchronization', exact: true })).toBeEnabled()
  expect(await page.evaluate(() => window.testApp.events.filter(event => event.name === 'changed').length)).toBe(1)
})

for (const width of [390, 1440]) test(`synchronization monitoring follows the requested run, live counters and retained failures at ${width}px`, async ({ page }, testInfo) => {
  await page.setViewportSize({ width, height: 1000 })
  const stamp = new Date().toISOString()
  const progress = { steps: [], server_reached: false, network_phase: null, http_requests: 0, last_http_status: null, calendars: 0,
    downloaded: 0, download_total: null, applied: 0, apply_total: null, uploaded: 0, upload_total: null, upload_succeeded: 0,
    conflicts: 0, deleted: 0, bytes_received: 0, bytes_sent: 0, transfer_completed: 0, transfer_total: null }
  let run = null, reads = 0, starts = 0
  const history = []
  await page.route('**/api/calendars/9/sync-runs?*', route => {
    reads++
    const query = new URL(route.request().url()).searchParams
    expect(['1', '50']).toContain(query.get('limit'))
    if (query.has('run_id')) expect(query.get('run_id')).toBe(run.id)
    return route.fulfill({ json: query.has('run_id') ? history.filter(row => row.id === query.get('run_id')) : [...history].reverse() })
  })
  await page.route('**/api/calendars/9/test', route => {
    starts++
    run = { id: `00000000-0000-0000-0000-${String(starts).padStart(12, '0')}`, stage: 'queued', state: 'queued', error_category: null, http_status: null, started_at: stamp, finished_at: null, progress: structuredClone(progress) }
    history.push(run)
    return route.fulfill({ json: { calendar_id: 9, ok: true, events_seen: 0, next_events: [], sync_run_id: run.id } })
  })
  await mount(page, 'app/calendar/components/CalendarSyncMonitor.vue', { props: { calendarId: 9 } })
  await expect.poll(() => reads).toBeGreaterThan(0)
  await page.getByRole('button', { name: 'New synchronization', exact: true }).click()
  await expect(page.getByRole('status').filter({ hasText: 'Queued' })).toBeVisible()
  Object.assign(run, { state: 'running', stage: 'read' })
  Object.assign(run.progress, { server_reached: true, network_phase: 'download', http_requests: 3, last_http_status: 207,
    calendars: 1, downloaded: 2, download_total: 5, bytes_received: 4096,
    steps: [{ stage: 'connecting', started_at: stamp, finished_at: stamp }, { stage: 'read', started_at: stamp, finished_at: null }] })
  const downloaded = page.locator('.sync-history > .q-list > .q-expansion-item').first().getByRole('row', { name: /Resources downloaded/ })
  await expect(downloaded).toContainText('2/5')
  await expect(page.getByText('Preparing connection', { exact: true })).toBeVisible()
  await expect(page.getByText(/Server reached/)).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('sync-download.png'), fullPage: true })
  run.stage = 'push'
  Object.assign(run.progress, { downloaded: 5, applied: 5, apply_total: 5, uploaded: 1, upload_total: 3, upload_succeeded: 1 })
  await expect(page.getByRole('row', { name: /Upload operations processed/ })).toContainText('1/3')
  run.state = 'success'; run.stage = 'complete'; run.finished_at = stamp
  Object.assign(run.progress, { uploaded: 3, upload_succeeded: 3 })
  await expect(page.getByRole('button', { name: /Completed/ })).toBeVisible()
  expect(starts).toBe(1)
  await page.getByRole('button', { name: 'New synchronization', exact: true }).click()
  await expect(page.getByRole('status').filter({ hasText: 'Queued' })).toBeVisible()
  await expect(page.getByRole('button', { name: /Completed/ })).toBeVisible()
  Object.assign(run, { state: 'error', stage: 'read', error_category: 'ReadTimeout', http_status: 504, finished_at: stamp })
  Object.assign(run.progress, { server_reached: true, downloaded: 2, download_total: 5 })
  await expect(page.getByRole('alert')).toContainText('ReadTimeout')
  await expect(page.getByText('Preparing connection', { exact: true })).toHaveCount(0)
  await expect(downloaded).toContainText('2/5')
  await mount(page, 'app/calendar/components/CalendarSyncMonitor.vue', { props: { calendarId: 9 } })
  await expect(page.getByRole('alert')).toContainText('ReadTimeout')
  await page.locator('.sync-history > .q-list > .q-expansion-item').first().getByRole('button', { name: 'Technical details' }).click()
  await expect(page.getByRole('row', { name: /Data received/ })).toBeVisible()
  for (const dark of [false, true]) {
    await page.evaluate(dark => window.testApp.dark(dark), dark)
    await page.screenshot({ path: testInfo.outputPath(`sync-failure-${dark ? 'dark' : 'light'}.png`), fullPage: true })
  }
})

test('background refresh applies live Work, sync and content changes even when the event revision stays unchanged', async ({ page }) => {
  await page.clock.install()
  const model = await calendar(page)
  let state = 'done'
  await page.route('**/api/calendars/execution-states', route => {
    const body = route.request().postDataJSON()
    return route.fulfill({ json: body.occurrences.map(row => ({ ...row, total: 1, states: { [state]: 1 } })) })
  })
  await start(page)
  await expect(page.getByRole('button', { name: /Prepare synthetic review.*Completed 1/ })).toBeVisible()
  state = 'running'
  await page.clock.fastForward(30_000)
  await expect(page.getByRole('button', { name: /Prepare synthetic review.*Running 1/ })).toBeVisible()
  model.events = [{ ...event, summary: 'Synthetic provider update', sync_state: 'conflict' }]
  await page.clock.fastForward(30_000)
  const changed = page.getByRole('button', { name: /Synthetic provider update.*Running 1/ })
  await expect(changed).toBeVisible()
  await expect(changed.getByTitle('Synchronization conflict', { exact: true })).toBeVisible()
  model.events = []
  await page.clock.fastForward(30_000)
  await expect(changed).toHaveCount(0)
})

test('a stable calendar slows background reads and catches external changes on return', async ({ page }) => {
  await page.clock.install()
  const model = await calendar(page)
  await start(page)
  await expect(page.getByRole('button', { name: /Prepare synthetic review.*Completed 1/ })).toBeVisible()
  await page.clock.fastForward(30_000)
  await expect.poll(() => model.stateReads.length).toBe(2)
  const reads = model.queries.length
  await page.clock.fastForward(30_000)
  await page.clock.runFor(200)
  expect(model.queries.length - reads).toBe(0)
  await page.clock.fastForward(30_000)
  await expect.poll(() => model.stateReads.length).toBe(3)
  await setPageHidden(page, true)
  const beforeHiding = model.queries.length
  model.events = [{ ...event, summary: 'Updated elsewhere' }]
  await page.clock.fastForward(120_000)
  expect(model.queries.length).toBe(beforeHiding)
  await setPageHidden(page, false)
  await expect(page.getByRole('button', { name: /Updated elsewhere/ })).toBeVisible()
})

test('calendar history checks active work sooner than finished work', async ({ page }) => {
  await page.clock.install()
  const model = await calendar(page)
  await mount(page, 'app/calendar/components/CalendarEventWorkItems.vue', {
    props: { feed, detail, recurrenceKey: event.recurrence_key, canEdit: true },
  })
  const completed = page.getByText('Completed', { exact: true })
  await expect(completed).toBeVisible()
  model.executions = [{ ...execution, state: 'running' }]
  await page.clock.runFor(30_000)
  await expect(completed).toBeVisible()
  await page.clock.fastForward(30_000)
  await expect(page.getByText('Running', { exact: true })).toBeVisible()
  model.executions = [execution]
  await page.clock.fastForward(15_000)
  await expect(completed).toBeVisible()
})

test('a dense month loads badges for displayed appointments and opens all badge states in its day', async ({ page }) => {
  const events = Array.from({ length: 120 }, (_, n) => ({ ...event, event_id: `synthetic-dense-${n}`, summary: `Synthetic dense appointment ${n}` }))
  const model = await calendar(page, { events })
  await start(page)
  const appointments = page.getByRole('button', { name: /Synthetic dense appointment/ })
  await expect(appointments.first()).toBeVisible()
  const displayed = await appointments.count()
  expect(displayed).toBeLessThan(events.length)
  await expect.poll(() => model.stateReads.flatMap(batch => batch.occurrences).length).toBe(displayed)
  model.stateReads.length = 0
  await page.getByRole('group', { name: 'Calendar view', exact: true }).getByRole('button', { name: 'Day', exact: true }).click()
  await expect.poll(() => model.stateReads.flatMap(batch => batch.occurrences).length).toBe(events.length)
  await expect(page.getByRole('button', { name: /Synthetic dense appointment/ })).toHaveCount(events.length)
  expect(new Set(model.stateReads.flatMap(batch => batch.occurrences.map(row => row.event_id))).size).toBe(events.length)
})

test('a late response for a previous period cannot replace the current calendar; errors remain retryable', async ({ page }) => {
  await calendar(page)
  let held, fail = false
  await page.route('**/api/calendars/events?*', async route => {
    const url = new URL(route.request().url())
    if (url.searchParams.get('start').startsWith('2026-10-')) { held = route; return }
    if (fail) return route.fulfill({ status: 503, json: { detail: 'Synthetic period failure' } })
    return route.fulfill({ json: { items: [], complete: true, stale_calendar_ids: [], total: 0 } })
  })
  await start(page)
  await expect.poll(() => Boolean(held)).toBe(true)
  await page.getByRole('button', { name: 'Next period', exact: true }).click()
  await held.fulfill({ json: { items: [event], complete: true, stale_calendar_ids: [], total: 1 } }).catch(() => {})
  await expect(page.getByRole('heading', { name: 'December 2026', exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: /Prepare synthetic review/ })).toHaveCount(0)
  fail = true
  await page.getByRole('button', { name: 'Next period', exact: true }).click()
  await expect(page.getByRole('alert')).toContainText('Synthetic period failure')
  fail = false
  await page.getByRole('button', { name: 'Retry', exact: true }).click()
  await expect(page.getByRole('alert')).toHaveCount(0)
})

test('the personal default remains protected alongside calendars identified by their external Tool', async ({ page }) => {
  await calendar(page, { feeds: [{ ...feed, id: 10, label: 'Synthetic external calendar', source_kind: 'caldav',
    is_default: false, service_label: 'Synthetic calendar provider' }, { ...feed }] })
  await start(page)
  await expect(page.getByText('Synthetic calendar provider', { exact: true })).toBeVisible()
  const personalCheckbox = page.getByRole('checkbox', { name: feed.label, exact: true })
  await page.getByText(feed.label, { exact: true }).click()
  await expect(personalCheckbox).toBeChecked()
  await expect(page.getByRole('dialog').getByRole('textbox', { name: 'Label', exact: true })).toHaveValue(feed.label)
  await page.getByRole('dialog').getByRole('button', { name: 'Close', exact: true }).last().click()
  await personalCheckbox.uncheck()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page.getByRole('button', { name: /Prepare synthetic review/ })).toHaveCount(0)
  await personalCheckbox.focus()
  await page.keyboard.press('Space')
  await expect(personalCheckbox).toBeChecked()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page.getByRole('button', { name: /Prepare synthetic review/ })).toBeVisible()
  await page.getByRole('group', { name: 'Create event · Thursday, November 12, 2026', exact: true }).press('Enter')
  await expect(page.getByRole('dialog').getByRole('combobox', { name: 'Calendar', exact: true })).toHaveValue(feed.label)
  await page.getByRole('dialog').getByRole('button', { name: 'Cancel', exact: true }).click()
  await page.getByRole('button', { name: `Calendar settings: ${feed.label}`, exact: true }).press('Enter')
  await expect(page.getByRole('dialog').getByRole('textbox', { name: 'Label', exact: true })).toHaveValue(feed.label)
  await expect(page.getByRole('button', { name: 'Delete calendar', exact: true })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Create calendar', exact: true })).toHaveCount(0)
  await expect(page.getByRole('switch', { name: 'Enabled', exact: true })).toHaveCount(0)
  await expect(page.getByRole('tab', { name: 'Synchronization', exact: true })).toHaveCount(0)
  await expect(page.getByText('Last synchronized', { exact: false })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Request synchronization', exact: true })).toHaveCount(0)
})

test('ICS import waits for a writable destination and retries without losing the file', async ({ page }, testInfo) => {
  await calendar(page, { feeds: [feed, { ...feed, id: 11, writable: false, label: 'Locked' }] })
  const writes = []
  await page.route('**/api/calendars/9/import', route => {
    writes.push(route.request().postDataJSON())
    return writes.length === 1 ? route.fulfill({ status: 409, json: { detail: 'Existing UID' } }) : route.fulfill({ json: [{ sync_state: 'local' }] })
  })
  await start(page)
  const row = page.locator('.calendar-choice').filter({ hasText: feed.label })
  await row.hover()
  const file = { name: 'sample.ics', mimeType: 'text/calendar', buffer: Buffer.from(invitation.replace('END:VCALENDAR', 'BEGIN:VEVENT\r\nUID:second\r\nDTSTART:20261114T090000Z\r\nEND:VEVENT\r\nEND:VCALENDAR')) }
  await page.locator('[data-calendar-import]').setInputFiles(file)
  const submit = page.getByRole('button', { name: 'Import .ics file' })
  await expect(page.getByText(/This file contains multiple events/)).toBeVisible()
  await page.getByLabel('Choose a writable calendar').first().click()
  await expect(page.getByRole('option', { name: 'Locked' })).toHaveCount(0)
  await page.getByRole('option', { name: feed.label }).click()
  await page.screenshot({ path: testInfo.outputPath('calendar-import.png') })
  await submit.click()
  await expect(page.getByText('Existing UID')).toBeVisible()
  await submit.click()
  await expect(submit).toHaveCount(0)
  await row.getByText(feed.label, { exact: true }).click({ button: 'right' })
  const chooser = page.waitForEvent('filechooser')
  await page.getByRole('menuitem', { name: 'Import .ics file' }).click()
  await (await chooser).setFiles(file)
  await expect(page.getByText(/This file contains multiple events/)).toBeVisible()
  await expect(submit).toBeEnabled()
  await submit.click()
  await expect(submit).toHaveCount(0)
  expect(writes).toEqual(Array(3).fill(file.buffer.toString()))
})

test('ICS import on mobile respects revoked edit rights', async ({ page }, testInfo) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await calendar(page)
  await start(page)
  await expect(page.getByRole('button', { name: 'Show calendars', exact: true })).toBeVisible()
  await page.locator('[data-calendar-import]').setInputFiles({ name: 'appointment.ics', mimeType: 'text/calendar', buffer: Buffer.from('BEGIN:VCALENDAR\nEND:VCALENDAR') })
  await page.getByLabel('Choose a writable calendar').first().click()
  await page.getByRole('option', { name: feed.label }).click()
  const submit = page.getByRole('button', { name: 'Import .ics file' })
  await expect(submit).toBeEnabled()
  await page.screenshot({ path: testInfo.outputPath('mobile-import.png') })
  await setPrivileges(page, ['CALENDAR_ACCESS'])
  await expect(submit).toHaveCount(0)
  await page.getByRole('button', { name: 'Cancel', exact: true }).click()
  await expect(page.getByText('appointment.ics')).toHaveCount(0)
})

const invitation = [
  'BEGIN:VCALENDAR', 'VERSION:2.0', 'BEGIN:VEVENT', 'UID:invite@example.test',
  'DTSTART;TZID=Europe/Paris:20261112T143000', 'DTEND;TZID=Europe/Paris:20261112T153000',
  'SUMMARY:Planning session', 'LOCATION:Room A', 'DESCRIPTION:First line\\nSecond line',
  'END:VEVENT', 'END:VCALENDAR',
].join('\r\n')

async function dropInvitation(target, text = invitation) {
  return target.evaluate((element, text) => {
    const dataTransfer = new DataTransfer()
    dataTransfer.items.add(new File([text], 'meeting.ICS', { type: 'text/calendar' }))
    const send = type => !element.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer }))
    return [send('dragover'), send('drop')]
  }, text)
}

test('ICS drop anywhere opens an editable draft and saves only on confirmation', async ({ page }, testInfo) => {
  const model = await calendar(page)
  await start(page)
  await expect(page.getByRole('button', { name: /Prepare synthetic review/ }).first()).toBeVisible()
  expect(await dropInvitation(page.locator('.calendar-toolbar'))).toEqual([true, true])
  const editor = page.getByRole('dialog')
  await expect(editor.getByLabel('Title', { exact: true })).toHaveValue('Planning session')
  await expect(editor.getByLabel('Start date', { exact: true })).toHaveValue('2026-11-12')
  await expect(editor.getByLabel('Start time', { exact: true })).toHaveValue('14:30')
  await expect(editor.getByLabel('Location', { exact: true })).toHaveValue('Room A')
  await expect(editor.getByText(feed.label, { exact: true })).toBeVisible()
  await editor.getByLabel('Title', { exact: true }).click()
  await page.screenshot({ path: testInfo.outputPath('ics-draft.png') })
  expect(model.writes).toEqual([])
  await editor.getByLabel('Title', { exact: true }).fill('Edited session')
  await editor.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(editor).toHaveCount(0)
  expect(model.writes).toHaveLength(1)
  expect(model.writes[0].body).toMatchObject({ summary: 'Edited session', uid: 'invite@example.test', description: 'First line\nSecond line', location: 'Room A' })
  await expect(page.getByRole('button', { name: /Edited session/ }).first()).toBeVisible()
})

test('ICS drop targets the named calendar and respects read-only and revoked access', async ({ page }) => {
  const model = await calendar(page, { feeds: [
    feed, { ...feed, id: 11, label: 'Locked', writable: false, is_default: false },
    { ...feed, id: 12, label: 'Other calendar', is_default: false },
  ] })
  await start(page)
  const row = label => page.locator('.calendar-choice').filter({ hasText: label })
  await expect(row('Other calendar')).toBeVisible()
  await dropInvitation(row('Locked'))
  await expect(page.getByText('Choose a writable calendar').first()).toBeVisible()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await dropInvitation(row('Other calendar').getByText('Other calendar', { exact: true }))
  const editor = page.getByRole('dialog')
  await expect(editor.getByText('Other calendar', { exact: true })).toBeVisible()
  await editor.getByRole('button', { name: 'Cancel', exact: true }).click()
  await row(feed.label).getByRole('checkbox').click()
  await dropInvitation(page.locator('.month-cell').first())
  await expect(editor.getByText('Other calendar', { exact: true })).toBeVisible()
  await setPrivileges(page, ['CALENDAR_ACCESS'])
  await expect(editor).toHaveCount(0)
  await dropInvitation(page.locator('.calendar-board'))
  await expect(editor).toHaveCount(0)
  expect(model.writes).toEqual([])
})

test('ICS Desktop handoff opens New event after personal calendars load and allows choosing another destination', async ({ page }) => {
  const model = await calendar(page)
  const other = { ...personal, id: 13, label: 'Family', is_default: false }
  await jsonRoute(page, '**/api/calendars/personal', [personal, other])
  await page.route('**/api/calendars/13/events', route => {
    model.writes.push(route.request().postDataJSON())
    return route.fulfill({ json: { event_id: appointment.event_id, calendar_id: 13, sync_state: 'local' } })
  })
  await page.addInitScript(content => {
    const observer = new MutationObserver(() => {
      const input = document.querySelector('input[type=file][data-calendar-import]')
      if (!input) return
      observer.disconnect()
      const transfer = new DataTransfer()
      transfer.items.add(new File([content], 'Invite.ics', { type: 'text/calendar' }))
      input.files = transfer.files
      input.dispatchEvent(new Event('change', { bubbles: true }))
    })
    observer.observe(document, { subtree: true, childList: true })
  }, invitation)
  await start(page, { route: '/calendar' })
  const editor = page.getByRole('dialog')
  await expect(editor.getByLabel('Title', { exact: true })).toHaveValue('Planning session')
  await editor.getByText(personal.label, { exact: true }).click()
  await page.getByRole('option', { name: other.label, exact: true }).click()
  expect(model.writes).toEqual([])
  await editor.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(editor).toHaveCount(0)
  expect(model.writes).toHaveLength(1)
  expect(model.writes[0]).toMatchObject({ uid: 'invite@example.test', summary: 'Planning session', location: 'Room A' })
})

test('ICS file chooser recovers from malformed input and previews an all-day event', async ({ page }) => {
  const model = await calendar(page)
  await start(page)
  const row = page.locator('.calendar-choice').filter({ hasText: feed.label })
  await dropInvitation(row, 'Invalid calendar')
  await expect(page.getByText(/Could not read the event/)).toBeVisible()
  await page.getByRole('button', { name: 'Cancel', exact: true }).click()
  await row.getByText(feed.label, { exact: true }).click({ button: 'right' })
  const chooser = page.waitForEvent('filechooser')
  await page.getByRole('menuitem', { name: 'Import .ics file' }).click()
  const content = invitation.replace(/DTSTART[^\n]*\nDTEND[^\n]*/, 'DTSTART;VALUE=DATE:20261112\r\nDTEND;VALUE=DATE:20261115\r')
  await (await chooser).setFiles({ name: 'holiday.ics', mimeType: 'text/calendar', buffer: Buffer.from(content) })
  const editor = page.getByRole('dialog')
  await expect(editor.getByRole('checkbox', { name: 'All day', exact: true })).toBeChecked()
  await expect(editor.getByLabel('End date (inclusive)', { exact: true })).toHaveValue('2026-11-14')
  await editor.getByRole('button', { name: 'Cancel', exact: true }).click()
  expect(model.writes).toEqual([])
})
