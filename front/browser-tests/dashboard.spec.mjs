import { test, expect, mount, jsonRoute, setPrivileges } from './fixtures.mjs'

const totals = cost => ({ work_items: 0, successful_work_items: 0, work_errors: 0, llm_calls: 0,
  llm_errors: 0, incidents: 0, tokens: 0, cost, inference_cost: cost,
  average_llm_duration: 0, work_success_rate: 0, llm_success_rate: 0 })

const activityComponent = 'app/index/components/DashboardLiveActivity.vue'
const activityPrivileges = ['WORK_ACCESS', 'LLM_CALL_ACCESS']
const avatar = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR4nGP8/x8AAwMCAHwG0LwAAAAASUVORK5CYII=', 'base64')

const activeWork = (id, agent = id) => ({
  id: `work-${id}`, label: `Synthetic work ${id}`, agent_id: agent, status: 'EXEC', paused: false,
  objective: '<p>Synthetic activity</p>', created_at: '2026-11-01T12:00:00Z', updated_at: '2026-11-01T12:00:00Z',
})

async function activityRoutes(page, agents = [], workItems = []) {
  const reads = { work_items: 0, calls: 0, agents: 0, avatars: 0 }
  await page.route('**/api/work/active?*', route => { reads.work_items++; return route.fulfill({ json: workItems }) })
  await page.route('**/api/llm-calls/running?*', route => { reads.calls++; return route.fulfill({ json: [] }) })
  await page.route('**/api/agents/selection?scope=management', route => { reads.agents++; return route.fulfill({ json: agents }) })
  await page.route('**/api/agents/*/avatar?*', route => {
    reads.avatars++
    return route.fulfill({ contentType: 'image/png', body: avatar })
  })
  return reads
}

async function observeAvatarUrls(page) {
  await page.addInitScript(() => {
    window.avatarUrls = { created: 0, revoked: 0 }
    const create = URL.createObjectURL.bind(URL), revoke = URL.revokeObjectURL.bind(URL)
    URL.createObjectURL = blob => { window.avatarUrls.created++; return create(blob) }
    URL.revokeObjectURL = url => { window.avatarUrls.revoked++; return revoke(url) }
  })
}

test('activity shares avatars only for displayed agents and reuses their bytes on reopening', async ({ page }) => {
  await page.clock.install()
  await page.addInitScript(() => {
    localStorage.setItem('access_token', 'component-test')
    localStorage.setItem('galaris:session-generation', 'activity-avatar-test')
  })
  await observeAvatarUrls(page)
  const agents = Array.from({ length: 12 }, (_, i) => ({ id: i + 1, label: `Synthetic agent ${i}`, has_avatar: true, updated_at: '2026-11-01T12:00:00Z' }))
  const rows = []
  const reads = await activityRoutes(page, agents, rows)
  await mount(page, activityComponent, { privileges: activityPrivileges })
  await expect(page.locator('.activity-empty')).toHaveCount(2)
  expect(reads.agents).toBe(0)
  expect(reads.avatars).toBe(0)
  rows.push(activeWork(1), activeWork(2, 1))
  await page.evaluate(() => window.testApp.emitSocket('work.restore', { data: {} }))
  await expect(page.locator('.activity-avatar img')).toHaveCount(2)
  expect(reads).toEqual({ work_items: 2, calls: 1, agents: 1, avatars: 1 })
  await page.clock.fastForward(120_000)
  await page.evaluate(component => window.testApp.mount({ component }), activityComponent)
  await expect(page.locator('.activity-avatar img')).toHaveCount(2)
  expect(reads.avatars).toBe(1)
  expect(await page.evaluate(() => window.avatarUrls)).toEqual({ created: 2, revoked: 1 })
  const catalogues = reads.agents
  const peer = await page.context().newPage()
  await peer.route('**/api/agents/*/avatar', route => route.fulfill({ status: 204 }))
  await peer.goto('/test-support/browser/index.html')
  await peer.evaluate(async () => {
    const { agentService } = await import('/app/agent/services/agentService.ts')
    for (const id of [12, 1]) await agentService.uploadAvatar(id, new File(['synthetic'], 'avatar.png', { type: 'image/png' }))
  })
  await expect.poll(() => reads.avatars).toBe(2)
  await expect(page.locator('.activity-avatar img')).toHaveCount(2)
  expect(reads.agents).toBe(catalogues)
  await peer.close()
  rows.length = 0
  await page.evaluate(() => window.testApp.emitSocket('work.cleanup', { data: {} }))
  await expect(page.locator('.activity-empty')).toHaveCount(2)
  expect(await page.evaluate(() => window.avatarUrls.revoked)).toBe(3)
})

