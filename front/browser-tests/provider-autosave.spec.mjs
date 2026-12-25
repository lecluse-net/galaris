import { test, expect, mount, jsonRoute, setPrivileges } from './fixtures.mjs'

async function setup(page, overrides = {}, catalogOverrides = {}, users = [], inShell = false) {
  let provider = {
    id: 31, name: 'Synthetic connection', provider_type: 'openai_compatible',
    base_url: 'https://provider.example.invalid', is_active: false,
    api_key_configured: false, configuration: {}, ...overrides,
  }
  const item = {
    key: 'synthetic', code: 'synthetic', display_name: provider.name,
    provider_type: provider.provider_type, auth_type: 'api_key',
    api_key_required: true, default_base_url: provider.base_url,
    icon: 'dns', color: 'primary', capabilities: ['chat'],
    configuration_fields: [{ key: 'region', label: 'Region', required: true }],
    supports_model_management: false, is_custom: false, ...catalogOverrides,
  }
  const other = { ...item, key: 'other', code: 'other', display_name: 'Other synthetic connection', connection: null }
  const writes = []
  const reads = { providers: 0, catalogue: 0 }
  const controls = { beforeSave: null, failSave: false, removed: false, sharedLimit: item.chatgpt_max_concurrent_calls }
  await page.route('**/api/llm-providers', route => { reads.providers++; return route.fulfill({ json: [provider] }) })
  await page.route('**/api/llm-providers/catalog', route => {
    reads.catalogue++
    return route.fulfill({ json: { items: [{
      ...item, connection: controls.removed ? null : provider, chatgpt_max_concurrent_calls: controls.sharedLimit,
    }, other], users, active_user_count: 1 } })
  })
  await jsonRoute(page, '**/api/llm-providers/llms', [])
  await jsonRoute(page, '**/api/llm-providers/31/resources?*', { models: [] })
  const persist = async route => {
    const data = route.request().postDataJSON()
    writes.push(data)
    if (controls.beforeSave) await controls.beforeSave(data)
    if (controls.failSave) return route.fulfill({ status: 503, json: { detail: 'Synthetic save unavailable' } })
    controls.removed = false
    provider = { ...provider, ...data }
    if (Object.hasOwn(data, 'api_key')) provider.api_key_configured = Boolean(data.api_key)
    if (Object.hasOwn(data, 'management_api_key')) provider.management_api_key_configured = Boolean(data.management_api_key)
    delete provider.api_key
    delete provider.management_api_key
    await route.fulfill({ json: provider })
  }
  await page.route('**/api/llm-providers/31', route => route.request().method() === 'PUT'
    ? persist(route) : route.fulfill({ json: provider }))
  await page.route(`**/api/llm-providers/catalog/${item.code}`, persist)
  await mount(page, inShell ? 'app/llm/pages/index.vue' : 'app/llm/components/ProviderWorkspace.vue', {
    privileges: ['LLM_PROVIDER_EDIT'], ...(inShell ? { shell: true, route: '/llm?tab=providers' } : {}),
  })
  const panel = page.locator('.provider-config-panel')
  await expect(panel.getByText(item.display_name, { exact: true })).toBeVisible()
  if (item.configuration_fields.some(field => field.label === 'Region')) {
    await expect(panel.getByRole('textbox', { name: 'Region', exact: true })).toHaveValue(provider.configuration.region || '')
  }
  return { panel, reads, writes, controls, read: () => provider }
}

