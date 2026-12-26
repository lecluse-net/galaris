import { test, expect, mount, jsonRoute } from './fixtures.mjs'

async function catalogueRoute(page, items, observe = () => {}) {
  await page.route('**/api/processes/catalogue?*', route => {
    const params = new URL(route.request().url()).searchParams
    observe(params)
    const search = (params.get('search') || '').toLowerCase(), kind = params.get('kind'), archive = params.get('archive')
    let result = items.filter(item => (!search || [item.label, item.description, item.tool, item.agent].join(' ').toLowerCase().includes(search)) &&
      (kind === 'all' || (kind === 'native' ? !!item.code : !item.code)) && (archive === 'all' || item.archived === (archive === 'archived')))
    const sort = params.get('sort_by') || 'label', direction = params.get('descending') === 'true' ? -1 : 1
    result.sort((left, right) => direction * String(left[sort] ?? '').localeCompare(String(right[sort] ?? '')))
    const pageSize = Number(params.get('page_size')), total = result.length
    const number = Math.min(Number(params.get('page')), Math.max(1, Math.ceil(total / pageSize)))
    return route.fulfill({ json: { items: result.slice((number - 1) * pageSize, number * pageSize), total, page: number, page_size: pageSize } })
  })
}
const catalogueItems = () => [
  { id: 2, code: 'synthetic', label: 'Synthetic process', description: 'Synthetic native description', archived: false, tool: 'Galaris', agent: null,
    active_runs: 1, human_waiting_runs: 1, latest_run: { id: 'synthetic-run', status: 'waiting', created_at: '2026-01-01T12:00:00Z' } },
  { id: 1, code: null, label: 'Synthetic n8n workflow', description: null, archived: false, tool: 'Synthetic n8n', agent: 'Alice Example',
    active_runs: 0, human_waiting_runs: 0, latest_run: null },
]
const secondProcess = () => ({ ...catalogueItems()[0], id: 3, code: 'second', label: 'Second synthetic process' })

async function fixtures(page) {
  await catalogueRoute(page, catalogueItems())
  await jsonRoute(page, '**/api/processes/internal/definitions?*', { items: [{ id: 2, code: 'synthetic', title: 'Synthetic process', archived: false, document_id: 'synthetic-document' }], total: 1, page: 1, page_size: 50 })
  await jsonRoute(page, '**/api/processes/internal/runs?*', { items: [{ id: 'synthetic-run', status: 'success', process_label: 'Synthetic execution', engine_code: 'galaris', result_preview: 'Synthetic result', started_at: '2026-01-01T12:00:00Z', finished_at: '2026-01-01T12:01:05Z' }], total: 1, page: 1, page_size: 50 })
  await jsonRoute(page, '**/api/processes/definitions', [{ id: 1, agent_id: 7, service_id: 1, engine_process_id: 'synthetic-external', label: 'Synthetic n8n workflow', description: null }])
  await jsonRoute(page, '**/api/processes/services', [{ id: 1, code: 'n8n', label: 'Synthetic n8n' }])
  await jsonRoute(page, '**/api/processes/services/n8n/health', { status: 'healthy', message: 'Synthetic engine available' })
  await jsonRoute(page, '**/api/processes/operations', { pending_start_jobs: 0, stale_active_runs: 0, failed_last_24h: 0 })
  await jsonRoute(page, '**/api/agents?*', [{ id: 7, first_name: 'Alice', last_name: 'Example', code: 'synthetic', has_avatar: false }])
  await jsonRoute(page, '**/api/processes/internal/runs/synthetic-run?*', { id: 'synthetic-run', status: 'success', graph: null,
    operational: null, nodes: [], total: 0, page: 1, page_size: 50, events: [], event_cursor: 0, breakpoints: [], duration_seconds: 1, can_control: false })
  await jsonRoute(page, '**/api/processes/internal/runs/synthetic-run/metrics', { direct: {}, inclusive: {}, nodes: {}, work_items: {}, partial: false })
}

