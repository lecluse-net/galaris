import { test, expect, mount, jsonRoute, setPrivileges } from './fixtures.mjs'
import { agent, result, call } from './data.mjs'

const work = index => ({ id: `work-${index}`, label: `Work ${index}`, objective: `Objective ${index}`, status: 'SUCCESS', paused: false, agent_id: null, tree_parent_id: null, parent_id: null, directly_linked: true, topic_id: null, data: {}, execution_result: result, revision: 1, created_at: `2026-09-01T12:${String(index % 60).padStart(2, '0')}:00Z`, updated_at: null })

async function panel(page, items, total = items.length, activity = [], privileges = []) {
  const requests = []
  await page.route('**/api/work/activity', route => route.fulfill({ json: activity }))
  await jsonRoute(page, '**/api/chat/recipients?*', { agents: [], users: [] })
  await page.route('**/api/chat/rooms/room-a/work?*', route => {
    requests.push(new URL(route.request().url()).searchParams)
    return route.fulfill({ json: { items, total, page: 1, page_size: 10 } })
  })
  await mount(page, 'app/chat/components/AgentWorkItemsPanel.vue', {
    privileges,
    props: { roomId: 'room-a', fromMessageId: 'message-a', canRead: true },
    containerStyle: { height: '180px', display: 'flex', flexDirection: 'column' },
  })
  await expect(page.locator('.agent-work-row')).toHaveCount(items.length)
  return requests
}
const scrolling = page => page.locator('.agent-work_items-scroll .q-scrollarea__container')
const bottomGap = page => scrolling(page).evaluate(node => node.scrollHeight - node.clientHeight - node.scrollTop)

test('a paused Work shows its dispatch calls across a clarification, live updates and reopening', async ({ page }) => {
  const item = { ...work(1), status: 'PLAN', paused: true, execution_result: null, plan: null,
    data: { pause_reasons: ['clarify'] }, dispatch_result: { ...result, decision: {
      route: 'EXEC', effort: 'high', language: 'en', organization: 'clarify',
      clarification_questions: ['Which shelf?'],
    } } }
  const decision = { ...call, work_id: item.id, work_attempt_id: 'first-attempt',
    purpose: 'agent.dispatch', call_type: 'dispatch', correlation_ref: 'synthetic/selector/default',
    effective_model: 'shelf-classifier', provider_name: 'Synthetic decisions', prompt: 'Select a shelf',
    output_tokens: 0, response_text: JSON.stringify({ answers: { organization: { choice: 'clarify' } } }) }
  const calls = [decision]
  await jsonRoute(page, '**/api/work/work-1/full', item)
  await jsonRoute(page, '**/api/work/work-1', item)
  await jsonRoute(page, '**/api/work/work-1/children?summary=true', [])
  await jsonRoute(page, '**/api/work/work-1/budget', { work_id: item.id, limits: {}, usage: {}, exceeded: false })
  await jsonRoute(page, '**/api/llm-providers/llms*', [])
  await page.route('**/api/llm-calls?work_id=work-1*', route => route.fulfill({ json: calls }))
  await panel(page, [item], 1, [], ['WORK_ACCESS', 'LLM_CALL_ACCESS'])
  const open = async () => {
    await page.locator('.agent-work-row').getByRole('button', { name: 'Details', exact: true }).click()
    await page.getByRole('dialog').getByRole('tab', { name: /LLM calls/i }).click()
  }
  await open()
  const rows = page.getByRole('dialog').locator('.llm-call-work-detail')
  await expect(rows).toHaveCount(1)
  await expect(rows.first()).toContainText('shelf-classifier')
  await expect(rows.first()).toContainText('clarify')
  const second = { ...decision, id: 'second-call', work_attempt_id: 'second-attempt',
    started_at: '2026-09-01T12:05:00Z', response_text: JSON.stringify({ answers: { organization: { choice: 'direct' } } }) }
  calls.push(second)
  await page.evaluate(([first, next]) => {
    window.testApp.emitSocket('llm_call.update', { data: first })
    window.testApp.emitSocket('llm_call.create', { data: next })
    window.testApp.emitSocket('llm_call.update', { data: next })
    window.testApp.emitSocket('llm_call.create', { data: { ...first, id: 'foreign', work_id: 'other' } })
    window.testApp.emitSocket('llm_call.create', { data: { ...first, id: 'context', purpose: 'process.execute',
      process_run_id: 'unrelated', work_attempt_id: null } })
  }, calls)
  await expect(rows).toHaveCount(2)
  await expect(rows.first()).toContainText('clarify')
  await expect(rows.last()).toContainText('direct')
  await page.keyboard.press('Escape')
  await expect(rows).toHaveCount(0)
  await open()
  await expect(rows).toHaveCount(2)
  await rows.first().locator('.q-expansion-item__toggle-icon').click()
  await expect(rows.first()).toContainText('clarify')
  await rows.first().getByRole('tab', { name: 'Prompt', exact: true }).click()
  await expect(rows.first().getByText('Select a shelf', { exact: true })).toBeVisible()
  await rows.first().getByRole('tab', { name: 'Response', exact: true }).click()
  await expect(rows.first().getByRole('tabpanel').filter({ hasText: /"response".*clarify/ })).toBeVisible()
  await page.screenshot({ animations: 'disabled', path: test.info().outputPath('work-dispatch-history.png') })
})

