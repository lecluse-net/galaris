import { test, expect, mount, jsonRoute } from './fixtures.mjs'
import { document as documentFixture } from './data.mjs'

test('an authorization opens its named item and keeps the request open on return', async ({ page }) => {
  const id = '00000000-0000-4000-8000-000000000102'
  const document = { ...documentFixture, id, title: 'Quarterly report', media_type: 'text/html',
    content_profile: 'document', payload: { text: '<p>Report for review</p>' } }
  const request = { id: 'synthetic-request', agent_id: 7, approver_user_id: 1, status: 'pending',
    title: 'Change access to a document', capability_name: 'document_share', preview: id,
    expires_at: '2099-01-01T00:00:00Z', can_answer: true,
    presentation: { title: 'Change access to a document', fields: [
      { label: 'Document', value: document.title, resource_uri: `document://${id}` },
      { label: 'Destination', value: 'Item unavailable' },
    ] } }
  await jsonRoute(page, '**/api/services/action-authorizations?*', { items: [request], total: 1 })
  await jsonRoute(page, `**/api/services/action-authorizations/${request.id}`, request)
  await jsonRoute(page, new RegExp(`/api/documents/${id}(?:\\?.*)?$`), { item: document, agent_id: 7 })
  await jsonRoute(page, `**/api/documents/${id}/attachments*`, [])
  await jsonRoute(page, '**/api/documents/keywords?*', [])
  await mount(page, 'app/connection/components/ActionAuthorizations.vue', {
    privileges: ['PERMISSION_DECIDE', 'DOCUMENT_ACCESS'],
  })
  await page.getByRole('button', { name: 'Review request' }).click()
  const approval = page.getByRole('dialog').filter({ hasText: 'Authorization for one action' })
  await expect(approval).toContainText('Item unavailable')
  await expect(approval.getByRole('button', { name: 'Item unavailable' })).toHaveCount(0)
  await approval.getByRole('button', { name: document.title }).press('Enter')
  const item = page.getByRole('dialog').filter({ hasText: 'Report for review' })
  await expect(item).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(item).toBeHidden()
  await expect(approval.getByRole('button', { name: document.title })).toBeFocused()
})