test('measure process catalogue startup without opening an execution', async ({ page }, testInfo) => {
  await fixtures(page)
  const runRequests = []
  page.on('request', request => { if (/\/processes\/(internal\/)?runs/.test(new URL(request.url()).pathname)) runRequests.push(request.url()) })
  const started = Date.now()
  await mount(page, 'app/process/pages/index.vue', { privileges: ['PROCESS_READ', 'PROCESS_ADMIN'] })
  await expect(page.getByText('Synthetic process', { exact: true })).toBeVisible()
  await expect(page.getByText('Synthetic n8n workflow', { exact: true })).toHaveCount(0)
  expect(runRequests).toEqual([])
  const measurement = await page.evaluate(() => {
    const resources = performance.getEntriesByType('resource')
    const modules = resources.filter(entry => new URL(entry.name).pathname.match(/^\/(app|core)\/.+\.(vue|ts)$/))
    return { module_requests: modules.length, module_bytes: modules.reduce((total, entry) => total + entry.decodedBodySize, 0),
      detail_modules: modules.filter(entry => /NativeRunPanel|BpmnCanvas|ProcessRunDetailContent|WorkDetail/.test(entry.name)).length }
  })
  measurement.catalogue_ms = Date.now() - started
  console.log('process_catalogue_startup', JSON.stringify(measurement))
  await testInfo.attach('process-catalogue-startup.json', { body: JSON.stringify(measurement), contentType: 'application/json' })
})

for (const width of [1440, 390]) {
  test(`catalogue filters and live summaries remain usable without opening runs at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 1000 })
    await fixtures(page)
    const items = catalogueItems()
    items.push({ ...items[0], id: 3, code: 'archived', label: 'Synthetic archived process', archived: true })
    await catalogueRoute(page, items)
    const runRequests = []
    page.on('request', request => { if (/\/processes\/(internal\/)?runs/.test(new URL(request.url()).pathname)) runRequests.push(request.url()) })
    await mount(page, 'app/process/pages/index.vue', { privileges: ['PROCESS_READ'] })
    await expect(page.getByText('Synthetic native description', { exact: true })).toBeVisible()
    await expect(page.getByText('1 awaiting a human reply', { exact: true })).toBeVisible()
    await expect(page.getByRole('button', { name: 'Integrations', exact: true })).toHaveCount(0)
    await expect(page.getByText('Synthetic archived process', { exact: true })).toHaveCount(0)
    items[0].latest_run.status = 'success'; items[0].active_runs = 0; items[0].human_waiting_runs = 0
    await page.evaluate(() => window.testApp.emitSocket('process_run.update', { data: { id: 'synthetic-run' } }))
    await expect(page.locator('.process-table').getByText('Succeeded', { exact: true })).toBeVisible()
    await expect(page.getByText('1 awaiting a human reply', { exact: true })).toHaveCount(0)
    await page.getByPlaceholder('Filter processes…').fill('n8n')
    await expect(page.getByText('No processes match these filters.', { exact: true })).toBeVisible()
    await page.getByRole('button', { name: 'Clear filters', exact: true }).click()
    await expect(page.getByText('Synthetic process', { exact: true })).toBeVisible()
    await page.getByRole('combobox', { name: 'Archive', exact: true }).click()
    await page.getByRole('option', { name: 'Archived', exact: true }).click()
    await expect(page.getByText('Synthetic archived process', { exact: true })).toBeVisible()
    expect(runRequests).toEqual([])
    await page.screenshot({ path: test.info().outputPath('catalogue-filters.png'), fullPage: true, animations: 'disabled' })
  })
}

for (const width of [1440, 390]) {
  test(`a filter result arriving during a click preserves the requested process at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 1000 })
    await fixtures(page)
    await catalogueRoute(page, [{ ...secondProcess(), label: 'Earlier selection' }, catalogueItems()[0]])
    await mount(page, 'app/process/pages/index.vue', { privileges: ['PROCESS_READ', 'PROCESS_ADMIN'] })
    const expand = page.getByLabel('Runs: Synthetic process', { exact: true })
    const removed = page.getByLabel('Runs: Earlier selection', { exact: true })
    await expect(removed).toBeVisible()
    await expand.hover()
    const filtered = page.waitForResponse(response => {
      const url = new URL(response.url())
      return url.pathname === '/api/processes/catalogue' && url.searchParams.get('search') === 'Synthetic process'
    })
    await page.getByPlaceholder('Filter processes…').fill('Synthetic process')
    await page.mouse.down()
    try {
      await (await filtered).finished()
      // Let the browser paint the response while the button is still held.
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
    } finally { await page.mouse.up() }
    await expect(removed).toHaveCount(0)
    await expect(expand).toHaveAttribute('aria-expanded', 'true')
    await expect(page.getByLabel('Show details: Synthetic execution', { exact: true })).toBeVisible()
  })
}