for (const custom of [false, true]) {
  test(`provider concurrency saves zero, survives reopening and rejects invalid input (custom: ${custom})`, async ({ page }) => {
    const { panel, reads, writes, read } = await setup(page, {
      is_active: true, api_key_configured: true, max_concurrent_calls: custom ? 1 : 10,
      configuration: { region: 'synthetic-region' },
    }, custom ? { key: 'custom:31', code: null, is_custom: true,
      auth_type: 'optional_api_key', api_key_required: false } : {})
    const limit = panel.getByRole('spinbutton', { name: 'Maximum concurrent calls', exact: true })
    await expect(limit).toHaveValue(custom ? '1' : '10')
    await limit.fill('0')
    await expect.poll(() => read().max_concurrent_calls).toBe(0)
    expect(writes.at(-1).max_concurrent_calls).toBe(0)
    await page.locator('.provider-list-panel').getByText('Other synthetic connection', { exact: true }).click()
    await page.locator('.provider-list-panel').getByText('Synthetic connection', { exact: true }).click()
    await expect(limit).toHaveValue('0')
    const before = writes.length
    await limit.fill('-1')
    await limit.blur()
    await expect(panel.getByText('Enter a non-negative integer.', { exact: true })).toBeVisible()
    expect(writes).toHaveLength(before)
    await limit.fill('2')
    await expect.poll(() => read().max_concurrent_calls).toBe(2)
    expect(reads.providers).toBe(0)
    if (!custom) expect(reads.catalogue).toBe(1)
  })
}

for (const width of [1440, 390]) {
  test(`optional management keys save, reopen, replace and clear at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 1100 })
    const { panel, writes, read } = await setup(page, {
      api_key_configured: true, management_api_key_configured: false, configuration: { region: 'synthetic-region' },
    }, {
      code: 'openrouter', display_name: 'OpenRouter', supports_management_key: true,
      management_key_url: 'https://openrouter.ai/settings/management-keys',
    })
    const key = panel.getByLabel('Management key (optional)', { exact: true })
    const inferenceKey = panel.getByLabel('Token / API key', { exact: true })
    await expect(key).toHaveValue('')
    await expect(key).toHaveAttribute('type', 'password')
    await expect(inferenceKey).toHaveValue('')
    await expect(inferenceKey).toHaveAttribute('type', 'password')
    await expect(inferenceKey).toHaveAttribute('placeholder', '**********')
    await expect(panel.getByText('Token / API key', { exact: true })).toBeVisible()
    await expect(panel.getByText('Management key (optional)', { exact: true })).toBeVisible()
    await expect(panel.getByText(/Reads remaining account credits and usage/)).toBeVisible()
    await expect(panel.getByRole('link', { name: 'Create a management key on OpenRouter' }))
      .toHaveAttribute('href', 'https://openrouter.ai/settings/management-keys')
    await panel.getByRole('switch').click()
    await expect.poll(() => writes.length).toBe(1)
    expect(writes[0]).not.toHaveProperty('management_api_key')
    await key.fill('synthetic-management-key')
    await expect(key).toHaveAttribute('type', 'password')
    await expect.poll(() => read().management_api_key_configured).toBe(true)
    expect(writes.at(-1).management_api_key).toBe('synthetic-management-key')
    expect(writes.at(-1)).not.toHaveProperty('api_key')
    await page.locator('.provider-list-panel').getByText('Other synthetic connection', { exact: true }).click()
    await page.locator('.provider-list-panel').getByText('OpenRouter', { exact: true }).click()
    await expect(key).toHaveValue('')
    await expect(inferenceKey).toHaveValue('')
    await expect(inferenceKey).toHaveAttribute('type', 'password')
    await expect(key).toHaveAttribute('placeholder', '**********')
    await expect(panel.getByText('Management key (optional)', { exact: true })).toBeVisible()
    await expect(panel.getByText(/A management key is stored and encrypted/)).toBeVisible()
    await panel.getByRole('textbox', { name: 'Region', exact: true }).fill('changed-region')
    await expect.poll(() => read().configuration.region).toBe('changed-region')
    expect(writes.at(-1)).not.toHaveProperty('management_api_key')
    await key.fill('synthetic-replacement-key')
    await expect.poll(() => writes.at(-1).management_api_key).toBe('synthetic-replacement-key')
    await panel.getByRole('button', { name: 'Remove management key', exact: true }).click()
    await page.getByRole('dialog').getByRole('button', { name: 'Delete', exact: true }).click()
    await expect.poll(() => read().management_api_key_configured).toBe(false)
    expect(writes.at(-1).management_api_key).toBeNull()
    expect(read().api_key_configured).toBe(true)
  })

  test(`autosave requires active complete settings and always saves deactivation at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 1100 })
    const { panel, writes, read } = await setup(page)
    const region = panel.getByRole('textbox', { name: 'Region', exact: true })
    const token = panel.getByLabel('Token / API key', { exact: true })
    await expect(token).toHaveAttribute('type', 'password')
    await region.fill('synthetic-region')
    expect(writes).toHaveLength(0)
    await panel.getByRole('switch').click()
    expect(writes).toHaveLength(0)
    await token.fill('synthetic-token')
    await expect.poll(() => read().is_active).toBe(true)
    await expect.poll(() => writes.length).toBe(1)
    await expect(token).toHaveValue('synthetic-token')
    await expect(token).toHaveAttribute('type', 'password')
    await region.fill('')
    await panel.getByRole('switch').click()
    await expect.poll(() => read().is_active).toBe(false)
    expect(writes.at(-1).configuration.region).toBe('')
    await page.locator('.provider-list-panel').getByText('Other synthetic connection', { exact: true }).click()
    await page.locator('.provider-list-panel').getByText('Synthetic connection', { exact: true }).click()
    await expect(panel.getByRole('switch')).not.toBeChecked()
    await expect(token).toHaveValue('')
    await expect(region).toHaveValue('')
  })
}

