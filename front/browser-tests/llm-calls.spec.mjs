import { test, expect, mount, jsonRoute, setPrivileges } from './fixtures.mjs'
import { call } from './data.mjs'

test('a context warning follows the physical call from live supervision to history', async ({ page }, testInfo) => {
  const warning = { estimated_input_tokens: 141200, context_length: 128000 }
  const running = { ...call, status: 'running', input_tokens: 0, output_tokens: 0, response_text: '' }
  let live = [running]
  let history = []
  await jsonRoute(page, '**/api/llm-providers/llms*', [])
  await page.route('**/api/llm-calls/running*', route => route.fulfill({ json: live }))
  await page.route('**/api/llm-calls/history*', route => route.fulfill({ json: {
    items: history, page: 1, page_size: 50, total: history.length,
    summary: { completed: history.filter(item => item.status === 'completed').length,
      errors: history.filter(item => item.status === 'failed').length,
      running: live.length, total_cost: 0, total_inference_cost: 0 },
  } }))
  await mount(page, 'app/index/pages/work.vue', {
    route: '/work?tab=llm', shell: true, privileges: ['LLM_CALL_ACCESS'], locale: 'fr',
  })
  const row = page.locator('.llm-call').filter({ hasText: call.id })
  const notice = row.getByRole('alert')
  const refresh = () => page.evaluate(() => window.testApp.emitSocket('llm_call.invalidate', { data: {} }))
  await expect(row).toBeVisible()
  await expect(notice).toHaveCount(0)
  live = [{ ...running, usage: { context_warning: warning } }]
  await refresh()
  await expect(notice).toContainText(/141\s*200.*128\s*000/)
  await row.screenshot({ path: testInfo.outputPath('live.png') })
  history = [{ ...call, usage: { ...call.usage, context_warning: warning } }]
  live = []
  await refresh()
  await expect(page.locator('.llm-history-card').getByRole('alert')).toBeVisible()
  await expect(row.locator('.llm-output-token-badge')).toContainText(String(call.output_tokens))
  await page.setViewportSize({ width: 390, height: 844 })
  await page.evaluate(() => window.testApp.dark(true))
  await row.screenshot({ path: testInfo.outputPath('history-mobile.png') })
  history = [{ ...running, id: 'refused', status: 'failed', error: 'context_length_exceeded',
    usage: { context_warning: { estimated_input_tokens: 6800, context_length: 4096 } } }, ...history]
  await refresh()
  const refused = page.locator('.llm-call').filter({ hasText: 'refused' })
  await expect(refused.getByRole('alert')).toContainText(/6\s*800.*4\s*096/)
  await expect(notice).toContainText(/141\s*200.*128\s*000/)
  await refused.screenshot({ path: testInfo.outputPath('failed.png') })
  await setPrivileges(page, [])
  await expect(notice).toHaveCount(0)
})

test('activity invalidations refresh totals from the journal and clear them on access loss', async ({ page }) => {
  let total = 1234
  const avatars = []
  await jsonRoute(page, '**/api/agents/selection*', [7, 8, 9].map(id => ({
    id, label: `Agent ${id}`, has_avatar: true,
  })))
  await page.route('**/api/agents/*/avatar?*', route => {
    avatars.push(Number(new URL(route.request().url()).pathname.split('/').at(-2)))
    return route.fulfill({ contentType: 'image/svg+xml', body: '<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>' })
  })
  await jsonRoute(page, '**/api/llm-providers/llms*', [])
  await jsonRoute(page, '**/api/llm-calls/running*', [])
  await page.route('**/api/llm-calls/history*', route => route.fulfill({ json: {
    items: [{ ...call, agent_id: total === 1234 ? 7 : 8 }], page: 1, page_size: 50, total: 1,
    summary: { completed: total, errors: 0, running: 0, total_cost: 0, total_inference_cost: 0 },
  } }))
  await mount(page, 'app/llm/components/LlmActivityPanel.vue', { privileges: ['LLM_CALL_ACCESS'] })
  await expect(page.getByText('1234', { exact: true })).toBeVisible()
  await expect(page.getByRole('img', { name: 'Agent 7' })).toBeVisible()
  expect(avatars).toEqual([7])
  total = 1235
  await page.evaluate(() => window.testApp.emitSocket('llm_call.invalidate', { data: {} }))
  await expect(page.getByText('1235', { exact: true })).toBeVisible()
  await expect(page.getByRole('img', { name: 'Agent 8' })).toBeVisible()
  expect(avatars).toEqual([7, 8])
  await setPrivileges(page, [])
  await expect(page.getByText('1235', { exact: true })).toHaveCount(0)
  await expect(page.getByRole('img', { name: 'Agent 8' })).toHaveCount(0)
})