test('Saved connection tests recover after failure and discard another account’s late result', async ({ page }) => {
  let release, started = false, attempts = 0
  await page.route('**/api/connections/42/test', async route => {
    started = true
    await new Promise(resolve => { release = resolve })
    await route.fulfill({ json: { status: 'success', checks: [{ protocol: 'mcp', status: 'success', message: 'Previous account' }] } }).catch(() => {})
  })
  await page.route('**/api/connections/43/test', route => {
    attempts++
    return attempts === 1 ? route.fulfill({ status: 503, json: {} })
      : route.fulfill({ json: { status: 'unsupported', checks: [{ protocol: 'rest', status: 'unsupported', message: 'No automatic REST check' }] } })
  })
  await mount(page, 'app/connection/components/ConnectionTestButton.vue', { props: { connectionId: 42 } })
  await page.getByRole('button', { name: 'Test', exact: true }).click()
  await expect.poll(() => started).toBe(true)
  await page.evaluate(() => window.testApp.setProps({ connectionId: 43 }))
  await page.getByRole('button', { name: 'Test', exact: true }).click()
  await expect(page.getByRole('dialog')).toContainText('Unable to run the test')
  release()
  await expect(page.getByRole('dialog')).not.toContainText('Previous account')
  await page.getByRole('dialog').getByRole('button', { name: 'Close', exact: true }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await page.getByRole('button', { name: 'Test', exact: true }).press('Enter')
  await expect(page.getByRole('dialog')).toContainText('Verification incomplete')
  await expect(page.getByRole('dialog')).toContainText('No automatic REST check')
})

test('Connection permissions preserve saved decisions, reconcile failures and isolate accounts', async ({ page }, testInfo) => {
  let state = 'default', globalState = 'default', fail = false, configuredScope = null, delayScopeSave = false, releaseScopeSave
  let configuredDelegation = null
  const writes = [], scopeWrites = [], delegationWrites = []
  await page.route('**/api/services/agents/7/permissions?connection_id=*', route => {
    const other = new URL(route.request().url()).searchParams.get('connection_id') === '43'
    const configured = other ? 'personal' : configuredScope
    const scope = configured ?? 'team'
    return route.fulfill({ json: { connections: [{ service_id: 8, service_code: 'synthetic', service_label: 'Synthetic',
      connection_id: other ? 43 : 42, active: true, can_disable: true,
      management_scope: { value: scope, configured, default: 'team', description: '',
        options: [{ value: 'personal', label: '' }, { value: 'team', label: '' }] },
      work_delegation_scope: { value: (other ? null : configuredDelegation) ?? 'team',
        configured: other ? null : configuredDelegation, default: 'team', description: '',
        options: [{ value: 'personal', label: 'services.connectionParamOptions.workDelegationScope.personal' },
          { value: 'team', label: 'services.connectionParamOptions.workDelegationScope.team' }] },
      parameters: { 'services.management_scope': scope, public_access_mode: 'ask' },
      parameter_sources: { 'services.management_scope': configured ? 'connection' : 'software', public_access_mode: 'tool' } }], capabilities: [{
      id: '8:tool:lookup', service_id: 8, service_label: 'Synthetic', connection_id: other ? 43 : 42,
      name: other ? 'other_lookup' : 'lookup', description: 'Synthetic function', capability_kind: 'tool',
      connection_state: other ? 'default' : state, global_state: globalState, default_state: 'ask',
      effective_state: state === 'default' || other ? (globalState === 'default' ? 'ask' : globalState) : state,
      policy_state: state === 'default' || other ? (globalState === 'default' ? 'ask' : globalState) : state,
      policy_source: state === 'default' || other ? 'software' : 'connection', available: true, runtime_supported: true,
    }], unavailable_catalogs: [] } })
  })
  await page.route('**/api/connections/42/management-scope', async route => {
    const { value } = route.request().postDataJSON()
    scopeWrites.push(value)
    if (fail) return route.fulfill({ status: 503, json: {} })
    if (delayScopeSave) await new Promise(resolve => { releaseScopeSave = resolve })
    configuredScope = value
    return route.fulfill({ status: 204 })
  })
  await page.route('**/api/connections/42/work-delegation-scope', route => {
    configuredDelegation = route.request().postDataJSON().value
    delegationWrites.push(configuredDelegation)
    return route.fulfill({ status: 204 })
  })
  await page.route('**/api/connections/42/capabilities', route => {
    const body = route.request().postDataJSON()
    writes.push(body)
    if (fail) return route.fulfill({ status: 503, json: {} })
    if (body.global_policy) { globalState = body.state; state = 'default' } else state = body.state
    return route.fulfill({ json: { name: 'lookup', connection_state: state, global_state: globalState,
      effective: state !== 'disabled', effective_state: state === 'default' ? 'ask' : state,
      default_state: 'ask', state_source: 'connection' } })
  })
  const component = 'app/connection/components/ConnectionPermissions.vue'
  const props = { connection: { id: 42, service_id: 8, agent_id: 7, active: true }, editScope: true }
  const privileges = ['PERMISSION_ACCESS', 'PERMISSION_DECIDE', 'PERMISSION_REVOKE', 'CONNECTION_EDIT']
  const local = page.getByRole('group', { name: 'Local (this connection)', exact: true })
  const global = page.getByRole('group', { name: 'Global (all)', exact: true })
  const scope = page.getByRole('group', { name: 'Scope for Synthetic (services.management_scope)', exact: true })
  const personal = scope.getByRole('button', { name: 'Personal', exact: true })
  const inherited = scope.getByRole('button', { name: 'Default: Team', exact: true })
  const delegation = page.getByRole('group', { name: 'Work delegation', exact: true })
  const agentOnly = delegation.getByRole('button', { name: 'This agent only', exact: true })
  await mount(page, component, { props, privileges })
  const defaultScope = page.getByText('Management scope: Team · Software default', { exact: false })
  await expect(defaultScope).toBeVisible()
  await expect(inherited).toHaveAttribute('aria-pressed', 'true')
  await expect(personal).toBeDisabled()
  await expect(agentOnly).toBeDisabled()
  await expect(page.getByText('Public sites: On request · Global tool policy', { exact: false })).toBeVisible()
  const search = page.getByRole('textbox', { name: 'Search a function', exact: true })
  await search.fill('no matching function')
  await expect(page.getByText('lookup', { exact: true })).toHaveCount(0)
  await expect(defaultScope).toBeVisible()
  await search.clear()
  await expect(global.getByRole('button', { name: 'Allow', exact: true })).toBeDisabled()
  await local.getByRole('button', { name: 'Allow', exact: true }).click()
  await expect(local.getByRole('button', { name: 'Allow', exact: true })).toHaveAttribute('aria-pressed', 'true')
  expect(writes).toEqual([{ function_name: 'lookup', capability_kind: 'tool', state: 'enabled' }])
  await mount(page, component, { props, privileges })
  await expect(defaultScope).toBeVisible()
  await expect(local.getByRole('button', { name: 'Allow', exact: true })).toHaveAttribute('aria-pressed', 'true')
  fail = true
  await local.getByRole('button', { name: 'Deny', exact: true }).click()
  await expect(page.getByRole('alert')).toBeVisible()
  await expect(local.getByRole('button', { name: 'Allow', exact: true })).toHaveAttribute('aria-pressed', 'true')
  fail = false
  const administrator = [...privileges, 'AGENT_MANAGE_ALL']
  await mount(page, component, { props, privileges: administrator })
  await expect(personal).toBeEnabled()
  await scope.screenshot({ path: testInfo.outputPath('connection-scope-desktop-light.png') })
  fail = true
  await personal.press('Enter')
  await expect(page.getByRole('alert')).toBeVisible()
  await expect(inherited).toHaveAttribute('aria-pressed', 'true')
  fail = false
  delayScopeSave = true
  await personal.click()
  await expect.poll(() => typeof releaseScopeSave).toBe('function')
  await page.evaluate(options => window.testApp.mount(options), { component, props })
  await expect(scope).toHaveCount(0)
  delayScopeSave = false
  releaseScopeSave()
  await expect(personal).toHaveAttribute('aria-pressed', 'true')
  await inherited.click()
  await expect(inherited).toHaveAttribute('aria-pressed', 'true')
  expect(scopeWrites).toEqual(['personal', 'personal', null])
  await agentOnly.click()
  await expect(agentOnly).toHaveAttribute('aria-pressed', 'true')
  await expect(inherited).toHaveAttribute('aria-pressed', 'true')
  expect(delegationWrites).toEqual(['personal'])
  await global.getByRole('button', { name: 'Deny', exact: true }).click()
  await expect(global.getByRole('button', { name: 'Deny', exact: true })).toHaveAttribute('aria-pressed', 'true')
  await expect(local.getByRole('button', { name: 'Inherit', exact: true })).toHaveAttribute('aria-pressed', 'true')
  expect(writes.at(-1)).toEqual({ function_name: 'lookup', capability_kind: 'tool', state: 'disabled', global_policy: true, inherit_connection: true })
  await page.setViewportSize({ width: 390, height: 900 })
  await page.evaluate(async () => {
    await window.testApp.dark(true)
    await window.testApp.setProps({ connection: { id: 43, service_id: 8, agent_id: 7, active: true } })
  })
  await expect(page.getByText('Management scope: Personal · Agent policy', { exact: false })).toBeVisible()
  await expect(defaultScope).toHaveCount(0)
  await expect(page.getByText('other_lookup', { exact: true })).toBeVisible()
  await expect(page.getByText('lookup', { exact: true })).toHaveCount(0)
  await expect(personal).toHaveAttribute('aria-pressed', 'true')
  await expect(delegation.getByRole('button', { name: 'Default: Team', exact: true })).toHaveAttribute('aria-pressed', 'true')
  await scope.screenshot({ path: testInfo.outputPath('connection-scope-mobile-dark.png') })
})