test('catalogue filters ignore late responses and allow retry after a failure', async ({ page }) => {
  await fixtures(page)
  let delayed, failed = true
  await page.route('**/api/processes/catalogue?*', route => {
    const search = new URL(route.request().url()).searchParams.get('search')
    if (search === 'slow') { delayed = route; return }
    if (search === 'broken' && failed) return route.fulfill({ status: 503, json: { detail: 'Synthetic failure' } })
    return route.fulfill({ json: { items: [secondProcess()], total: 1, page: 1, page_size: 50 } })
  })
  await mount(page, 'app/process/pages/index.vue', { privileges: ['PROCESS_READ'] })
  await page.getByPlaceholder('Filter processes…').fill('slow')
  await expect.poll(() => Boolean(delayed)).toBe(true)
  await page.getByPlaceholder('Filter processes…').fill('Second')
  await expect(page.getByText('Second synthetic process', { exact: true })).toBeVisible()
  await delayed.fulfill({ json: { items: [catalogueItems()[0]], total: 1, page: 1, page_size: 50 } })
  await expect(page.getByText('Synthetic process', { exact: true })).toHaveCount(0)
  await page.getByPlaceholder('Filter processes…').fill('broken')
  await expect(page.getByRole('alert')).toBeVisible()
  failed = false
  await page.getByRole('button', { name: 'Retry', exact: true }).click()
  await expect(page.getByText('Second synthetic process', { exact: true })).toBeVisible()
  await expect(page.getByRole('alert')).toHaveCount(0)
})