test('work call invalidations coalesce, replay during a read and discard late results after a switch', async ({ page }, testInfo) => {
  await jsonRoute(page, '**/api/llm-providers/llms*', [])
  const pending = []
  let reads = 0
  await page.route('**/api/llm-calls?work_id=first*', route => {
    reads++
    if (reads === 1) return route.fulfill({ json: [] })
    pending.push(route)
  })
  await jsonRoute(page, '**/api/llm-calls?work_id=second*', [])
  const invalidate = () => page.evaluate(() => {
    for (let i = 0; i < 6; i++) window.testApp.emitSocket('llm_call.invalidate', { data: {} })
  })
  await mount(page, 'app/llm/components/LlmCalls.vue', {
    props: { workId: 'first' }, privileges: ['LLM_CALL_ACCESS'],
  })
  await expect.poll(() => reads).toBe(1)
  await invalidate()
  await expect.poll(() => pending.length).toBe(1)
  await invalidate()
  const first = { ...call, work_id: 'first' }
  const decision = { ...first, id: 'later', purpose: 'agent.dispatch', work_attempt_id: 'next-attempt',
    usage: { ...call.usage, context_warning: { estimated_input_tokens: 9900, context_length: 8192 } },
    correlation_ref: 'synthetic/selector', response_text: 'Newest decision' }
  const removed = { ...first, id: 'deleted-during-load', response_text: 'Archived response' }
  const rows = page.locator('.llm-call-work-detail')
  await page.evaluate(([created, deleted]) => {
    window.testApp.emitSocket('llm_call.create', { data: created })
    window.testApp.emitSocket('llm_call.delete', { data: { id: deleted } })
  }, [decision, removed.id])
  await expect(rows).toHaveCount(1)
  await pending.shift().fulfill({ json: [first, removed] })
  await expect.poll(() => pending.length).toBe(1)
  await expect(rows).toHaveCount(2)
  const updated = rows.filter({ hasText: 'Newest decision' })
  await expect(updated).toHaveCount(1)
  await expect(updated.getByRole('alert')).toContainText(/9,900.*8,192/)
  await updated.screenshot({ path: testInfo.outputPath('work-call.png') })
  await expect(page.getByText('Archived response', { exact: true })).toHaveCount(0)
  await page.evaluate(() => window.testApp.setProps({ workId: 'second' }))
  await expect(rows).toHaveCount(0)
  const late = page.waitForResponse('**/api/llm-calls?work_id=first*')
  await pending.shift().fulfill({ json: [{ ...call, work_id: 'first' }] })
  await (await late).finished()
  await expect(rows).toHaveCount(0)
  expect(reads).toBe(3)
})