for (const custom of [false, true]) {
  test(`stored API keys can be removed and replaced without revealing them (custom: ${custom})`, async ({ page }) => {
    const { panel, writes, controls, read } = await setup(page, {
      is_active: true, api_key_configured: true, configuration: { region: 'initial-region' },
    }, custom ? { key: 'custom:31', code: null, is_custom: true,
      auth_type: 'optional_api_key', api_key_required: false } : {})
    const key = panel.getByLabel('Token / API key', { exact: true })
    const remove = panel.getByRole('button', { name: 'Remove API key', exact: true })
    await expect(key).toHaveValue('')
    await expect(key).toHaveAttribute('placeholder', '**********')
    await expect(panel.getByText('Token / API key', { exact: true })).toBeVisible()
    await remove.click()
    await expect(page.getByRole('dialog')).toBeVisible()
    await page.locator('.q-dialog__backdrop').click({ position: { x: 5, y: 5 } })
    await expect(page.getByRole('dialog')).toHaveCount(0)
    expect(writes).toHaveLength(0)
    controls.failSave = true
    await remove.click()
    await page.getByRole('dialog').getByRole('button', { name: 'Delete', exact: true }).click()
    await expect(page.getByText('Synthetic save unavailable', { exact: true })).toBeVisible()
    expect(read().api_key_configured).toBe(true)
    expect(writes.at(-1)).toMatchObject({ api_key: null, is_active: custom })
    controls.failSave = false
    await panel.getByRole('button', { name: 'Save', exact: true }).click()
    await expect.poll(() => read().api_key_configured).toBe(false)
    expect(read().is_active).toBe(custom)
    await expect(remove).toHaveCount(0)
    await expect(key).toHaveValue('')
    await key.fill('synthetic-new-key')
    if (!custom) await panel.getByRole('button', { name: 'Save', exact: true }).click()
    await expect.poll(() => read().api_key_configured).toBe(true)
    await expect(key).toHaveAttribute('type', 'password')
    await page.locator('.provider-list-panel').getByText('Other synthetic connection', { exact: true }).click()
    await page.locator('.provider-list-panel').getByText('Synthetic connection', { exact: true }).click()
    await expect(key).toHaveValue('')
    await expect(key).toHaveAttribute('placeholder', '**********')
    expect(writes.at(-1).api_key).toBe('synthetic-new-key')
  })
}

