import { test, expect, mount } from './fixtures.mjs'

const event = 'mail.inbound.admitted'
const action = 'refresh_dream'
const initial = { key: 'mail.watch', enabled: true, source: 'mail', actions: [action], level: 'high', connection_id: 7, event }
const snapshot = {
  registry: { revision: 3, rules: [initial] },
  unavailable: { audit: ['document.viewed'] },
  types: [{ event, sources: ['mail'], options: [{ level: 'high', actions: [action] }], required_filters: ['connection_id'] }],
  observations: [], direct: { launched: 0, failed: 0, samples: 0 }, propagation: { state: 'active', instances: 2 },
}
const history = { page: 1, total: 0, page_size: 50, queue: {}, items: [] }
const idle = { total: 0, ready: 0, running: 0, errors: 0, scheduled: 0, suspended: 0, completed_5m: 0,
  retried: 0, oldest_ready_seconds: null, lease_expirations: 0, finished_24h: 0, skipped_24h: 0,
  coalesced_24h: 0, p50_ms: null, p95_ms: null }
const diagnostics = { measured_at: '2026-01-02T00:00:00Z', duplicates_local: 3, total: 0, items: [], page: 1,
  page_size: 50, storage_bytes: { instances: 8192, rulesets: 8192, deliveries: 65536, occurrences: 32768 },
  queue: { high: idle, normal: idle, low: idle } }

test('a concurrent publication preserves the draft until refresh and a revoked session loses the catalogue', async ({ page }, testInfo) => {
  let denied = false
  let revision = 3
  const publications = []
  await page.route('**/api/dream/events', route => {
    if (denied) return route.fulfill({ status: 403, json: {} })
    if (route.request().method() === 'PUT') {
      publications.push(route.request().postDataJSON())
      revision++
      return route.fulfill({ status: 409, json: {} })
    }
    return route.fulfill({ json: { ...snapshot, registry: { revision, rules: [initial] } } })
  })
  await page.route('**/api/dream/events/deliveries?*', route => route.fulfill({ json: history }))
  await page.route('**/api/dream/events/simulate', route => {
    const { draft, connection_id } = route.request().postDataJSON()
    expect(connection_id).toBe(8)
    expect(draft.rules[0].connection_id).toBe(8)
    return route.fulfill({ json: { actions: [{ action, level: 'high', rule: initial.key }] } })
  })
  await mount(page, 'app/dream/components/EventPanel.vue', { props: { editable: true }, locale: 'fr' })
  const edit = page.getByRole('button', { name: /Modifier la règle mail.watch/ })
  const search = page.getByRole('textbox', { name: /Rechercher parmi/ })
  await search.fill('document.viewed')
  await expect(edit).toHaveCount(0)
  await page.getByText('Indisponibles (1)').click()
  await expect(page.getByText(/aucun audit automatique/)).toBeVisible()
  await expect(page.getByRole('button', { name: 'Ajouter une règle' })).toHaveCount(0)
  await search.clear()
  await edit.press('Enter')
  const id = page.getByRole('spinbutton', { name: 'Identifiant de connexion obligatoire' })
  await id.fill('8')
  await page.getByRole('button', { name: 'Simuler' }).click()
  await expect(page.getByText('mail.watch · Actualiser le suivi · Haute')).toBeVisible()
  expect(publications).toHaveLength(0)
  await id.fill('9')
  await expect(page.getByText('mail.watch · Actualiser le suivi · Haute')).toHaveCount(0)
  await page.getByRole('button', { name: 'Publier' }).click()
  await expect(page.getByRole('alert')).toContainText('a changé')
  await expect(id).toHaveValue('9')
  expect(publications).toHaveLength(1)
  expect(publications[0].revision).toBe(3)
  await page.screenshot({ path: testInfo.outputPath('draft.png'), fullPage: true })
  const refresh = page.getByRole('button', { name: 'Actualiser', exact: true })
  await refresh.click()
  await expect(edit).toBeVisible()
  await expect(page.getByText(/Version 4/)).toBeVisible()
  denied = true
  await refresh.click()
  await expect(page.getByText('Accès au registre indisponible.')).toBeVisible()
  await expect(edit).toHaveCount(0)
  await expect(page.getByText(initial.key, { exact: true })).toHaveCount(0)
})