test('the details of an expired LLM call show saved tools and durations', async ({ page }) => {
  await jsonRoute(page, '**/api/llm-providers/llms*', [])
  const expired = {
    ...call,
    prompt: '',
    system_prompt: '',
    raw_response: '',
    response_text: '',
    usage: { ...call.usage, trace_retention: 'expired' },
    tool_calls: [{
      id: 'saved-tool',
      name: 'file_read',
      status: 'completed',
      arguments: {},
      started_at: '2026-09-01T12:00:00Z',
      completed_at: '2026-09-01T12:00:02.350Z',
    }],
  }
  await mount(page, 'app/llm/components/LlmCall.vue', { props: {
    call: expired, workColor: { name: 'primary', hex: '#087FF5' },
  } })
  await page.getByRole('button', { name: 'Details', exact: true }).click()
  await expect(page.getByText('file_read', { exact: true })).toBeVisible()
  await expect(page.getByText('2.35s')).toBeVisible()
  await expect(page.getByText('Tool result pending the next LLM call.')).toHaveCount(0)
})

test('opening a retained call loads its own tool receipt and drops it on close and revocation', async ({ page }) => {
  await jsonRoute(page, '**/api/llm-providers/llms*', [])
  const operation = { id: 'saved-operation', type: 'function', name: 'work_run', status: 'completed', arguments: {} }
  const summary = { ...call, id: 'stored-call', conversation_round_id: 'stored-round',
    purpose: 'conversation.text', tool_calls: [operation], response_text: '' }
  const detail = { ...summary, tool_calls: [{ ...operation, arguments: { label: 'Synthetic ferry' },
    result: { action: 'CREATE_NEW', id: 'ferry-work' } }] }
  let reads = 0
  await page.route('**/api/llm-calls/stored-call', route => {
    reads++
    return route.fulfill({ json: reads === 1 ? detail : summary })
  })
  await mount(page, 'app/llm/components/LlmCall.vue', {
    props: { call: summary, workColor: { name: 'primary', hex: '#087FF5' } },
    privileges: ['LLM_CALL_ACCESS'],
  })
  const toggle = page.getByRole('button', { name: 'Details', exact: true })
  await expect(toggle).toBeVisible()
  expect(reads).toBe(0)
  await toggle.click()
  await expect(page.getByRole('cell', { name: 'Synthetic ferry' })).toBeVisible()
  await expect(page.getByRole('region', { name: 'Returned content' })).toContainText('ferry-work')
  await toggle.click()
  await expect(page.getByText('Synthetic ferry')).toHaveCount(0)
  await toggle.click()
  await expect.poll(() => reads).toBe(2)
  await expect(page.getByText('work_run', { exact: true })).toBeVisible()
  await expect(page.getByText('Synthetic ferry')).toHaveCount(0)
  await expect(page.getByText('Tool result pending the next LLM call.')).toHaveCount(0)
})

test('call origin shows the API token and preserves unnamed, historical and agent origins', async ({ page }) => {
  await jsonRoute(page, '**/api/llm-providers/llms*', [])
  const tokenCall = { ...call, purpose: null, api_token_label: 'External coding client', response_text: 'A preserved response' }
  await mount(page, 'app/llm/components/LlmCall.vue', { props: {
    call: tokenCall, workColor: { name: 'primary', hex: '#087FF5' },
  } })
  const title = page.locator('.agent-title')
  await expect(title).toContainText('API token: External coding client')
  await page.getByRole('button', { name: 'Details', exact: true }).click()
  await expect(page.getByRole('paragraph').filter({ hasText: /^A preserved response$/ })).toBeVisible()
  await page.evaluate(data => window.testApp.setProps({ call: { ...data, api_token_label: '' } }), tokenCall)
  await expect(title).toContainText('Unnamed API token')
  await page.evaluate(data => window.testApp.setProps({ call: { ...data, api_token_label: null } }), tokenCall)
  await expect(title).toContainText('Galaris internal service')
  await page.evaluate(data => window.testApp.setProps({ call: {
    ...data, api_token_label: null, agent_id: 7, agent_name: 'Alice Example', work_label: 'Review a document',
  } }), tokenCall)
  await expect(title).toContainText('Alice Example')
  await expect(title).toContainText('Review a document')
  await expect(title).not.toContainText('API token')
  await page.evaluate(data => window.testApp.setProps({ call: {
    ...data, agent_id: 7, agent_name: 'Alice Example', work_label: 'Review a document',
  } }), tokenCall)
  await expect(title).toContainText('Alice Example')
  await expect(page.getByText('API token: External coding client', { exact: true })).toBeVisible()
})