for (const width of [1440, 390]) {
  test(`process lists remain usable while execution code downloads, close and reopen at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 1000 })
    await fixtures(page)
    let requested = false, release
    const pending = new Promise(resolve => { release = resolve })
    await page.route('**/app/process/components/NativeRunPanel.vue', async route => { requested = true; await pending; await route.continue() })
    const mounted = mount(page, 'app/process/pages/index.vue', { privileges: ['PROCESS_READ', 'PROCESS_ADMIN'] })
    try {
      await expect(page.getByText('Synthetic process', { exact: true })).toBeVisible()
      await mounted
      expect(requested).toBe(false)
      const expand = page.getByLabel('Runs: Synthetic process', { exact: true })
      await expand.focus()
      await page.keyboard.press('Enter')
      await expect(expand).toHaveAttribute('aria-expanded', 'true')
      await page.getByLabel('Show details: Synthetic execution', { exact: true }).click()
      await expect.poll(() => requested).toBe(true)
      await expect(page.getByRole('dialog').getByRole('status').filter({ hasText: 'Loading' })).toBeVisible()
      await page.getByRole('dialog').getByRole('button', { name: 'Close window', exact: true }).click()
    } finally { release(); await mounted }
    await expect(page.getByRole('dialog')).toHaveCount(0)
    await page.getByLabel('Show details: Synthetic execution', { exact: true }).click()
    await expect(page.getByRole('dialog').getByRole('link', { name: 'Copy run URL: synthetic-run', exact: true })).toHaveAttribute('href', 'galaris://processes/runs/synthetic-run')
    await page.getByRole('dialog').getByRole('button', { name: 'Close', exact: true }).click()
    await page.getByLabel('Runs: Synthetic process', { exact: true }).click()
    await expect(page.getByLabel('Show details: Synthetic execution', { exact: true })).toHaveCount(0)
    await page.getByLabel('Runs: Synthetic process', { exact: true }).click()
    await expect(page.getByLabel('Show details: Synthetic execution', { exact: true })).toBeVisible()
    await page.screenshot({ path: test.info().outputPath('process-expanded.png'), fullPage: true, animations: 'disabled' })
    await expect(page.getByText('Synthetic n8n workflow', { exact: true })).toHaveCount(0)
  })
}

test('internal definitions display before slow auxiliary catalogues and engine health', async ({ page }) => {
  await fixtures(page)
  let release
  const pending = new Promise(resolve => { release = resolve })
  await page.route(url => ['/api/agents', '/api/agents/selection', '/api/processes/services', '/api/processes/services/n8n/health'].includes(url.pathname), async route => { await pending; await route.fallback() })
  await mount(page, 'app/process/pages/index.vue', { privileges: ['PROCESS_READ', 'PROCESS_ADMIN'] })
  try {
    await expect(page.getByText('Synthetic n8n workflow', { exact: true })).toHaveCount(0)
    await expect(page.getByText('Synthetic process', { exact: true })).toBeVisible()
    await page.getByPlaceholder('Filter processes…').fill('Synthetic')
  } finally { release() }
})

for (const width of [1440, 390]) {
  test(`process rows and edit icons navigate independently of run expansion at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 1000 })
    await fixtures(page)
    const requests = []
    page.on('request', request => { if (/\/processes\/(internal\/)?runs/.test(new URL(request.url()).pathname)) requests.push(request.url()) })
    await mount(page, 'app/process/pages/index.vue', { privileges: ['PROCESS_READ', 'PROCESS_ADMIN'] })
    for (const [label, path] of [['Synthetic process', '/process/internal/synthetic']]) {
      await page.getByText(label, { exact: true }).click()
      await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.fullPath)).toBe(path)
      await expect(page.getByRole('button', { name: `Runs: ${label}`, exact: true })).toHaveAttribute('aria-expanded', 'false')
      await page.evaluate(() => window.testApp.router.push('/'))
      const row = page.getByLabel(label, { exact: true })
      await row.focus()
      await page.keyboard.press('Enter')
      await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.fullPath)).toBe(path)
      await expect(page.getByRole('button', { name: `Runs: ${label}`, exact: true })).toHaveAttribute('aria-expanded', 'false')
    }
    const internal = page.getByRole('link', { name: 'Edit: Synthetic process', exact: true })
    await expect(internal).toHaveAttribute('href', '/process/internal/synthetic')
    await internal.click()
    await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.fullPath)).toBe('/process/internal/synthetic')
    await expect(page.getByLabel('Runs: Synthetic process', { exact: true })).toHaveAttribute('aria-expanded', 'false')
    await expect(page.getByRole('dialog')).toHaveCount(0)
    expect(requests).toEqual([])
  })

  test(`process sublists isolate runs and recover from loading errors at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 1000 })
    await fixtures(page)
    await catalogueRoute(page, [...catalogueItems(), secondProcess()])
    let failed = true
    const requestedProcesses = []
    await page.route('**/api/processes/internal/runs?*', route => {
      const params = new URL(route.request().url()).searchParams
      if (params.get('code') !== 'second') return route.fallback()
      requestedProcesses.push(params.get('code'))
      if (failed) return route.fulfill({ status: 503, json: { detail: 'Synthetic temporary failure' } })
      return route.fulfill({ json: { items: [{ id: 'second-run', process_id: 3, status: 'success', process_label: 'Second execution', launcher_agent_id: 7,
        output: { message: 'Synthetic external result' }, started_at: '2026-01-01T12:00:00Z', created_at: '2026-01-01T11:59:00Z', finished_at: '2026-01-01T12:01:05Z' }], total: 1, page: 1, page_size: 50 } })
    })
    await mount(page, 'app/process/pages/index.vue', { privileges: ['PROCESS_READ'] })
    const internal = page.getByLabel('Runs: Synthetic process', { exact: true })
    const second = page.getByLabel('Runs: Second synthetic process', { exact: true })
    await expect(second).toBeVisible()
    expect(requestedProcesses).toEqual([])
    // The whole left-hand area expands runs, including the space around the arrow.
    await page.getByPlaceholder('Filter processes…').fill('Synthetic')
    await internal.locator('..').click({ position: { x: 2, y: 2 } })
    await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.fullPath)).toBe('/')
    await expect(page.getByLabel('Show details: Synthetic execution', { exact: true })).toBeVisible()
    await second.click()
    await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.fullPath)).toBe('/')
    const error = page.getByRole('alert').filter({ has: page.getByRole('button', { name: 'Retry', exact: true }) })
    await expect(error).toBeVisible()
    failed = false
    await error.getByRole('button', { name: 'Retry', exact: true }).click()
    await expect(page.getByLabel('Show details: Second execution', { exact: true })).toBeVisible()
    await expect(page.getByLabel('Show details: Synthetic execution', { exact: true })).toBeVisible()
    await test.info().attach('expanded-run-lists', { body: await page.screenshot({ fullPage: true, animations: 'disabled' }), contentType: 'image/png' })
    await second.click()
    await expect(page.getByLabel('Show details: Second execution', { exact: true })).toHaveCount(0)
    await second.click()
    await expect(page.getByLabel('Show details: Second execution', { exact: true })).toBeVisible()
    await page.getByPlaceholder('Filter processes…').fill('Second')
    await expect(page.getByText('Synthetic process', { exact: true })).toHaveCount(0)
    await expect(page.getByText('Second synthetic process', { exact: true })).toBeVisible()
  })
}

for (const kind of ['external', 'native']) {
  test(`${kind} run pagination ignores a late previous process and preserves its rows on refresh errors`, async ({ page }) => {
    await fixtures(page)
    let delayed, failed = false
    const requests = []
    const endpoint = kind === 'external' ? '/processes/runs' : '/processes/internal/runs'
    await page.route(`**/api${endpoint}?*`, route => {
      const params = new URL(route.request().url()).searchParams
      requests.push(params)
      const context = params.get(kind === 'external' ? 'process_id' : 'code')
      if (context === '1') { delayed = route; return }
      if (failed) return route.fulfill({ status: 503, json: { detail: 'Synthetic outage' } })
      return route.fulfill({ json: { items: [{ id: 'current-run', summary: 'Current synthetic process', process_label: 'Current synthetic process', status: 'success',
        created_at: '2026-01-01T12:00:00Z', started_at: '2026-01-01T12:00:00Z', output: null }], total: 1, page: 1, page_size: 50 } })
    })
    await mount(page, `app/process/components/${kind === 'external' ? 'ExternalProcessRuns' : 'NativeRunsTable'}.vue`, {
      props: kind === 'external' ? { definition: { id: 1 }, revision: 0 } : { code: '1' },
    })
    await expect.poll(() => Boolean(delayed)).toBe(true)
    await page.evaluate(kind => window.testApp.setProps(kind === 'external' ? { definition: { id: 2 } } : { code: '2' }), kind)
    const current = page.getByLabel('Show details: Current synthetic process', { exact: true })
    await expect(current).toBeVisible()
    expect(requests.at(-1).get('page_size')).toBe('50')
    await delayed.fulfill({ json: { items: [{ id: 'obsolete-run', summary: 'Obsolete process', process_label: 'Obsolete process' }], total: 1 } })
    await expect(current).toBeVisible()
    await expect(page.getByLabel('Show details: Obsolete process', { exact: true })).toHaveCount(0)
    failed = true
    await page.evaluate(kind => window.testApp.setProps(kind === 'external' ? { revision: 1 } : { refreshRevision: 1 }), kind)
    await expect(page.getByRole('alert')).toBeVisible()
    await expect(current).toBeVisible()
    failed = false
    await page.getByRole('button', { name: 'Retry', exact: true }).press('Enter')
    await expect(page.getByRole('alert')).toHaveCount(0)
    await expect(current).toBeVisible()
  })
}

const externalDefinition = { id: 1, agent_id: 7, service_id: 1, engine_process_id: 'synthetic-external', label: 'Synthetic external process', description: 'Saved synthetic description' }

for (const width of [1440, 390]) {
  test(`external editor preserves its draft after a failed save at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 1000 })
    await fixtures(page)
    let saved = false
    await page.route('**/api/processes/definitions/1', route => {
      if (route.request().method() === 'GET') return route.fulfill({ json: externalDefinition })
      expect(route.request().method()).toBe('PUT')
      expect(route.request().postDataJSON()).toEqual({ description: 'New synthetic description' })
      return route.fulfill(saved ? { json: { ...externalDefinition, description: 'New synthetic description' } } : { status: 503, json: { detail: 'Synthetic save failed' } })
    })
    await mount(page, 'app/process/components/ExternalProcessEditor.vue', { props: { id: 1 }, route: '/process/external/1', privileges: ['PROCESS_ADMIN'] })
    await expect(page.getByRole('heading', { name: externalDefinition.label })).toBeVisible()
    const description = page.getByRole('textbox', { name: 'Description', exact: true })
    await expect(description).toHaveValue(externalDefinition.description)
    await description.fill('New synthetic description')
    await page.getByRole('button', { name: 'Save', exact: true }).click()
    await expect(page.getByText('Synthetic save failed', { exact: true })).toBeVisible()
    await expect(description).toHaveValue('New synthetic description')
    saved = true
    await page.getByRole('button', { name: 'Save', exact: true }).click()
    await expect(page.getByText('Saved', { exact: true })).toBeVisible()
    await expect(description).toHaveValue('New synthetic description')
    await expect(page.getByRole('dialog')).toHaveCount(0)
    await page.screenshot({ path: test.info().outputPath('external-process-editor.png'), fullPage: true, animations: 'disabled' })
  })
}

