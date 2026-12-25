import { test, expect, mount, jsonRoute, setPrivileges } from './fixtures.mjs'

const subscription = {
  key: 'openai-chatgpt', code: 'openai-chatgpt', display_name: 'ChatGPT subscription', provider_type: 'openai_compatible', auth_type: 'oauth_device',
  default_base_url: 'https://example.invalid', is_custom: false, configuration_fields: [], connection: { id: 11, user_id: 1, is_active: false, oauth_connected: false },
  chatgpt_connections: [
    { provider_id: 11, user_id: 1, label: 'Alice', status: 'not_connected' },
    { provider_id: 12, user_id: 2, label: 'Bob', status: 'connected' },
  ],
}

for (const locale of ['en', 'fr']) {
test(`ChatGPT consent gates saving and reopens for the signed-in owner (${locale})`, async ({ page }) => {
  await page.setViewportSize({ width: 1000, height: 1100 })
  await mount(page, 'app/llm/components/ProviderConfigPanel.vue', { locale, props: { item: subscription, detail: null, users: [{ id: 1, label: 'Alice' }], activeUserCount: 2 }, privileges: ['LLM_PROVIDER_EDIT'] })
  const save = page.getByRole('button', { name: /^(save|enregistrer)$/i })
  const cards = page.getByRole('region', { name: /ChatGPT connections|Connexions ChatGPT/ })
  const alice = cards.getByRole('article', { name: 'Alice' })
  const bob = cards.getByRole('article', { name: 'Bob' })
  await expect(bob.getByText(/^(Connected|Connecté)$/)).toBeVisible()
  await expect(bob.getByRole('button', { name: /^(Reconnect account|Reconnecter le compte)$/ })).toBeVisible()
  await expect(bob.getByRole('button', { name: /^(Delete|Supprimer)$/ })).toBeVisible()
  const connect = alice.getByRole('button', { name: /^(Connect account|Connecter le compte)$/ })
  await expect(connect).toBeDisabled()
  await expect(save).toBeDisabled()
  const ack = page.getByRole('checkbox')
  await ack.check()
  await expect(connect).toBeEnabled()
  await connect.click()
  await expect.poll(() => page.evaluate(() => window.testApp.events.filter(event => event.name === 'connect-oauth').at(-1)?.value))
    .toMatchObject({ user_id: 1, subscription_acknowledged: true })
  await expect(save).toBeEnabled()
  await save.click()
  await expect.poll(() => page.evaluate(() => window.testApp.events.filter(event => event.name === 'save').at(-1)?.value)).toMatchObject({ user_id: 1, subscription_acknowledged: true, is_active: false })
  await page.evaluate(() => window.testApp.setProps({ detail: { id: 11, user_id: 1, is_active: false, subscription_acknowledged: true } }))
  await expect(ack).toBeChecked()
  // Reopening starts a fresh form and must restore the persisted value.
  await mount(page, 'app/llm/components/ProviderConfigPanel.vue', { locale, props: { item: subscription, detail: { id: 11, user_id: 1, is_active: false, subscription_acknowledged: true }, users: [{ id: 1, label: 'Alice' }], activeUserCount: 2 }, privileges: ['LLM_PROVIDER_EDIT'] })
  await expect(ack).toBeChecked()
  await ack.uncheck()
  await page.evaluate(() => window.testApp.setProps({ detail: { id: 11, user_id: 1, is_active: false, subscription_acknowledged: true } }))
  await expect(ack).not.toBeChecked()
  await expect(save).toBeDisabled()
  await ack.check()
  await expect(save).toBeEnabled()
  await expect(alice).toBeVisible()
  const terms = page.locator('a[href="https://openai.com/policies/sign-in-with-chatgpt-terms/"]')
  await expect(terms).toBeVisible()
  await expect(terms).toHaveAttribute('rel', 'noopener noreferrer')
  await setPrivileges(page, [])
  await expect(connect).toHaveCount(0)
  await expect(bob.getByRole('button')).toHaveCount(0)
})
}