test('a late message boundary preserves an open work detail but a room change closes it', async ({ page }) => {
  const item = { ...work(1), execution_result: result, plan: null, dispatcher_result: null, llm_calls: [] }
  await jsonRoute(page, '**/api/work/work-1', item)
  await jsonRoute(page, '**/api/work/work-1/children?summary=true', [])
  await jsonRoute(page, '**/api/work/work-1/budget', { work_id: item.id, limits: {}, usage: {}, exceeded: false })
  await jsonRoute(page, '**/api/chat/rooms/room-b/work?*', { items: [], total: 0, page: 1, page_size: 10 })
  await panel(page, [item])
  await page.locator('.agent-work-row').getByRole('button', { name: 'Details', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await expect(dialog).toContainText('Work 1')
  await page.clock.install()
  await page.evaluate(() => window.testApp.setProps({ fromMessageId: 'message-new-boundary' }))
  await page.clock.runFor(1000)
  await expect(dialog).toBeVisible()
  await expect(dialog).toContainText('Work 1')
  await page.evaluate(() => window.testApp.setProps({ roomId: 'room-b' }))
  await expect(dialog).toHaveCount(0)
})

for (const [action, label, initial, next] of [
  ['run', 'RUN', { status: 'CREATE' }, { status: 'EXEC' }],
  ...['CREATE', 'DISPATCH', 'PLAN', 'EXEC', 'SUCCESS', 'ERROR'].map(status =>
    ['retry', 'Retry', { status }, { status: 'EXEC' }]),
  ['retry', 'Retry', { status: 'SUCCESS', outcome: 'BLOCKED' }, { status: 'EXEC', outcome: 'EXEC' }],
  ['pause', 'Pause this work item and its delegated work items', { status: 'EXEC' }, { status: 'EXEC', paused: true, data: { pause_reasons: ['user'] } }],
  ['resume', 'Resume this work item and its delegated work items', { status: 'EXEC', paused: true, data: { pause_reasons: ['agent:7:00000000-0000-4000-8000-000000000001'] } }, { status: 'EXEC', paused: false, data: {} }],
]) test(`chat work menu executes ${action} from ${initial.status}${initial.outcome === 'BLOCKED' ? ' for an unmet objective' : ''} and reconciles the returned state`, async ({ page }, testInfo) => {
  const items = [{ ...work(1), ...initial }]
  const commands = []
  await jsonRoute(page, '**/api/work/recent?*', { items: [], total: 0 })
  await page.route(`**/api/work/work-1/${action}`, route => {
    commands.push({ method: route.request().method(), body: route.request().postDataJSON() })
    items[0] = { ...items[0], ...next, revision: 2 }
    return route.fulfill({ json: items[0] })
  })
  await panel(page, items, 1, [], ['WORK_EDIT'])
  const row = page.locator('.agent-work-row')
  const blocked = row.getByRole('img', { name: 'Completed · objective unmet' })
  if (initial.outcome === 'BLOCKED') await expect(blocked).toBeVisible()
  await row.click({ button: 'right' })
  await expect(page.getByRole('menuitem', { name: 'Copy reference', exact: true })).toBeVisible()
  await expect(page.getByRole('menuitem', { name: 'Delete work' })).toHaveCount(['ERROR', 'SUCCESS'].includes(initial.status) ? 1 : 0)
  if (action === 'retry') await page.screenshot({ path: testInfo.outputPath('work-actions.png') })
  await page.getByRole('menuitem', { name: label, exact: true }).click()
  await expect.poll(() => commands.length).toBe(1)
  expect(commands[0]).toEqual({ method: 'POST', body: action === 'retry' ? { expected_revision: 1 } : null })
  await row.click({ button: 'right' })
  await expect(page.getByRole('menuitem', { name: 'Copy reference', exact: true })).toBeVisible()
  await expect(page.getByRole('menuitem', { name: 'Delete work' })).toHaveCount(0)
  await expect(page.getByRole('menuitem', { name: label, exact: true })).toHaveCount(action === 'retry' ? 1 : 0)
  if (next.paused) await expect(page.getByRole('menuitem', { name: 'Retry', exact: true })).toHaveCount(0)
  if (initial.outcome === 'BLOCKED') await expect(blocked).toHaveCount(0)
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await setPrivileges(page, [])
  await expect(page.getByRole('menuitem', { name: /^(RUN|Retry|Pause this work item and its delegated work items|Resume this work item and its delegated work items|Permanently stop the work item and unblock related workflows|Delete work)$/ })).toHaveCount(0)
})

test('retrying a successful work opens its new attempt and keeps the original row', async ({ page }) => {
  const next = { ...work(2), status: 'CREATE', execution_result: null, data: { retry_of: 'work-1' } }
  await jsonRoute(page, '**/api/work/work-1/retry', next)
  await jsonRoute(page, '**/api/work/work-2/full', next)
  await jsonRoute(page, '**/api/work/work-2', next)
  await jsonRoute(page, '**/api/work/work-2/children*', [])
  await jsonRoute(page, '**/api/work/work-2/budget', { enabled: false, scope: 'work_tree' })
  await jsonRoute(page, '**/api/work/recent?*', { items: [], total: 0 })
  await panel(page, [work(1)], 1, [], ['WORK_EDIT'])
  const row = page.locator('.agent-work-row')
  await row.click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Retry', exact: true }).click()
  await expect(page.getByRole('dialog')).toContainText('Work 2')
  await expect(row).toContainText('Work 1')
})

test('chat retry remains available after failure and cannot be submitted twice while pending', async ({ page }) => {
  let finish
  let calls = 0
  await page.route('**/api/work/work-1/retry', async route => {
    calls++
    await new Promise(resolve => { finish = resolve })
    await route.fulfill({ status: 409, json: { detail: 'Synthetic revision conflict' } })
  })
  await panel(page, [{ ...work(1), status: 'ERROR' }], 1, [], ['WORK_EDIT'])
  const row = page.locator('.agent-work-row')
  await row.click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Retry', exact: true }).click()
  await expect.poll(() => calls).toBe(1)
  await row.click({ button: 'right' })
  await expect(page.getByRole('menuitem', { name: 'Retry', exact: true })).toHaveAttribute('aria-disabled', 'true')
  finish()
  await expect(page.locator('.q-notification').filter({ hasText: 'Synthetic revision conflict' })).toBeVisible()
  await expect(page.getByRole('menuitem', { name: 'Retry', exact: true })).not.toHaveAttribute('aria-disabled', 'true')
  expect(calls).toBe(1)
})

test('work details explain a rejected retry and apply the next accepted revision', async ({ page }, testInfo) => {
  let item = { ...work(1), status: 'ERROR', execution_result: null }
  const attempts = []
  await page.route('**/api/work/work-1/full', route => route.fulfill({ json: item }))
  await page.route('**/api/work/work-1', route => route.fulfill({ json: item }))
  await jsonRoute(page, '**/api/work/work-1/children*', [])
  await jsonRoute(page, '**/api/work/work-1/budget', { enabled: false, scope: 'work_tree' })
  await jsonRoute(page, '**/api/work/activity', [])
  await jsonRoute(page, '**/api/work/recent?*', { items: [], total: 0 })
  await page.route('**/api/work/work-1/retry', route => {
    attempts.push(route.request().postDataJSON())
    if (attempts.length === 1) return route.fulfill({ status: 409, json: { detail: 'La révision du travail a changé.' } })
    item = { ...item, revision: 2, status: 'DISPATCH' }
    return route.fulfill({ json: item })
  })
  await mount(page, 'app/work/components/WorkDetail.vue', {
    props: { workId: item.id }, privileges: ['WORK_EDIT'], shell: true, locale: 'fr',
  })
  const retry = page.getByRole('button', { name: 'Réessayer', exact: true })
  await retry.press('Enter')
  const warning = page.locator('.q-notification').filter({ hasText: 'La révision du travail a changé.' })
  await expect(warning).toBeVisible()
  await expect(warning).toContainText('HTTP 409')
  await expect(retry).toBeEnabled()
  await page.screenshot({ animations: 'disabled', path: testInfo.outputPath('work-retry.png') })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.evaluate(() => window.testApp.dark(true))
  await page.screenshot({ animations: 'disabled', path: testInfo.outputPath('work-retry-mobile.png') })
  await retry.press('Enter')
  await expect(retry).toBeEnabled()
  await expect(page.getByRole('button', { name: 'Pause', exact: true })).toBeVisible()
  expect(attempts).toEqual([{ expected_revision: 1 }, { expected_revision: 1 }])
})

test('completed work expansion is local to the row and does not open work details', async ({ page }) => {
  await panel(page, [work(1), work(2)])
  const toggles = page.locator('.agent-work-expansion-toggle')
  await expect(toggles.nth(0)).toHaveAttribute('aria-expanded', 'false')
  await expect(toggles.nth(1)).toHaveAttribute('aria-expanded', 'false')
  await toggles.nth(0).click()
  await expect(toggles.nth(0)).toHaveAttribute('aria-expanded', 'true')
  await expect(toggles.nth(1)).toHaveAttribute('aria-expanded', 'false')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  const first = page.locator('.agent-work-row').nth(0)
  await first.click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Collapse work', exact: true }).click()
  await expect(toggles.nth(0)).toHaveAttribute('aria-expanded', 'false')
  await first.click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Expand work', exact: true }).click()
  await expect(toggles.nth(0)).toHaveAttribute('aria-expanded', 'true')
  await expect(toggles.nth(1)).toHaveAttribute('aria-expanded', 'false')
  await expect(page.getByRole('dialog')).toHaveCount(0)
})

test('agent work loads without messages, refreshes and follows the selected conversation', async ({ page }) => {
  const items = [{ ...work(1), status: 'EXEC', directly_linked: false }]
  const requests = await panel(page, items)
  await page.evaluate(() => window.testApp.setProps({ fromMessageId: null }))
  await expect.poll(() => requests.at(-1)?.has('from_message_id')).toBe(false)
  await expect(page.getByText('Work 1', { exact: true })).toBeVisible()
  items.splice(0)
  await page.evaluate(() => window.testApp.emitSocket('work.update', { data: { id: 'work-1', status: 'SUCCESS' } }))
  await expect(page.locator('.agent-work-row')).toHaveCount(0)
  // Loading an earlier exchange brings its completed Work back into the tree.
  items.push(work(1))
  await page.evaluate(() => window.testApp.setProps({ fromMessageId: 'earlier-message' }))
  await expect(page.getByText('Work 1', { exact: true })).toBeVisible()
  expect(requests.at(-1)?.get('from_message_id')).toBe('earlier-message')
  await jsonRoute(page, '**/api/chat/rooms/room-b/work?*', { items: [work(2)], total: 1, page: 1, page_size: 10 })
  await page.evaluate(() => window.testApp.setProps({ roomId: 'room-b' }))
  await expect(page.getByText('Work 2', { exact: true })).toBeVisible()
  await expect(page.getByText('Work 1', { exact: true })).toHaveCount(0)
})

const activityFor = (work, streams = true) => ({
  work_id: work.id, revision: work.revision, run_id: 'run', streams_ai_messages: streams,
  operational: { operational_state: 'RUNNING', resume_phase: 'EXEC', waits: [] },
  pause_pending: false, attempt_number: 1, live: null,
})

test('Work previews display complete messages without streaming, including after reconnect', async ({ page }) => {
  const item = { ...work(1), status: 'EXEC', execution_result: undefined,
    data: {} }
  const snapshot = activityFor(item)
  // HTTP checkpoints include nulls; live events omit them (exclude_none=True).
  snapshot.live = { run_id: 'run', sequence: 3, result: { ...result, messages: [
    { type: 'tool', tool_name: 'search', content: 'Ready' },
    { type: 'text', stream_id: 'text', tool_name: null, stream_complete: false, content: 'Hello' },
  ] } }
  const activities = [snapshot]
  await panel(page, [item], 1, activities)
  await expect(page.locator('.agent-work-operations')).toContainText('search')
  const event = { work_id: item.id, run_id: 'run', sequence: 4, kind: 'message', message: { type: 'text', stream_id: 'text', stream_complete: false, content: ' world' } }
  await page.evaluate(async data => {
    await window.testApp.emitSocket('agent_run.event', { data })
    await window.testApp.emitSocket('agent_run.event', { data })
  }, event)
  await expect(page.locator('.compact-operation--stream-tail')).toHaveCount(0)
  await page.evaluate(data => window.testApp.emitSocket('agent_run.event', { data }),
    { ...event, sequence: 5, message: { ...event.message, content: '!', stream_complete: true } })
  await expect(page.locator('.compact-operation--stream-tail')).toHaveCount(1)
  await expect(page.locator('.compact-operation--stream-tail')).toContainText('Hello world!')
  snapshot.live = { run_id: 'run', sequence: 6, result: { ...result, messages: [{ type: 'text', stream_id: 'text', tool_name: null, stream_complete: false, content: 'Recovered progress' }] } }
  await jsonRoute(page, '**/api/auth/me', { ...agent.user, language: 'en', privileges: [] })
  await page.evaluate(() => window.testApp.emitSocket('connect'))
  await expect(page.locator('.compact-operation--stream-tail')).toHaveCount(0)
  await page.evaluate(data => window.testApp.emitSocket('agent_run.event', { data }),
    { ...event, sequence: 7, message: { ...event.message, content: ', continued', stream_complete: true } })
  await expect(page.locator('.compact-operation--stream-tail')).toHaveCount(1)
  await expect(page.locator('.compact-operation--stream-tail')).toContainText('Recovered progress, continued')
  // Resume the same run with a new attempt and a sequence lower than the old one.
  snapshot.latest_attempt = { id: 'attempt-2', attempt_number: 2, phase: 'EXEC', status: 'CLAIMED' }
  snapshot.live = { run_id: 'run', attempt_id: 'attempt-2', sequence: 1,
    result: { ...result, messages: [{ type: 'text', content: 'Resumed progress', stream_id: 'resumed', stream_complete: true }] } }
  await page.evaluate(() => window.testApp.emitSocket('connect'))
  await expect(page.locator('.agent-work-operations')).toContainText('Resumed progress')
  await page.evaluate(data => window.testApp.emitSocket('agent_run.event', { data }),
    { work_id: item.id, run_id: 'run', attempt_id: 'attempt-1', sequence: 999, kind: 'message', message: { type: 'text', content: 'Obsolete attempt' } })
  await expect(page.locator('.agent-work-operations')).not.toContainText('Obsolete attempt')
})

test('custom Harness uses only correlated calls and replaces updates and deleted calls', async ({ page }) => {
  const item = { ...work(1), status: 'EXEC', execution_result: undefined,
    data: { _agent_run_identity: { request_run_id: 'run' } } }
  const calls = [{ ...call, work_id: item.id, agent_run_id: 'run', response_text: 'First response' },
    { ...call, id: 'foreign', work_id: item.id, agent_run_id: 'previous', response_text: 'Private previous run' }]
  await page.route('**/api/llm-calls?*', route => route.fulfill({ json: calls }))
  await panel(page, [item], 1, [activityFor(item, false)], ['LLM_CALL_ACCESS'])
  const operations = page.locator('.agent-work-operations')
  await expect(operations).toContainText('First response')
  await expect(operations).not.toContainText('Private previous run')
  await page.evaluate(data => window.testApp.emitSocket('agent_run.event', { data }),
    { work_id: item.id, run_id: 'run', sequence: 1, kind: 'message', message: { type: 'text', content: 'Native text must stay separate' } })
  await expect(operations).not.toContainText('Native text')
  calls[0].response_text = 'Reconciled response'
  await page.evaluate(() => window.testApp.emitSocket('llm_call.invalidate', { data: {} }))
  await expect(operations).toContainText('Reconciled response')
  await expect(operations).not.toContainText('Private previous run')
  calls[0].response_text = 'Updated response'
  await page.evaluate(data => window.testApp.emitSocket('llm_call.update', { data }), calls[0])
  await expect(operations).toContainText('Updated response')
  await expect(operations).not.toContainText('First response')
  calls[0] = { ...calls[0], status: 'running', completed_at: null, response_text: 'Unfinished response' }
  await page.evaluate(data => window.testApp.emitSocket('llm_call.update', { data }), calls[0])
  await expect(page.locator('.agent-work-row')).not.toContainText('Updated response')
  await expect(page.locator('.agent-work-row')).not.toContainText('Unfinished response')
  calls.splice(0, 1)
  await page.evaluate(() => window.testApp.emitSocket('llm_call.delete', { data: { id: 'call-1', work_id: 'work-1' } }))
  await expect(page.getByText('Updated response', { exact: true })).toHaveCount(0)
})

test('waiting work explains its dependency without duplicating delegated work items', async ({ page }) => {
  const item = { ...work(1), status: 'EXEC', execution_result: { ...result, messages: [{ type: 'tool', tool_name: 'search', content: 'Ready' }] } }
  const child = { ...work(2), label: 'Prepare the report', objective: 'Compile the quarterly figures', status: 'EXEC', tree_parent_id: item.id, data: { delegated: true } }
  const snapshot = activityFor(item)
  snapshot.operational = { operational_state: 'WAITING', resume_phase: 'EXEC', waits: [
    { kind: 'HUMAN_REPLY', peer_display: 'Alice', question: 'Which period?' },
    { kind: 'DELEGATED_WORK', coordination_work_id: child.id, question: child.objective },
  ] }
  await panel(page, [item, child], 2, [snapshot, activityFor(child)])
  await expect(page.getByRole('status').filter({ hasText: 'Which period?' })).toBeVisible()
  await expect(page.getByText(child.label, { exact: true })).toHaveCount(1)
  const parent = page.locator('.agent-work-row').filter({ hasText: item.label })
  await expect(parent).not.toContainText(/Delegation running|Compile the quarterly figures/)
  await expect(parent.locator('.compact-operation-spinner')).toHaveCount(0)
})

test('work details list delegated work items alongside planned steps', async ({ page }) => {
  const planned = { ...work(2), parent_id: 'work-1', label: 'Check the data', data: { plan_step: 0 } }
  const delegated = { ...work(3), parent_id: 'work-1', label: 'Review the sources', data: { delegated: true } }
  const parent = { ...work(1), plan: { cursor: 1, steps: [{ label: planned.label }, { label: 'Draft the report' }] } }
  for (const [item, children] of [[parent, [planned, delegated]], [delegated, []]]) {
    await jsonRoute(page, `**/api/work/${item.id}`, item)
    await jsonRoute(page, `**/api/work/${item.id}/children?summary=true`, children)
    await jsonRoute(page, `**/api/work/${item.id}/budget`, { enabled: false, scope: 'work_tree' })
  }
  await panel(page, [parent])
  await page.getByRole('button', { name: 'Details', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByText('Delegated work items', { exact: false })).toBeVisible()
  await expect(dialog.getByText(planned.label, { exact: true }).filter({ visible: true })).toBeVisible()
  await expect(dialog.getByText('Draft the report', { exact: true }).filter({ visible: true })).toBeVisible()
  await dialog.getByText(delegated.label, { exact: true }).click()
  await expect(dialog.getByText('Parent work', { exact: false })).toBeVisible()
  await expect(dialog.getByText(delegated.objective, { exact: true })).toBeVisible()
})

test('work details keep delegated work items through resume and slow relation refreshes', async ({ page }) => {
  await page.clock.install()
  await page.clock.pauseAt(new Date())
  let parent = { ...work(1), status: 'EXEC', paused: true, data: { pause_reasons: ['user'] } }
  const child = { ...work(2), parent_id: parent.id, label: 'Review the sources', status: 'EXEC' }
  let finishFirstRead
  const firstRead = new Promise(resolve => { finishFirstRead = resolve })
  let childReads = 0
  let childrenUnavailable = false
  await page.route('**/api/work/work-1/children*', async route => {
    childReads++
    if (childReads === 1) await firstRead
    await route.fulfill(childrenUnavailable ? { status: 503, json: { detail: 'Temporarily unavailable' } } : { json: [child] })
  })
  await page.route('**/api/work/work-1', route => route.fulfill({ json: parent }))
  await page.route('**/api/work/work-1/full', route => route.fulfill({ json: parent }))
  await page.route('**/api/work/work-1/resume', route => {
    parent = { ...parent, paused: false, revision: 2, data: {} }
    return route.fulfill({ json: parent })
  })
  await jsonRoute(page, '**/api/work/work-1/budget', { enabled: false, scope: 'work_tree' })
  await jsonRoute(page, '**/api/work/activity', [])
  await jsonRoute(page, '**/api/work/recent?*', { items: [], total: 0 })
  await mount(page, 'app/work/components/WorkDetail.vue', { props: { workId: parent.id }, privileges: ['WORK_EDIT'] })
  try {
    await expect.poll(() => childReads).toBe(1)
    await page.getByRole('button', { name: 'Resume', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Pause', exact: true })).toBeVisible()
    await page.clock.fastForward(6_000)
    expect(childReads).toBe(1)
  } finally {
    finishFirstRead()
  }
  await expect(page.getByText(child.label, { exact: true })).toBeVisible()

  childrenUnavailable = true
  await page.clock.fastForward(6_000)
  await expect(page.getByRole('alert').filter({ hasText: 'Delegated work items could not be loaded' })).toBeVisible()
  await expect(page.getByText(child.label, { exact: true })).toBeVisible()
  childrenUnavailable = false
  await page.getByRole('alert').filter({ hasText: 'Delegated work items could not be loaded' }).getByRole('button', { name: 'Retry', exact: true }).click()
  await expect(page.getByRole('alert').filter({ hasText: 'Delegated work items could not be loaded' })).toHaveCount(0)
  await expect(page.getByText(child.label, { exact: true })).toBeVisible()
})

test('work details restore activity and expose the admitted demand and recorded delivery receipt', async ({ page }) => {
  await page.clock.install()
  await page.clock.pauseAt(new Date())
  const snapshotReads = []
  page.on('request', request => {
    if (/\/api\/work\/work-1(?:\/full)?$/.test(new URL(request.url()).pathname)) snapshotReads.push(request.url())
  })
  const item = { ...work(1), status: 'EXEC', data: { _agent_run_identity: { request_run_id: 'run' } },
    execution_result: undefined, effort: 'standard', ai: true, cost: 0, messages: [] }
  const snapshot = { ...activityFor(item), phase: 'EXEC', pause_pending: true,
    operational: { operational_state: 'PAUSED', resume_phase: 'EXEC', waits: [] },
    mail_profile_routing: 'fallback',
    original_demand: 'The original report request',
    amended_tool_history: [{ attempt_id: 'previous-attempt', message: {
      type: 'tool', tool_name: 'file_create', content: '', success: true,
      tool_result: { uri: 'document://existing-report' },
    } }],
    resources: [{ type: 'delivery_receipt', reference: 'receipt://report-1', label: 'Delivered report', state: 'active', producer_work_id: item.id }],
    live: { run_id: 'run', sequence: 2, result: { ...result, success: false, messages: [{ type: 'text', content: 'Recovered detail activity', stream_id: 'text', stream_complete: true }] } } }
  await jsonRoute(page, '**/api/work/work-1/full', item)
  await jsonRoute(page, '**/api/work/work-1', item)
  await jsonRoute(page, '**/api/work/work-1/children?summary=true', [])
  await jsonRoute(page, '**/api/work/activity', [snapshot])
  await jsonRoute(page, '**/api/work/work-1/budget', {
    enabled: false, scope: 'work_tree', provider_hard_cap: false,
    recorded_tokens: 123, recorded_cost: 0.25, active_phases: 0,
    reserved_tokens: 0, reserved_cost: 0,
    remaining_tokens: null, remaining_cost: null, remaining_seconds: null,
  })
  await jsonRoute(page, '**/api/topics?*', [])
  await mount(page, 'app/work/components/WorkDetail.vue', { props: { workId: item.id } })
  await expect(page.getByText(item.label, { exact: true })).toBeVisible()
  await page.clock.fastForward(300)
  await expect(page.getByRole('alert').filter({ hasText: 'Fallback profile used for incoming mail' })).toBeVisible()
  await expect(page.getByRole('paragraph').filter({ hasText: 'Recovered detail activity' })).toBeVisible()
  const previousTool = page.getByRole('button', { name: /^file_create\b/ })
  await previousTool.focus()
  await previousTool.press('Enter')
  await expect(page.getByText('document://existing-report', { exact: false })).toBeVisible()
  expect(snapshotReads).toHaveLength(1)
  await expect(page.getByText('Failure', { exact: true })).toHaveCount(0)
  await page.getByRole('tab', { name: 'Details', exact: true }).click()
  await page.clock.runFor(300)
  await expect(page.getByRole('status').filter({ hasText: 'Pause requested' })).toBeVisible()
  await expect(page.getByRole('region', { name: 'Usage and budgets', exact: true })).toContainText('123 tokens · $0.2500')
  await page.locator('summary').filter({ hasText: 'Request and deliveries' }).click()
  await expect(page.getByText('Original request : The original report request', { exact: true })).toBeVisible()
  await expect(page.getByText('receipt://report-1', { exact: true })).toBeVisible()
  await page.setViewportSize({ width: 390, height: 844 })
  await page.evaluate(() => window.testApp.dark(true))
  await expect(page.getByRole('alert').filter({ hasText: 'Fallback profile used for incoming mail' })).toBeVisible()
})

test('work panel starts at the latest work and preserves the reading position on updates', async ({ page }) => {
  const items = Array.from({ length: 10 }, (_, index) => work(index))
  const requests = await panel(page, items)
  expect(requests[0].get('page_size')).toBe('10')
  await expect.poll(() => bottomGap(page)).toBeLessThan(3)
  await scrolling(page).hover()
  await page.mouse.wheel(0, -180)
  await expect.poll(() => bottomGap(page)).toBeGreaterThan(100)
  const before = await scrolling(page).evaluate(node => node.scrollTop)
  items[0] = { ...items[0], label: 'Updated work', revision: 2 }
  await page.evaluate(item => window.testApp.emitSocket('work.update', { data: item }), items[0])
  await expect.poll(() => requests.length).toBeGreaterThan(1)
  await expect.poll(() => scrolling(page).evaluate((node, position) => Math.abs(node.scrollTop - position), before)).toBeLessThan(3)
  const toolbar = page.locator('.agent-work_items-toolbar')
  await expect(toolbar).toBeInViewport()
  await page.locator('.scroll-to-bottom-button').click()
  await expect.poll(() => bottomGap(page)).toBeLessThan(3)
})

test('suspended work operations stop animation and preserve tool names and streamed tail', async ({ page }) => {
  const executionResult = { ...result, messages: [{ type: 'tool', tool_name: 'search_docs', content: 'Result' }, { type: 'text', content: `Old text ${'word '.repeat(100)}Current tail` }] }
  await mount(page, 'app/chat/components/CompactWorkOperations.vue', { props: { executionResult, status: 'EXEC', paused: false } })
  await expect(page.locator('.compact-operation-spinner')).toHaveCount(1)
  await expect(page.locator('.compact-operation--tool')).toContainText('search_docs')
  await expect(page.locator('.compact-operation--stream-tail')).toContainText('Current tail')
  await expect(page.locator('.compact-operation--stream-tail')).not.toContainText('Old text')
  await page.evaluate(() => window.testApp.setProps({ paused: true }))
  await expect(page.locator('.compact-operation-spinner')).toHaveCount(0)
})