test('external editor respects read-only access and ignores late definition responses', async ({ page }) => {
  await fixtures(page)
  let late
  await page.route('**/api/processes/definitions/1', route => { late = route })
  await jsonRoute(page, '**/api/processes/definitions/2', { ...externalDefinition, id: 2, label: 'Second synthetic external process', description: 'Second description' })
  await mount(page, 'app/process/components/ExternalProcessEditor.vue', { props: { id: 1 }, privileges: ['PROCESS_READ'] })
  await expect.poll(() => Boolean(late)).toBe(true)
  await page.evaluate(() => window.testApp.setProps({ id: 2 }))
  const description = page.getByRole('textbox', { name: 'Description', exact: true })
  await expect(description).toHaveValue('Second description')
  await late.fulfill({ json: externalDefinition })
  await expect(description).toHaveValue('Second description')
  await expect(description).toHaveAttribute('readonly', '')
  await expect(page.getByRole('button', { name: 'Save', exact: true })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Delete', exact: true })).toHaveCount(0)
})

test('external process creation navigates to its own editor page', async ({ page }) => {
  await fixtures(page)
  await jsonRoute(page, '**/api/processes/definitions/sync?*', [{ engine_process_id: 'synthetic-external', label: externalDefinition.label, description: externalDefinition.description, active: true }])
  await page.route('**/api/processes/definitions', route => {
    expect(route.request().method()).toBe('POST')
    expect(route.request().postDataJSON()).toEqual({ agent_id: null, service_id: 1, engine_process_id: 'synthetic-external', label: externalDefinition.label, description: externalDefinition.description })
    return route.fulfill({ json: externalDefinition })
  })
  await mount(page, 'app/process/components/ExternalProcessEditor.vue', { route: '/process/new-external', privileges: ['PROCESS_ADMIN'] })
  await page.getByRole('button', { name: 'Sync n8n', exact: true }).click()
  await page.getByLabel('Available process', { exact: true }).click()
  await page.getByRole('option').filter({ hasText: externalDefinition.label }).click()
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.fullPath)).toBe('/process/external/1')
  await expect(page.getByRole('dialog')).toHaveCount(0)
})