for (const component of ['LlmCall', 'LlmCallWorkDetail']) {
  test(`${component}: stopping a durable call keeps its trace and supports retry`, async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 })
    await jsonRoute(page, '**/api/llm-providers/llms*', [])
    const running = { ...call, status: 'running', inference_attempt_id: '00000000-0000-4000-8000-000000000001' }
    let requests = 0
    await page.route(`**/api/llm-calls/${call.id}/stop`, async route => {
      expect(route.request().method()).toBe('POST')
      requests += 1
      await route.fulfill({ status: requests === 1 ? 503 : 202, json: null })
    })
    await mount(page, `app/llm/components/${component}.vue`, { props: {
      call: running, deletable: true, workColor: { name: 'primary', hex: '#087FF5' },
    }, privileges: ['LLM_CALL_ACCESS', 'LLM_CALL_PURGE'] })
    const stop = page.getByRole('button', { name: 'Stop this LLM call', exact: true })
    await expect(stop).toHaveCount(0)
    await expect(page.getByRole('button', { name: 'Archive this LLM call' })).toHaveCount(0)
    await setPrivileges(page, ['LLM_CALL_CONTROL', 'LLM_CALL_PURGE'])
    await stop.focus()
    await page.keyboard.press('Enter')
    await page.getByRole('dialog').getByRole('button', { name: 'Cancel', exact: true }).click()
    await expect(page.getByRole('dialog')).toBeHidden()
    expect(requests).toBe(0)
    await stop.click()
    await page.getByRole('dialog').getByRole('button', { name: 'Stop this LLM call' }).click()
    await expect(page.getByRole('dialog')).toBeHidden()
    await expect(page.getByText('Could not request this LLM call to stop. Try again.')).toBeVisible()
    await stop.click()
    await page.getByRole('dialog').getByRole('button', { name: 'Stop this LLM call' }).click()
    await expect(page.getByRole('dialog')).toBeHidden()
    await expect(page.getByText('Stop requested. The call stays visible until the worker confirms it.')).toBeVisible()
    await expect(stop).toBeVisible()
    expect(requests).toBe(2)
    await page.evaluate(data => window.testApp.setProps({ call: { ...data, status: 'cancelled' } }), running)
    await expect(stop).toHaveCount(0)
    await expect(page.getByRole('button', { name: 'Archive this LLM call' })).toBeVisible()
    await page.evaluate(data => window.testApp.setProps({ call: { ...data, status: 'completed', inference_attempt_id: null } }), running)
    await expect(page.getByRole('button', { name: 'Archive this LLM call' })).toBeVisible()
  })
}

test('a call opens and reopens its work item through the shared resource detail', async ({ page }) => {
  const work = { id: 'synthetic-work', revision: 1, label: 'Synthetic call work', status: 'SUCCESS', paused: false,
    objective: 'Saved work objective', agent_id: null, data: {}, plan: null, dispatcher_result: null, execution_result: null, llm_calls: [] }
  await jsonRoute(page, '**/api/work/synthetic-work', work)
  await jsonRoute(page, '**/api/work/synthetic-work/children?summary=true', [])
  await jsonRoute(page, '**/api/work/activity', [])
  await jsonRoute(page, '**/api/llm-providers/llms*', [])
  await mount(page, 'app/llm/components/LlmCall.vue', { props: { call: { ...call, work_id: work.id, work_label: work.label }, workColor: { name: 'primary', hex: '#087FF5' } } })
  for (let opening = 0; opening < 2; opening++) {
    await page.locator('.work-uuid-link').click()
    await expect(page.getByRole('dialog')).toContainText(work.label)
    await page.getByRole('dialog').getByRole('button', { name: 'Close', exact: true }).click()
    await expect(page.getByRole('dialog')).toHaveCount(0)
  }
})