test('successful tests save inactive drafts; failed and obsolete tests do not', async ({ page }) => {
  const { panel, writes } = await setup(page)
  let success = false
  let releaseTest
  let holdTest = false
  await page.route('**/api/llm-providers/test', async route => {
    if (holdTest) await new Promise(resolve => { releaseTest = resolve })
    await route.fulfill({ json: {
      success, models_count: 2, provider_name: 'Synthetic connection', message: 'Synthetic test result',
    } })
  })
  await panel.getByRole('textbox', { name: 'Region', exact: true }).fill('tested-region')
  await panel.getByLabel('Token / API key', { exact: true }).fill('synthetic-token')
  const testButton = panel.getByRole('button', { name: 'Test connection', exact: true })
  await testButton.click()
  await expect(panel.getByText('Synthetic test result')).toBeVisible()
  expect(writes).toHaveLength(0)
  success = true
  await testButton.click()
  await expect.poll(() => writes.length).toBe(1)
  expect(writes[0]).toMatchObject({ is_active: false, api_key: 'synthetic-token', configuration: { region: 'tested-region' } })
  await expect(panel.getByText(/2 models available/)).toBeVisible()
  holdTest = true
  await testButton.click()
  await expect.poll(() => Boolean(releaseTest)).toBe(true)
  await panel.getByRole('textbox', { name: 'Region', exact: true }).fill('newer-region')
  const response = page.waitForResponse('**/api/llm-providers/test')
  releaseTest()
  await response
  await expect(testButton).toBeEnabled()
  expect(writes).toHaveLength(1)
  await expect(panel.getByRole('textbox', { name: 'Region', exact: true })).toHaveValue('newer-region')
})

for (const navigate of [false, true]) {
test(`pending saves preserve newer edits (navigate: ${navigate})`, async ({ page }) => {
  const { panel, writes, controls, read } = await setup(page, {
    is_active: true, api_key_configured: true, configuration: { region: 'initial-region' },
  })
  let releaseSave
  controls.beforeSave = () => new Promise(resolve => { releaseSave = resolve })
  const region = panel.getByRole('textbox', { name: 'Region', exact: true })
  await region.fill('first-region')
  await expect.poll(() => Boolean(releaseSave)).toBe(true)
  await region.fill('latest-region')
  if (navigate) await page.locator('.provider-list-panel').getByText('Other synthetic connection', { exact: true }).click()
  controls.beforeSave = null
  releaseSave()
  await expect.poll(() => read().configuration.region).toBe('latest-region')
  expect(writes.map(value => value.configuration.region)).toEqual(['first-region', 'latest-region'])
  expect(writes.every(value => !('api_key' in value))).toBe(true)
  if (navigate) {
    await expect(panel.getByText('Other synthetic connection', { exact: true })).toBeVisible()
    await expect(region).toHaveValue('')
    await page.locator('.provider-list-panel').getByText('Synthetic connection', { exact: true }).click()
  }
  await expect(region).toHaveValue('latest-region')
})
}

test('custom providers with optional keys wait for their name and URL', async ({ page }) => {
  await page.setViewportSize({ width: 1000, height: 1100 })
  await mount(page, 'app/llm/components/ProviderConfigPanel.vue', {
    privileges: ['LLM_PROVIDER_EDIT'], props: {
      item: {
        key: 'custom:32', code: null, display_name: 'Synthetic custom connection',
        provider_type: 'openai_compatible', auth_type: 'optional_api_key', api_key_required: false,
        is_custom: true, default_base_url: '', configuration_fields: [], connection: null,
      },
      detail: null, users: [], activeUserCount: 1,
    },
  })
  const saves = () => page.evaluate(() => window.testApp.events.filter(event => event.name === 'auto-save').map(event => event.value))
  await expect(page.getByLabel('Token / API key', { exact: true })).toHaveAttribute('type', 'password')
  await page.getByRole('switch').click()
  expect(await saves()).toEqual([])
  await page.getByRole('textbox', { name: 'API URL *', exact: true }).fill('https://synthetic.example.invalid')
  await expect.poll(saves).toMatchObject([{ is_active: true }])
  expect((await saves())[0].api_key).toBeUndefined()
  await page.getByRole('textbox', { name: /Provider name/ }).fill('')
  expect(await saves()).toHaveLength(1)
  await page.getByRole('switch').focus()
  await page.keyboard.press('Space')
  await expect.poll(saves).toMatchObject([{ is_active: true }, { is_active: false, name: '' }])
})