test('run lists keep their server totals and navigate independently to the next page', async ({ page }) => {
  await fixtures(page)
  await catalogueRoute(page, [...catalogueItems(), secondProcess()])
  const pages = { synthetic: [], second: [] }
  await page.route('**/api/processes/internal/runs?*', route => {
    const params = new URL(route.request().url()).searchParams
    const code = params.get('code')
    const pageNumber = Number(params.get('page'))
    expect(params.get('page_size')).toBe('50')
    pages[code].push(pageNumber)
    return route.fulfill({ json: { items: Array.from({ length: pageNumber === 1 ? 50 : 1 }, (_, index) => ({
      id: `${code}-run-${(pageNumber - 1) * 50 + index + 1}`, status: 'success', process_label: 'Synthetic paged process',
      engine_code: 'galaris', summary: 'Synthetic paged run', output: null,
    })), total: 51, page: pageNumber, page_size: 50 } })
  })
  await mount(page, 'app/process/pages/index.vue', { privileges: ['PROCESS_READ'] })
  const labels = { synthetic: 'Synthetic process', second: 'Second synthetic process' }
  const codes = Object.keys(labels)
  const tableFor = code => page.locator('.native-runs-table').filter({
    has: page.getByRole('link', { name: new RegExp(`^Copy run URL: ${code}-run-`) }),
  })
  for (const code of codes) {
    await page.getByLabel(`Runs: ${labels[code]}`, { exact: true }).click()
    const table = tableFor(code)
    await expect(table.getByRole('link', { name: `Copy run URL: ${code}-run-1`, exact: true })).toBeVisible()
    await table.getByRole('button', { name: 'Next page', exact: true }).click()
    await expect(table.getByRole('link', { name: `Copy run URL: ${code}-run-51`, exact: true })).toBeVisible()
    expect(pages[code]).toEqual([1, 2])
  }
  await page.locator('.process-toolbar').getByRole('button', { name: 'Refresh', exact: true }).click()
  for (const code of codes) {
    await expect.poll(() => pages[code]).toEqual([1, 2, 2])
    await expect(tableFor(code).getByRole('link', { name: `Copy run URL: ${code}-run-51`, exact: true })).toBeVisible()
  }
  // Live events preserve each sublist's current page, including after reconnecting.
  await page.evaluate(() => window.testApp.emitSocket('process_run.update', { data: { id: 'synthetic-run-51' } }))
  for (const code of codes) await expect.poll(() => pages[code]).toEqual([1, 2, 2, 2])
  await page.evaluate(() => window.testApp.emitSocket('connect'))
  for (const code of codes) await expect.poll(() => pages[code]).toEqual([1, 2, 2, 2, 2])
  for (const code of codes) {
    await page.getByLabel(`Runs: ${labels[code]}`, { exact: true }).click()
    await page.getByLabel(`Runs: ${labels[code]}`, { exact: true }).click()
    await expect.poll(() => pages[code]).toEqual([1, 2, 2, 2, 2, 2])
    await expect(tableFor(code).getByRole('link', { name: `Copy run URL: ${code}-run-51`, exact: true })).toBeVisible()
  }
  // An event must recover when deletion removes the current page.
  await jsonRoute(page, '**/api/processes/internal/runs?*', { items: [], total: 0, page: 1, page_size: 50 })
  await page.getByLabel('Runs: Second synthetic process', { exact: true }).click()
  await page.evaluate(() => window.testApp.emitSocket('process_run.delete', { data: { id: 'synthetic-run-51' } }))
  await expect(page.locator('.native-runs-table')).toContainText('No runs for this process')
  expect(pages.second).toEqual([1, 2, 2, 2, 2, 2])
})