test('activity discards a read from former privileges and reconciles restored access without waiting for polling', async ({ page }) => {
  await page.clock.install()
  await activityRoutes(page)
  let releaseOld, releaseCurrent, reads = 0
  const old = new Promise(resolve => { releaseOld = resolve })
  const current = new Promise(resolve => { releaseCurrent = resolve })
  await page.route('**/api/work/active?*', async route => {
    const previous = ++reads === 1
    await (previous ? old : current)
    await route.fulfill({ json: [activeWork(1), { id: previous ? 'old-work' : 'current-work',
      label: previous ? 'Obsolete activity' : 'Current activity', status: 'EXEC', paused: false,
      objective: '<p>Synthetic activity</p>', created_at: '2026-11-01T12:00:00Z', updated_at: '2026-11-01T12:00:00Z' }] }).catch(error => {
        if (!previous) throw error
      })
  })
  await mount(page, activityComponent, { privileges: ['WORK_ACCESS'] })
  await expect.poll(() => reads).toBe(1)
  await setPrivileges(page, [])
  await setPrivileges(page, ['WORK_ACCESS'])
  await expect.poll(() => reads).toBe(2)
  await expect(page.getByText('Obsolete activity', { exact: true })).toHaveCount(0)
  await page.evaluate(row => {
    window.testApp.emitSocket('work.create', { data: row })
    window.testApp.emitSocket('work.delete', { data: { id: 'work-1' } })
  }, activeWork(2))
  releaseOld()
  releaseCurrent()
  await expect(page.getByText('Current activity', { exact: true })).toBeVisible()
  await expect(page.getByText('Synthetic work 2', { exact: true })).toBeVisible()
  await expect(page.getByText('Synthetic work 1', { exact: true })).toHaveCount(0)
  await expect(page.getByText('Obsolete activity', { exact: true })).toHaveCount(0)
  expect(reads).toBe(2)
})

test('activity coalesces call invalidations during an older read and shows the latest authorized calls', async ({ page }) => {
  await page.clock.install()
  const activity = await activityRoutes(page)
  let release, reads = 0
  const firstRead = new Promise(resolve => { release = resolve })
  await page.route('**/api/llm-calls/running?*', async route => {
    if (++reads === 1) {
      await firstRead
      return route.fulfill({ json: [] })
    }
    return route.fulfill({ json: [{
      id: 'synthetic-current-call', status: 'running', work_label: 'New authorized call',
      requested_model: 'Fixture model', prompt: 'Synthetic call', started_at: '2026-11-01T12:00:00Z',
      response_text: '', reasoning: '', tool_calls: [],
      input_tokens: 0, output_tokens: 0, total_tokens: 0, cache_read_tokens: 0, cost: 0,
    }] })
  })
  await mount(page, activityComponent, { privileges: activityPrivileges })
  await expect.poll(() => reads).toBe(1)
  await page.evaluate(() => {
    window.testApp.emitSocket('llm_call.invalidate', { data: {} })
    window.testApp.emitSocket('llm_call.invalidate', { data: {} })
  })
  expect(reads).toBe(1)
  release()
  await expect(page.getByText('New authorized call', { exact: true })).toBeVisible()
  expect(reads).toBe(2)
  expect(activity.work_items).toBe(1)
})

test('activity pauses periodic reads while hidden and reconciles immediately on return', async ({ page }, info) => {
  await page.clock.install()
  const reads = await activityRoutes(page)
  await mount(page, activityComponent, { privileges: activityPrivileges })
  await expect(page.locator('.activity-empty')).toHaveCount(2)
  const before = { ...reads }
  const visibility = hidden => page.evaluate(value => {
    Object.defineProperty(document, 'hidden', { configurable: true, value })
    document.dispatchEvent(new Event('visibilitychange'))
  }, hidden)
  await visibility(true)
  await page.clock.runFor(60_000)
  await info.attach('hidden-activity-reads', { body: JSON.stringify({ work_items: reads.work_items - before.work_items, calls: reads.calls - before.calls }), contentType: 'application/json' })
  expect(reads.work_items).toBe(before.work_items)
  expect(reads.calls).toBe(before.calls)
  await page.evaluate(() => window.testApp.emitSocket('work.create', { data: {
    id: 'synthetic-live-work', label: 'Synthetic live work', status: 'EXEC', paused: false,
    objective: '<p>Preserved live progress</p>', created_at: '2026-11-01T12:00:00Z', updated_at: '2026-11-01T12:00:00Z',
  } }))
  await expect(page.getByText('Synthetic live work', { exact: true })).toBeVisible()
  await visibility(false)
  await expect.poll(() => reads.work_items).toBe(before.work_items + 1)
  await expect.poll(() => reads.calls).toBe(before.calls + 1)
  await expect(page.getByText('Synthetic live work', { exact: true })).toHaveCount(0)
})