test('monitoring on a small screen exposes no mutation controls', async ({ page }, testInfo) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.route('**/api/dream/events', route => route.fulfill({ json: snapshot }))
  const metrics = { ...idle, total: 4, errors: 1, retried: 2, lease_expirations: 1, finished_24h: 3, skipped_24h: 1,
    p50_ms: 420, p95_ms: 970, completed_5m: 2 }
  let requests = 0
  await page.route('**/api/dream/events/diagnostics?*', route => {
    requests++
    if (requests === 1) return route.fulfill({ status: 503, json: {} })
    if (requests === 3) return route.fulfill({ status: 403, json: {} })
    return route.fulfill({ json: {
      ...diagnostics, total: 1, queue: { ...diagnostics.queue, high: metrics },
      items: [{ rule_key: initial.key, source: 'mail', event_type: event, action, level: 'high', metrics }],
    } })
  })
  const error = {
    id: 'one', occurrence_id: 'synthetic', event_type: event, rule_key: initial.key, attempts: 2,
    ruleset_id: 2, source: 'mail', action, level: 'high', status: 'error', updated_at: '2026-01-01T00:00:00Z',
  }
  await page.route('**/api/dream/events/deliveries?*', route => route.fulfill({ json: { ...history, total: 1, items: [error] } }))
  let traces = 0
  await page.route('**/api/dream/events/trace?*', route => {
    const params = new URL(route.request().url()).searchParams
    expect(Object.fromEntries(params)).toEqual({ page: '1', page_size: '50', rule_key: initial.key, event_type: event,
      source: 'mail', action, level: 'high', errors_only: String(traces++ > 0) })
    return route.fulfill({ json: { ...history, total: 1, items: [{ ...error,
      original: { connection_id: 4, source: 'mail', actions: [action] } }] } })
  })
  await mount(page, 'app/dream/components/EventPanel.vue', { props: { editable: false }, dark: true })
  await expect(page.getByText('Failed', { exact: true })).toBeVisible()
  await expect(page.getByText('Connection 7', { exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: /Retry|Suspend|Publish|Edit rule|Add rule|Remove rule/ })).toHaveCount(0)
  await page.screenshot({ path: testInfo.outputPath('monitor.png'), fullPage: true })
  expect(requests).toBe(0)
  await page.getByRole('button', { name: 'Delivery statistics' }).press('Enter')
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByRole('alert')).toBeVisible()
  await dialog.getByRole('button', { name: 'Refresh', exact: true }).click()
  await expect(dialog.getByText(/mail.watch/)).toBeVisible()
  await expect(dialog.getByText(/420 ms.*970 ms/).first()).toBeVisible()
  await dialog.getByText(/Storage including indexes/).click()
  await expect(dialog.getByText('Occurrences', { exact: true })).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('statistics-mobile.png') })
  expect(traces).toBe(0)
  await dialog.getByRole('button', { name: /View branch deliveries/ }).press('Enter')
  const trace = page.getByRole('dialog', { name: 'Related deliveries' })
  await expect(trace.getByText(/Connection 4/)).toBeVisible()
  await expect(trace.getByText(/Connection 7/)).toHaveCount(0)
  await expect(trace.getByRole('button', { name: /Retry/ })).toHaveCount(0)
  await trace.getByRole('switch', { name: 'Errors only' }).click()
  await expect(trace.getByText(/Connection 4/)).toBeVisible()
  expect(traces).toBe(2)
  await page.screenshot({ path: testInfo.outputPath('trace-mobile.png') })
  await page.keyboard.press('Escape')
  await expect(trace).toHaveCount(0)
  await expect(dialog.getByText('Occurrences', { exact: true })).toBeVisible()
  await dialog.getByRole('button', { name: 'Refresh', exact: true }).click()
  await expect(page.getByText('Registry access unavailable.')).toBeVisible()
  await expect(dialog).toHaveCount(0)
  await expect(page.getByText(/mail.watch/)).toHaveCount(0)
})