test('rapid deactivation and reactivation keep the latest toggle while earlier saves complete', async ({ page }) => {
  const { panel, controls, read } = await setup(page, {
    is_active: true, api_key_configured: true, configuration: { region: 'initial-region' },
  })
  const releases = []
  controls.beforeSave = () => new Promise(resolve => { releases.push(resolve) })
  const toggle = panel.getByRole('switch')
  await toggle.click()
  await expect.poll(() => releases.length).toBe(1)
  await toggle.click()
  releases[0]()
  await expect.poll(() => releases.length).toBe(2)
  await expect(toggle).toBeChecked()
  releases[1]()
  await expect.poll(() => read().is_active).toBe(true)
  await expect(toggle).toBeChecked()
})

test('an incomplete subscription can be disabled without acknowledging its terms', async ({ page }) => {
  await page.setViewportSize({ width: 1000, height: 1100 })
  await mount(page, 'app/llm/components/ProviderConfigPanel.vue', {
    privileges: ['LLM_PROVIDER_EDIT'], props: {
      item: {
        key: 'openai-chatgpt', code: 'openai-chatgpt', display_name: 'Synthetic subscription',
        provider_type: 'openai_compatible', auth_type: 'oauth_device', is_custom: false,
        default_base_url: 'https://synthetic.example.invalid', configuration_fields: [],
        connection: { id: 31, is_active: true, user_id: 1, subscription_acknowledged: false, oauth_connected: false },
      },
      detail: null, users: [{ id: 1, label: 'Synthetic owner' }], activeUserCount: 1,
    },
  })
  await page.getByRole('switch').click()
  await expect.poll(() => page.evaluate(() => window.testApp.events.filter(event => event.name === 'set-chatgpt-active').map(event => event.args)))
    .toEqual([[31, false]])
})

test('connecting and disconnecting updates the provider catalogue without rereading it', async ({ page }) => {
  await page.setViewportSize({ width: 1100, height: 1100 })
  const { panel, reads, read } = await setup(page, {
    is_active: true, configuration: { region: 'synthetic-region' }, oauth_connected: false,
  }, { auth_type: 'oauth_device' })
  await jsonRoute(page, '**/api/llm-providers/31/oauth/device', {
    verification_uri: 'https://provider.example.invalid/activate', user_code: 'TEST-CODE',
    device_auth_id: 'synthetic-login', interval: 1, expires_in: 60,
  })
  await page.route('**/api/llm-providers/31/oauth/device/poll', route => {
    read().oauth_connected = true
    return route.fulfill({ json: { status: 'connected', oauth_connected: true } })
  })
  await page.route('**/api/llm-providers/31/oauth', route => {
    expect(route.request().method()).toBe('DELETE')
    read().oauth_connected = false
    return route.fulfill({ status: 204 })
  })
  await panel.getByRole('button', { name: 'Connect account', exact: true }).click()
  const disconnect = panel.getByRole('button', { name: 'Disconnect account', exact: true })
  await expect(disconnect).toBeVisible()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await disconnect.click()
  await expect(panel.getByRole('button', { name: 'Connect account', exact: true })).toBeVisible()
  expect(reads).toEqual({ providers: 0, catalogue: 1 })
})