test('leaving activity cancels queued avatar reads and retains no late Blob URL', async ({ page }) => {
  await page.clock.install()
  await observeAvatarUrls(page)
  const agents = Array.from({ length: 5 }, (_, i) => ({ id: i + 1, label: `Synthetic agent ${i}`, has_avatar: true }))
  await activityRoutes(page, agents, agents.map(agent => activeWork(agent.id)))
  let release, reads = 0
  const gate = new Promise(resolve => { release = resolve })
  await page.route('**/api/agents/*/avatar?*', async route => {
    reads++
    await gate
    await route.fulfill({ contentType: 'image/png', body: avatar }).catch(() => {})
  })
  await mount(page, activityComponent, { privileges: activityPrivileges })
  await expect.poll(() => reads).toBe(2)
  await page.evaluate(() => window.testApp.mount({ component: 'core/util/components/PanelState.vue', props: { state: 'empty', message: 'Synthetic replacement' } }))
  release()
  await page.clock.runFor(5000)
  expect(reads).toBe(2)
  expect(await page.evaluate(() => window.avatarUrls.created - window.avatarUrls.revoked)).toBe(0)
})

test('refreshing the administrator home checks setup and updates each visible source once', async ({ page }) => {
  const reads = { overview: 0, work: 0, dashboard: 0 }
  const ready = { has_data: true, has_privilege: true, show: false }
  await jsonRoute(page, '**/api/auth/me/help-dismissals', ['onboarding.welcome'])
  await page.route('**/api/onboarding/overview', route => {
    reads.overview++
    return route.fulfill({ json: { language_configured: true, ...Object.fromEntries(
      ['llm_provider', 'agents', 'connections', 'tools', 'skills', 'processes'].map(key => [key, ready]),
    ) } })
  })
  await page.route('**/api/work/recent?*', route => route.fulfill({ json: { items: [activeWork(++reads.work)] } }))
  await page.route('**/api/dashboard?*', route => {
    const month = new URL(route.request().url()).searchParams.get('month')
    return route.fulfill({ json: { month, available_months: [month], totals: totals(++reads.dashboard + 16),
      previous_totals: totals(0), daily_usage: [], agents: [] } })
  })
  await mount(page, 'app/index/pages/index.vue', {
    role: { id: 1, code: 'admin' }, privileges: ['LLM_PROVIDER_EDIT', 'WORK_ACCESS', 'DASHBOARD_ACCESS'],
  })
  await expect(page.getByText('Synthetic work 1', { exact: true })).toBeVisible()
  await expect(page.getByText('$17.00', { exact: true }).first()).toBeVisible()
  await page.getByRole('button', { name: 'Refresh home' }).click()
  await expect(page.getByText('Synthetic work 2', { exact: true })).toBeVisible()
  await expect(page.getByText('$18.00', { exact: true }).first()).toBeVisible()
  expect(reads).toEqual({ overview: 2, work: 2, dashboard: 2 })
})

test('dashboard month navigation reuses data, refresh bypasses cache and revoked access clears it', async ({ page }) => {
  const requests = []
  await jsonRoute(page, '**/api/work/active?*', [])
  await jsonRoute(page, '**/api/llm-calls/running?*', [])
  await jsonRoute(page, '**/api/agents?*', [])
  await page.route('**/api/dashboard?*', async route => {
    const month = new URL(route.request().url()).searchParams.get('month')
    requests.push(month)
    const cost = month === '2026-07' ? (requests.filter(value => value === month).length > 1 ? 19 : 17) : 23
    await route.fulfill({ json: { month, available_months: [...new Set([month, '2026-08', '2026-07'])],
      totals: totals(cost), previous_totals: totals(0), daily_usage: [], agents: [] } })
  })
  await mount(page, 'app/index/components/HomeConnected.vue', { privileges: ['DASHBOARD_ACCESS'] })
  const select = page.getByRole('combobox', { name: 'Reporting month' })
  await expect(page.getByRole('button', { name: 'Refresh data', exact: true })).toBeVisible()
  await select.click()
  await page.getByRole('option', { name: 'July 2026', exact: true }).click()
  await expect(page.getByText('$17.00', { exact: true }).first()).toBeVisible()
  await select.click()
  await page.getByRole('option', { name: 'August 2026', exact: true }).click()
  await expect(page.getByText('$23.00', { exact: true }).first()).toBeVisible()
  const count = requests.length
  await select.click()
  await page.getByRole('option', { name: 'July 2026', exact: true }).click()
  await expect(page.getByText('$17.00', { exact: true }).first()).toBeVisible()
  expect(requests).toHaveLength(count)
  await page.getByRole('button', { name: 'Refresh data', exact: true }).click()
  await expect(page.getByText('$19.00', { exact: true }).first()).toBeVisible()
  expect(requests).toHaveLength(count + 1)
  await setPrivileges(page, [])
  await expect(select).toHaveCount(0)
  await expect(page.getByText('$19.00', { exact: true })).toHaveCount(0)
  await setPrivileges(page, ['DASHBOARD_ACCESS'])
  await expect(page.getByText('$19.00', { exact: true }).first()).toBeVisible()
  expect(requests).toHaveLength(count + 2)
})