test('closing a pending report preserves the search and reopening reads the current page', async ({ page }, testInfo) => {
  await page.route('**/api/dream/events', route => route.fulfill({ json: snapshot }))
  await page.route('**/api/dream/events/deliveries?*', route => route.fulfill({ json: history }))
  const first = Promise.withResolvers()
  const release = Promise.withResolvers()
  let calls = 0
  await page.route('**/api/dream/events/diagnostics?*', async route => {
    const url = new URL(route.request().url())
    const number = Number(url.searchParams.get('page'))
    expect(url.searchParams.get('page_size')).toBe('50')
    if (++calls === 1) {
      first.resolve()
      await release.promise
      return route.fulfill({ status: 403, json: {} })
    }
    if (calls === 2) return route.fulfill({ json: diagnostics })
    const metrics = { ...idle, total: 1, ready: 1, oldest_ready_seconds: 17 }
    const items = Array.from({ length: number === 1 ? 50 : 1 }, (_, index) => ({
      rule_key: 'sample.' + ((number - 1) * 50 + index + 1), event_type: event, source: 'mail', level: 'high', action, metrics,
    }))
    return route.fulfill({ json: { ...diagnostics, page: number, total: 51, items,
      queue: { ...diagnostics.queue, high: { ...metrics, total: 51, ready: 51 } } } })
  })
  await mount(page, 'app/dream/components/EventPanel.vue', { props: { editable: true }, locale: 'fr' })
  const search = page.getByRole('textbox', { name: /Rechercher parmi/ })
  await search.fill(initial.key)
  const open = page.getByRole('button', { name: 'Statistiques de livraison' })
  const dialog = page.getByRole('dialog')
  await open.click()
  await first.promise
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)
  await open.click()
  await expect(dialog.getByText('Aucune livraison différée.')).toBeVisible()
  release.resolve()
  await dialog.getByRole('button', { name: 'Actualiser' }).click()
  await expect(dialog.getByText(/sample\.1 ·/)).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('statistics.png') })
  await dialog.getByRole('navigation').getByRole('button', { name: '2', exact: true }).click()
  await expect(dialog.getByText(/sample\.51 ·/)).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(search).toHaveValue(initial.key)
  await open.click()
  await expect(dialog.getByText(/sample\.1 ·/)).toBeVisible()
})