test('live refresh coalesces bursts during slow requests and stops after collapse', async ({ page }) => {
  await fixtures(page)
  const requests = []
  await page.route('**/api/processes/internal/runs?*', route => { requests.push(route) })
  await mount(page, 'app/process/pages/index.vue', { privileges: ['PROCESS_READ'] })
  await page.clock.install()
  await page.clock.pauseAt(new Date())
  const expand = page.getByLabel('Runs: Synthetic process', { exact: true })
  await expand.click()
  await expect.poll(() => requests.length).toBe(1)
  const burst = () => page.evaluate(async () => {
    for (let index = 0; index < 8; index++) await window.testApp.emitSocket('process_run.update', { data: { id: 'synthetic-run' } })
  })
  const respond = (route, status) => route.fulfill({ json: { items: [{ id: 'synthetic-run', status, process_label: 'Synthetic execution' }], total: 1, page: 1, page_size: 50 } })
  await burst()
  await page.clock.runFor(1000)
  expect(requests).toHaveLength(1)
  await respond(requests[0], 'running')
  await expect(page.getByLabel('Show details: Synthetic execution', { exact: true })).toBeVisible()
  await page.clock.runFor(350)
  await expect.poll(() => requests.length).toBe(2)
  await burst()
  await page.clock.runFor(1000)
  expect(requests).toHaveLength(2)
  await respond(requests[1], 'success')
  await expect(page.locator('.native-runs-table')).toContainText('Succeeded')
  await page.clock.runFor(350)
  await expect.poll(() => requests.length).toBe(3)
  // Collapsing while a response is in flight discards it and removes subscriptions.
  await expand.click()
  await respond(requests[2], 'error')
  await burst()
  await page.clock.runFor(1000)
  expect(requests).toHaveLength(3)
  await expect(page.getByLabel('Show details: Synthetic execution', { exact: true })).toHaveCount(0)
})