test('a regular user connects and disconnects their ChatGPT account from their profile', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const provider = { id: 9, is_active: true, subscription_acknowledged: true, oauth_connected: false }
  let connection = null
  await page.route('**/api/llm/me/chatgpt', route => {
    if (route.request().method() === 'PUT') {
      expect(route.request().postDataJSON()).toEqual({ subscription_acknowledged: true })
      connection = provider
    }
    return route.fulfill({ contentType: 'application/json', body: JSON.stringify(connection) })
  })
  await jsonRoute(page, '**/api/llm-providers/9/oauth/device', {
    verification_uri: 'https://oauth.example.invalid', user_code: 'TEST-CODE',
    device_auth_id: 'synthetic-device', interval: 1, expires_in: 60,
  })
  await page.route('**/api/llm-providers/9/oauth/device/poll', route => {
    expect(route.request().postDataJSON()).toEqual({ device_auth_id: 'synthetic-device', user_code: 'TEST-CODE' })
    connection = { ...provider, oauth_connected: true }
    return route.fulfill({ json: { status: 'connected', oauth_connected: true } })
  })
  await page.route('**/api/llm-providers/9/oauth', route => {
    expect(route.request().method()).toBe('DELETE')
    connection = provider
    return route.fulfill({ status: 204 })
  })
  const open = () => mount(page, 'app/llm/components/PersonalChatGptConnection.vue', { privileges: [] })
  await open()
  const connect = page.getByRole('button', { name: 'Connect account', exact: true })
  await expect(connect).toBeDisabled()
  await page.getByRole('checkbox').check()
  await connect.click()
  await expect(page.getByText('TEST-CODE', { exact: true })).toBeVisible()
  const disconnect = page.getByRole('button', { name: 'Disconnect account', exact: true })
  await expect(disconnect).toBeVisible()
  await open()
  await disconnect.click()
  await page.getByRole('dialog').getByRole('button', { name: 'Disconnect account', exact: true }).click()
  await expect(connect).toBeVisible()
  await expect(disconnect).toHaveCount(0)
})

 test('configured model availability checks query its provider and update the row', async ({ page }) => {
  const model = { id: 3, label: 'Example model', code: 'example', llm_name: 'example-v1', llm_provider_id: 2, provider_name: 'Example provider', primary_capability: 'chat', service_capabilities: ['chat'], input_text: true, output_text: true, context_length: 8192 }
  await jsonRoute(page, '**/api/llm-providers', [{ id: 2, name: 'Example provider', is_active: true }])
  await jsonRoute(page, '**/api/llm-providers/catalog', { items: [], users: [], active_user_count: 1 })
  await jsonRoute(page, '**/api/llm-providers/llms', [model])
  let available = true
  const requests = []
  await page.route('**/api/llm-providers/2/resources?*', route => {
    requests.push(new URL(route.request().url()).searchParams.get('capability'))
    return route.fulfill({ json: { models: available ? [{ id: 'example-v1' }] : [] } })
  })
  await mount(page, 'app/llm/components/ConfiguredLlmManager.vue', { privileges: ['LLM_MODEL_EDIT'] })
  const row = page.locator('tbody tr').filter({ hasText: 'Example model' })
  const check = row.getByRole('button', { name: /check/i })
  await check.click()
  await expect.poll(() => requests).toEqual(['chat'])
  await expect(page.getByRole('alert').filter({ hasText: 'Example model is available' })).toBeVisible()
  available = false
  await check.click()
  await expect.poll(() => requests).toHaveLength(2)
  await expect(page.getByRole('alert').filter({ hasText: 'Example model is unavailable' })).toBeVisible()
})

test('available models keep long names, prices and actions accessible without horizontal scrolling', async ({ page }, testInfo) => {
  const model = {
    id: 3, label: 'Organisation/ModeleDeRaisonnementAvecUnNomTresLongSansEspace',
    code: 'organisation-modele-raisonnement-production-2026',
    llm_name: 'organisation/model-with-a-long-version-name-2026-09-17',
    llm_provider_id: 2, provider_name: 'FournisseurCompatibleAvecUnNomPersonnaliseTresLongSansEspace',
    primary_capability: 'chat', service_capabilities: ['chat'], input_text: true, output_text: true,
    context_length: 1000000, is_subscription: true,
    cost_per_input_token: 0.000015, cost_per_cached_input_token: 0.000003, cost_per_output_token: 0.000075,
  }
  await jsonRoute(page, '**/api/llm-providers', [{ id: 2, name: model.provider_name, is_active: true }])
  await jsonRoute(page, '**/api/llm-providers/catalog', { items: [], users: [], active_user_count: 1 })
  await jsonRoute(page, '**/api/llm-providers/llms', [model])
  await jsonRoute(page, '**/api/llm-providers/2/resources?*', { models: [{ id: model.llm_name }] })
  await mount(page, 'app/llm/pages/index.vue', {
    locale: 'fr', route: '/llm?tab=models', privileges: ['LLM_MODEL_EDIT'],
  })
  for (const width of [1024, 1280, 1440, 768, 600, 390, 320]) {
    await page.setViewportSize({ width, height: 1000 })
    // Reserve the desktop navigation width, as in the application shell.
    await page.locator('.q-page-container').evaluate((element, width) => {
      element.style.paddingLeft = width >= 1024 ? '260px' : '0px'
    }, width)
    await expect(page.locator('.llm-grid-card')).toHaveCount(width < 1024 ? 1 : 0)
    await expect(page.getByText(model.label, { exact: true })).toBeVisible()
    await expect.poll(() => page.evaluate(() => {
      const elements = [document.documentElement, ...document.querySelectorAll('.q-table__middle, th, td, .llm-grid-card, .llm-grid-card *, .llm-toolbar-actions')]
      return elements.filter(element => element.clientWidth > 0 && element.scrollWidth > element.clientWidth + 1)
        .map(element => ({ tag: element.tagName, text: element.textContent?.trim(), overflow: element.scrollWidth - element.clientWidth }))
    }), { message: `No overflowing or clipped model content at ${width}px` }).toEqual([])
    await expect(page.getByText(model.provider_name, { exact: true })).toBeVisible()
    await expect(page.getByText(model.code, { exact: true })).toBeVisible()
    await expect(page.getByRole('button', { name: 'Modifier', exact: true })).toBeVisible()
    await expect(page.getByRole('button', { name: 'Supprimer', exact: true })).toBeVisible()
    if ([1024, 1440, 320].includes(width)) {
      await page.screenshot({ path: testInfo.outputPath(`available-models-${width}.png`), fullPage: true })
    }
    await page.getByRole('button', { name: 'Vérifier ce LLM', exact: true }).click()
    await expect(page.getByRole('alert').filter({ hasText: model.label }).last()).toBeVisible()
  }
})