test('a failed delivery outside the current page can be found and retried without its sibling', async ({ page }) => {
  const retries = []
  const failed = {
    id: 'target', occurrence_id: 'pair', event_type: event, rule_key: initial.key, attempts: 1,
    ruleset_id: 2, source: 'mail', action, level: 'high', status: 'error', updated_at: '2026-01-01T00:00:00Z',
    original: { connection_id: 7, source: 'mail', actions: [action] },
  }
  const sibling = { ...failed, id: 'sibling', rule_key: 'mail.sibling', status: 'success' }
  await page.route('**/api/dream/events', route => route.fulfill({ json: snapshot }))
  await page.route('**/api/dream/events/deliveries?*', route => route.fulfill({ json: {
    ...history, total: 51, queue: { high: { ...idle, total: 51, errors: retries.length ? 0 : 1 } },
    items: Array.from({ length: 50 }, (_, i) => ({ ...sibling, id: 'row-' + i, occurrence_id: 'other-' + i })),
  } }))
  await page.route('**/api/dream/events/trace?*', route => {
    const params = new URL(route.request().url()).searchParams
    const rule = params.get('rule_key')
    if (rule) {
      expect(rule).toBe(initial.key)
      expect(params.get('event_type')).toBe(event)
    } else {
      expect(params.get('errors_only')).toBe('true')
    }
    return route.fulfill({ json: { ...history, total: 1, items: [{ ...failed, status: retries.length ? 'pending' : 'error' }] } })
  })
  await page.route('**/api/dream/events/deliveries/*/retry', route => {
    retries.push(route.request().url().split('/').at(-2))
    return route.fulfill({ json: {} })
  })
  await mount(page, 'app/dream/components/EventPanel.vue', { props: { editable: true } })
  const search = page.getByRole('textbox', { name: /Search .* events/ })
  await search.fill(initial.key)
  await expect(page.getByRole('button', { name: /Retry/ })).toHaveCount(0)
  await page.getByRole('button', { name: 'Failed deliveries', exact: true }).click()
  const trace = page.getByRole('dialog', { name: 'Related deliveries' })
  const retry = trace.getByRole('button', { name: /Retry mail.watch/ })
  await retry.press('Enter')
  const confirm = page.getByRole('button', { name: 'Retry', exact: true })
  await expect(confirm).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(confirm).toHaveCount(0)
  expect(retries).toEqual([])
  await retry.click()
  await expect(confirm).toBeFocused()
  await confirm.press('Enter')
  await expect(trace).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Failed deliveries', exact: true })).toHaveCount(0)
  await expect(search).toHaveValue(initial.key)
  expect(retries).toEqual(['target'])
  await page.getByRole('button', { name: /View rule deliveries mail.watch/ }).click()
  await expect(trace.getByText(/occurrence.*pair/i)).toBeVisible()
  await expect(trace.getByRole('button', { name: /Retry/ })).toHaveCount(0)
})

const date = '2026-01-02T00:00:00Z'
const receipt = id => ({ id, subject_id: 'subject-' + id, subject_kind: 'document', subject_preview: 'Preview ' + id,
  status: 'success', mechanism_key: 'memory.document_structure', attempts: 1, created_at: date, updated_at: date,
  agent_id: null, llm_calls: [], result_count: 0, cost: 0, prepared_payload: null })
const overview = {
  runtime: { status: 'stopped', phase: 'stopped', reason: 'not_started', worker_running: false,
    cycle_count: 0, last_cycle_at: null, next_cycle_at: null },
  total_operations: 2, completed_operations: 2, pending_operations: 0, terminal_work_items: 0,
  unscanned_work_items: 0, running_receipts: 0, retry_receipts: 0, successful_receipts: 2,
  error_receipts: 0, memories_created: 0, memories_linked: 0, total_cost: 0, mechanisms: [],
}