test('ChatGPT cards allow an unassigned connection alongside personal accounts and a shared limit', async ({ page }, testInfo) => {
  await page.setViewportSize({ width: 390, height: 900 })
  const connections = [
    { provider_id: 31, user_id: 1, label: 'Synthetic owner', status: 'connected', is_active: true, oauth_connected: true, updated_at: null },
    { provider_id: 32, user_id: 2, label: 'Synthetic colleague', status: 'not_connected', is_active: false, oauth_connected: false, updated_at: null },
  ]
  await jsonRoute(page, '**/api/llm-providers/31/quota', {
    scope: 'account', checked_at: '2033-05-18T02:00:00Z', windows: [
      { name: 'primary', used_percent: 37, window_seconds: 18000, resets_at: '2033-05-18T03:33:20Z' },
      { name: 'secondary', used_percent: 12, window_seconds: 604800, resets_at: '2033-05-24T05:30:00Z' },
      { name: 'credits', unit: 'credits', remaining: 125.5 },
    ],
  })
  await page.route(/\/api\/llm-providers\/(32|33|34)\/quota$/, route => route.fulfill({ json: {
    scope: 'account', checked_at: '2033-05-18T02:00:00Z', windows: [
      { name: 'primary', used_percent: route.request().url().includes('/32/') ? 64 : 18, window_seconds: 18000 },
    ],
  } }))
  const { panel, reads, writes, controls } = await setup(page, {
    name: 'ChatGPT', user_id: 1, is_active: true, configuration: { region: 'synthetic-region' },
    subscription_acknowledged: true, oauth_connected: true,
  }, {
    code: 'openai-chatgpt', auth_type: 'oauth_device', chatgpt_connections: connections, chatgpt_max_concurrent_calls: 10,
    configuration_fields: [], supports_quota: true,
  }, [{ id: 1, label: 'Synthetic owner' }, { id: 2, label: 'Synthetic colleague' }, { id: 3, label: 'Synthetic assignee' }], true)
  const drawer = page.locator('.q-drawer__backdrop')
  if (await drawer.isVisible()) await drawer.click({ position: { x: 380, y: 200 } })
  const cards = panel.getByRole('region', { name: 'ChatGPT connections' })
  const colleague = cards.getByRole('article', { name: 'Synthetic colleague' })
  const own = cards.getByRole('article', { name: 'Synthetic owner' })
  const add = cards.getByRole('button', { name: 'Add a connection' })
  await expect(add).toBeEnabled()
  await expect(colleague.getByText('Not connected', { exact: true })).toBeVisible()
  await page.route('**/api/llm-providers/32/oauth/device', route => {
    expect(route.request().postDataJSON()).toEqual({ on_behalf_of: 2 })
    return route.fulfill({ json: {
      verification_uri: 'https://provider.example.invalid/activate', user_code: 'TEST-COLLEAGUE',
      device_auth_id: 'synthetic-colleague', interval: 1, expires_in: 60,
    } })
  })
  await page.route('**/api/llm-providers/32/oauth/device/poll', route => {
    expect(route.request().postDataJSON()).toEqual({
      user_code: 'TEST-COLLEAGUE', device_auth_id: 'synthetic-colleague', on_behalf_of: 2,
    })
    Object.assign(connections[1], { status: 'connected', is_active: true, oauth_connected: true })
    return route.fulfill({ json: { status: 'connected', oauth_connected: true } })
  })
  await colleague.getByRole('button', { name: 'Connect account', exact: true }).click()
  await expect(page.getByRole('dialog').getByText('TEST-COLLEAGUE', { exact: true })).toBeVisible()
  await expect(page.getByRole('dialog').getByText('ChatGPT connection for Synthetic colleague', { exact: true })).toBeVisible()
  await expect(colleague.getByText('Connected', { exact: true })).toBeVisible()
  await expect(colleague.getByText('64% used', { exact: true })).toBeVisible()
  await page.mouse.move(1, 1)
  await expect(page.getByText('Refresh connections', { exact: true })).toBeHidden()
  await own.getByRole('progressbar').first().waitFor()
  await cards.screenshot({ path: testInfo.outputPath('chatgpt-cards-mobile.png') })
  await page.setViewportSize({ width: 1440, height: 900 })
  const desktopCard = panel.locator('.q-scrollarea').getByRole('article', { name: 'Synthetic owner' })
  await expect(desktopCard).toBeVisible()
  const quota = desktopCard.getByRole('region', { name: 'Usage and credits' })
  await quota.screenshot({ path: testInfo.outputPath('chatgpt-quota-desktop-light.png') })
  await page.evaluate(() => window.testApp.dark(true))
  await quota.screenshot({ path: testInfo.outputPath('chatgpt-quota-desktop-dark.png') })

  await page.route('**/api/llm-providers/catalog/openai-chatgpt/concurrency', route => {
    expect(route.request().postDataJSON()).toEqual({ max_concurrent_calls: 3 })
    controls.sharedLimit = 3
    return route.fulfill({ json: { max_concurrent_calls: 3 } })
  })
  const limit = panel.getByRole('spinbutton', { name: 'Concurrent calls', exact: true })
  await expect(cards.getByRole('spinbutton', { name: 'Concurrent calls', exact: true })).toHaveCount(0)
  await limit.fill('3')
  const saveLimit = panel.getByRole('button', { name: 'Save limit', exact: true })
  await saveLimit.click()
  await expect(saveLimit).toBeDisabled()
  expect(writes).toHaveLength(0)

  await page.route('**/api/llm-providers', route => {
    if (route.request().method() !== 'POST') return route.fallback()
    const data = route.request().postDataJSON()
    writes.push(data)
    connections.push({ provider_id: 33, connection_label: data.connection_label, user_id: null, label: null, status: 'not_connected', can_stage_oauth: true,
      is_active: false, oauth_connected: false, updated_at: null })
    return route.fulfill({ status: 201, json: { ...data, id: 33 } })
  })
  await page.route('**/api/llm-providers/33', route => {
    const data = route.request().postDataJSON()
    writes.push(data)
    const id = data.user_id === null ? 34 : 33
    connections[2] = { ...connections[2], connection_label: data.connection_label ?? connections[2].connection_label, provider_id: id, user_id: data.user_id,
      label: data.user_id === null ? null : 'Synthetic assignee' }
    return route.fulfill({ json: { ...data, id } })
  })
  await jsonRoute(page, '**/api/llm-providers/33/oauth/device', {
    verification_uri: 'https://provider.example.invalid/activate', user_code: 'TEST-STAGE',
    device_auth_id: 'synthetic-stage', interval: 1, expires_in: 60,
  })
  await page.route('**/api/llm-providers/33/oauth/device/poll', route => {
    expect(route.request().postDataJSON()).toEqual({ user_code: 'TEST-STAGE', device_auth_id: 'synthetic-stage' })
    Object.assign(connections[2], { status: 'connected', is_active: true, oauth_connected: true })
    return route.fulfill({ json: { status: 'connected', oauth_connected: true } })
  })
  await add.click()
  const draft = cards.getByRole('article', { name: 'New connection' })
  await expect(draft.getByRole('combobox', { name: 'User', exact: true })).toBeVisible()
  expect(writes).toHaveLength(0)
  const connectDraft = draft.getByRole('button', { name: 'Connect account', exact: true })
  const labelField = { name: 'Connection label', exact: true }
  await draft.getByRole('textbox', labelField).fill('Backup')
  await connectDraft.click()
  await expect(page.getByRole('dialog').getByText('TEST-STAGE', { exact: true })).toBeVisible()
  const unassigned = cards.getByRole('article', { name: 'Unassigned connection #33' })
  await expect(unassigned).toBeVisible()
  await expect(unassigned.getByText('Connected', { exact: true })).toBeVisible()
  await expect(unassigned.getByText('18% used', { exact: true })).toBeVisible()
  expect(writes[0]).toMatchObject({ catalog_code: 'openai-chatgpt', user_id: null, subscription_acknowledged: true })
  expect(writes[0]).not.toHaveProperty('max_concurrent_calls')
  await expect(unassigned.getByRole('textbox', labelField)).toHaveValue('Backup')
  await unassigned.getByRole('textbox', labelField).fill('Spare')
  await unassigned.getByRole('combobox', { name: 'User', exact: true }).click()
  await expect(page.getByRole('option', { name: 'Synthetic owner', exact: true })).toBeDisabled()
  await page.getByRole('option', { name: 'Synthetic assignee', exact: true }).click()
  await unassigned.getByRole('button', { name: 'Save', exact: true }).click()
  const assignee = cards.getByRole('article', { name: 'Synthetic assignee' })
  await expect(assignee.getByText('Connected', { exact: true })).toBeVisible()
  expect(writes[1]).toEqual({ user_id: 3, connection_label: 'Spare' })
  await expect(assignee.getByRole('textbox', labelField)).toHaveValue('Spare')
  await assignee.getByRole('button', { name: 'Clear', exact: true }).press('Enter')
  await assignee.getByRole('button', { name: 'Save', exact: true }).click()
  const detached = cards.getByRole('article', { name: 'Unassigned connection #34' })
  await expect(detached.getByText('Connected', { exact: true })).toBeVisible()
  expect(writes[2]).toEqual({ user_id: null })
  await expect(detached.getByRole('textbox', labelField)).toHaveValue('Spare')
  await page.route('**/api/llm-providers/34', route => {
    const data = route.request().postDataJSON()
    expect(data).toEqual({ connection_label: '' })
    connections[2].connection_label = null
    return route.fulfill({ json: { ...connections[2], id: 34 } })
  })
  await detached.getByRole('textbox', labelField).fill('')
  await detached.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(detached.getByRole('button', { name: 'Save', exact: true })).toHaveCount(0)
  await expect(detached.getByText('Connected', { exact: true })).toBeVisible()

  const refreshLimits = detached.getByRole('button', { name: 'Refresh limits' })
  await page.route('**/api/llm-providers/34/quota', route => route.fulfill({
    status: 502, json: { detail: { code: 'codex_quota_unavailable', relogin_required: false } },
  }))
  await refreshLimits.click()
  await expect(detached.getByRole('alert')).toBeVisible()
  await expect(detached.getByText('Connected', { exact: true })).toBeVisible()
  await page.route('**/api/llm-providers/34/quota', route => {
    Object.assign(connections[2], { status: 'not_connected', oauth_connected: false })
    return route.fulfill({ status: 401, json: { detail: { code: 'codex_quota_unavailable', relogin_required: true } } })
  })
  await refreshLimits.click()
  await expect(detached.getByText('Not connected', { exact: true })).toBeVisible()
  await expect(detached.getByRole('button', { name: 'Connect account', exact: true })).toBeEnabled()
  await expect(detached.getByRole('region', { name: 'Usage and credits' })).toHaveCount(0)

  await page.route('**/api/llm-providers/32', route => {
    if (route.request().method() === 'DELETE') {
      connections.splice(1, 1)
      return route.fulfill({ status: 204 })
    }
    if (route.request().method() !== 'PUT') return route.fallback()
    expect(route.request().postDataJSON()).toEqual({ is_active: false })
    Object.assign(connections[1], { status: 'disabled', is_active: false })
    return route.fulfill({ json: { ...connections[1], id: 32 } })
  })
  await colleague.getByRole('switch', { name: 'Connection enabled', exact: true }).click()
  await expect(colleague.getByText('Disabled', { exact: true })).toBeVisible()
  await expect(colleague.getByText('64% used', { exact: true })).toBeVisible()
  await colleague.getByRole('button', { name: 'Delete', exact: true }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete', exact: true }).click()
  await expect(colleague).toHaveCount(0)
  await expect(own.getByText('Connected', { exact: true })).toBeVisible()
  await expect(limit).toHaveValue('3')
  expect(reads.catalogue).toBe(10)
  await expect(add).toBeEnabled()
})

test('save errors preserve input for retry and missing edit privileges prevent autosave', async ({ page }) => {
  const { panel, writes, controls, read } = await setup(page, {
    is_active: true, api_key_configured: true, configuration: { region: 'initial-region' },
  })
  controls.failSave = true
  const region = panel.getByRole('textbox', { name: 'Region', exact: true })
  await region.fill('retry-region')
  await expect(page.getByText('Synthetic save unavailable', { exact: true })).toBeVisible()
  await expect(region).toHaveValue('retry-region')
  controls.failSave = false
  await panel.getByRole('button', { name: 'Save', exact: true }).click()
  await expect.poll(() => read().configuration.region).toBe('retry-region')
  await setPrivileges(page, [])
  await expect(region).toHaveValue('retry-region')
  await region.fill('forbidden-region')
  await expect(panel.getByRole('switch')).toBeDisabled()
  expect(writes).toHaveLength(2)
  await setPrivileges(page, ['LLM_PROVIDER_EDIT'])
  await expect(panel.getByRole('switch')).toBeEnabled()
  await expect(region).toHaveValue('forbidden-region')
  expect(writes).toHaveLength(2)
})