for (const width of [1440, 390]) {
  test(`catalogue navigation survives an editor visit at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 1000 })
    await fixtures(page)
    const definitions = Array.from({ length: 12 }, (_, index) => ({
      ...catalogueItems()[0], id: index + 10, code: `catalogue-${index + 1}`, label: `Synthetic catalogue ${String(index + 1).padStart(2, '0')}`,
    }))
    const selected = definitions[10]
    await catalogueRoute(page, [...definitions, catalogueItems()[0]])
    await jsonRoute(page, '**/api/processes/internal/definitions/catalogue-11', {
      ...selected, title: selected.label, graph: { schema_version: 'galaris.bpmn/v2', nodes: [], flows: [] },
    })
    await jsonRoute(page, '**/api/processes/internal/definitions/catalogue-11/sharing', {
      lock_version: 1, can_manage: false, can_write: false, grants: [], options: [], level: 'private', owner_groups: [],
    })
    await jsonRoute(page, '**/api/processes/internal/agents', [])
    await jsonRoute(page, '**/api/processes/internal/runs?*', { items: [{ id: 'retained-run', status: 'success', process_label: 'Retained execution' }], total: 1, page: 1, page_size: 50 })
    await mount(page, 'test-support/browser/ProcessCatalogueHarness.vue', { route: '/process', privileges: ['PROCESS_READ'] })
    await page.getByPlaceholder('Filter processes…').fill('Synthetic catalogue')
    const table = page.locator('.process-table')
    await table.getByRole('combobox').click()
    await page.getByRole('option', { name: '10', exact: true }).click()
    if (width === 1440) await table.getByRole('columnheader', { name: 'Label', exact: true }).click()
    await table.getByRole('button', { name: 'Next page', exact: true }).click()
    const expand = page.getByLabel('Runs: Synthetic catalogue 11', { exact: true })
    await expand.click()
    await expect(page.getByLabel('Show details: Retained execution', { exact: true })).toBeVisible()
    await page.getByRole('link', { name: 'Edit: Synthetic catalogue 11', exact: true }).click()
    await expect(page.getByRole('textbox', { name: 'Title', exact: true })).toHaveValue('Synthetic catalogue 11')
    await page.getByRole('link', { name: 'Back to list', exact: true }).click()
    await expect(page.getByPlaceholder('Filter processes…')).toHaveValue('Synthetic catalogue')
    await expect(expand).toHaveAttribute('aria-expanded', 'true')
    await expect(page.getByLabel('Show details: Retained execution', { exact: true })).toBeVisible()
    await expect(table.getByRole('button', { name: 'Next page', exact: true })).toBeDisabled()
    if (width === 1440) await expect(table.getByRole('columnheader', { name: 'Label', exact: true })).toHaveAttribute('aria-sort', 'ascending')
    await jsonRoute(page, '**/api/chat/status', { enabled: false })
    await jsonRoute(page, '**/api/mail/status', { enabled: false })
    await page.evaluate(async () => {
      const { saveAccessToken } = await import('/core/api.ts')
      saveAccessToken('second-synthetic-session')
    })
    await expect(page.getByPlaceholder('Filter processes…')).toHaveValue('')
    await expect(page.getByLabel('Runs: Synthetic process', { exact: true })).toHaveAttribute('aria-expanded', 'false')
  })
}