test('Dream refreshes visible history and affected receipts, with a full catch-up on return or reconnect', async ({ page }) => {
  await page.clock.install()
  let summaries = 0, lists = 0, details = 0
  await page.route('**/api/dream/overview', route => {
    summaries++
    return route.fulfill({ json: overview })
  })
  await page.route('**/api/dream/receipts?*', route => route.fulfill({ json: {
    ...history, total: 1, items: [{ ...receipt('current'), subject_preview: 'Snapshot ' + ++lists }],
  } }))
  await page.route('**/api/dream/receipts/current', route => route.fulfill({ json: {
    ...receipt('current'), subject_id: 'Subject revision ' + ++details,
  } }))
  const notify = async (...ids) => {
    await page.evaluate(async ids => {
      for (const id of ids) await window.testApp.emitSocket('dream.update', { data: { scope: 'receipt', id } })
    }, ids)
    await page.clock.fastForward(300)
  }
  const visibility = hidden => page.evaluate(hidden => {
    Object.defineProperty(document, 'hidden', { configurable: true, value: hidden })
    document.dispatchEvent(new Event('visibilitychange'))
  }, hidden)
  await mount(page, 'app/dream/pages/index.vue', {
    route: '/dream', privileges: ['DREAM_ACCESS', 'AGENT_MANAGE_ALL'],
  })
  await expect(page.getByRole('button', { name: /Errors/ })).toBeVisible()
  await notify('first', 'second')
  await expect.poll(() => summaries).toBe(2)
  expect(lists).toBe(0)
  await page.getByRole('tab', { name: 'History', exact: true }).click()
  await page.getByText('Snapshot 1', { exact: true }).click()
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByText('Subject revision 1')).toBeVisible()
  await notify('another')
  await expect(page.getByText('Snapshot 2', { exact: true })).toHaveCount(1)
  expect([summaries, lists, details]).toEqual([3, 2, 1])
  await notify('current', 'another')
  await expect(dialog.getByText('Subject revision 2')).toBeVisible()
  await visibility(true)
  await notify('current')
  await notify('another')
  expect([summaries, lists, details]).toEqual([4, 3, 2])
  await visibility(false)
  await expect(dialog.getByText('Subject revision 3')).toBeVisible()
  await page.evaluate(() => window.testApp.emitSocket('connect'))
  await page.clock.fastForward(300)
  await expect(dialog.getByText('Subject revision 4')).toBeVisible()
  expect([summaries, lists, details]).toEqual([6, 5, 4])
})

test('a Dream history filter supersedes a slow page without rereading the overview', async ({ page }) => {
  let summaries = 0
  const second = Promise.withResolvers()
  const release = Promise.withResolvers()
  await page.route('**/api/dream/overview', route => {
    summaries++
    return route.fulfill({ json: overview })
  })
  await page.route('**/api/dream/receipts?*', async route => {
    const params = new URL(route.request().url()).searchParams
    const number = Number(params.get('page'))
    const status = params.get('status') ?? 'all'
    if (number === 2) { second.resolve(); await release.promise }
    return route.fulfill({ json: { ...history, page: number, total: 51, items: [receipt(status + '-' + number)] } })
  })
  await mount(page, 'app/dream/pages/index.vue', {
    route: '/dream', privileges: ['DREAM_ACCESS', 'AGENT_MANAGE_ALL'],
  })
  await page.getByRole('tab', { name: 'History', exact: true }).click()
  await expect(page.getByText('Preview all-1', { exact: true })).toBeVisible()
  try {
    await page.getByRole('button', { name: 'Next page', exact: true }).click()
    await second.promise
    await page.getByRole('combobox', { name: 'Status', exact: true }).click()
    await page.getByRole('option', { name: 'Success', exact: true }).click()
    await expect(page.getByText('Preview success-1', { exact: true })).toBeVisible()
  } finally { release.resolve() }
  expect(summaries).toBe(1)
  await expect(page.getByText('Preview all-2', { exact: true })).toHaveCount(0)
})

test('a late source receipt cannot replace the next receipt opened from Events', async ({ page }) => {
  const links = ['earlier', 'current'].map(key => ({
    id: 'delivery-' + key, occurrence_id: 'occurrence-' + key, dream_receipt_id: key, event_type: 'dream.run.started',
    rule_key: key, source: 'dream', level: 'normal', action, attempts: 1, ruleset_id: 1, status: 'success', updated_at: date,
  }))
  await page.route('**/api/dream/overview', route => route.fulfill({ json: overview }))
  await page.route('**/api/dream/receipts?*', route => route.fulfill({ json: { ...history, total: 2, items: links.map(item => receipt(item.dream_receipt_id)) } }))
  await page.route('**/api/dream/events', route => route.fulfill({ json: snapshot }))
  await page.route('**/api/dream/events/deliveries?*', route => route.fulfill({ json: { ...history, total: 2, items: links } }))
  await page.route('**/api/dream/events/trace?*', route => {
    const params = new URL(route.request().url()).searchParams
    expect(params.get('receipt_id')).toBe('current')
    return route.fulfill({ json: { ...history, total: 1, items: [{ ...links[1], original: null }] } })
  })
  const first = Promise.withResolvers()
  const release = Promise.withResolvers()
  await page.route('**/api/dream/receipts/earlier', async route => {
    first.resolve()
    await release.promise
    await route.fulfill({ json: receipt('earlier') })
  })
  await page.route('**/api/dream/receipts/current', route => route.fulfill({ json: receipt('current') }))
  await mount(page, 'app/dream/pages/index.vue', {
    route: '/dream', privileges: ['DREAM_ACCESS', 'DREAM_CONFIG_ACCESS', 'AGENT_MANAGE_ALL'],
  })
  await page.getByRole('tab', { name: 'Events', exact: true }).click()
  const search = page.getByRole('textbox', { name: /Search .* events/ })
  await search.fill(initial.key)
  const dialog = page.getByRole('dialog')
  await page.getByRole('button', { name: /Open Dream receipt earlier/ }).press('Enter')
  await first.promise
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)
  await page.getByRole('button', { name: /Open Dream receipt current/ }).click()
  await expect(dialog.getByText('subject-current')).toBeVisible()
  const late = page.waitForResponse('**/api/dream/receipts/earlier')
  release.resolve()
  await (await late).finished()
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  await expect(dialog.getByText('subject-current')).toBeVisible()
  await dialog.getByRole('button', { name: 'View receipt deliveries' }).press('Enter')
  const trace = page.getByRole('dialog', { name: 'Related deliveries' })
  await expect(trace.getByText(/occurrence-current/)).toBeVisible()
  await expect(trace.getByText(/occurrence-earlier/)).toHaveCount(0)
  await expect(trace.getByText('Original rule details unavailable.')).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(trace).toHaveCount(0)
  await expect(dialog.getByText('subject-current')).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(search).toHaveValue(initial.key)
  // The token still opens the receipt, but the role has just lost access to rules.
  await page.route('**/api/dream/events/trace?*', route => route.fulfill({ status: 403, json: {} }))
  await page.getByRole('button', { name: /Open Dream receipt current/ }).click()
  await dialog.getByRole('button', { name: 'View receipt deliveries' }).press('Enter')
  await expect(dialog).toHaveCount(0)
  await expect(page.getByText('Registry access unavailable.')).toBeVisible()
  await expect(page.getByText(initial.key, { exact: true })).toHaveCount(0)
  await expect(page.getByRole('button', { name: /Open Dream receipt current/ })).toHaveCount(0)

  // Losing monitoring itself also invalidates the loaded registry and the
  // receipt summaries. A delayed privilege refresh cannot leave either visible.
  await page.getByRole('tab', { name: 'Events', exact: true }).click()
  await page.route('**/api/dream/receipts/current', route => route.fulfill({ status: 403, json: {} }))
  const refusal = page.waitForResponse(response => response.url().endsWith('/dream/receipts/current') && response.status() === 403)
  await page.getByRole('button', { name: /Open Dream receipt current/ }).click()
  await refusal
  await expect(page.getByRole('button', { name: /Open Dream receipt current/ })).toHaveCount(0)
  await expect(page.getByText(initial.key, { exact: true })).toHaveCount(0)
  await expect(page.getByText('You no longer have access to Dream monitoring.')).toBeVisible()
  await expect(page.getByRole('tab', { name: 'Events', exact: true })).toHaveCount(0)
  await page.getByRole('tab', { name: 'History', exact: true }).click()
  await expect(page.getByRole('table')).toBeVisible()
  await expect(page.getByText('Preview current', { exact: true })).toHaveCount(0)
  await page.getByRole('button', { name: 'Retry', exact: true }).click()
  await expect(page.getByText('Preview current', { exact: true })).toBeVisible()
  await expect(page.getByRole('tab', { name: 'Events', exact: true })).toBeVisible()
})
