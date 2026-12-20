import { test, expect, mount, jsonRoute, setPrivileges } from './fixtures.mjs'

for (const active of [true, false]) {
  test(`Console actions preserve saved settings when installing galaris-exec (${active})`, async ({ page }) => {
    if (!active) await page.setViewportSize({ width: 390, height: 844 })
    const connection = { id: 42, agent_id: 7, service_id: 8, active }
    const params = { host: 'console.example.test', known_host_key: 'synthetic-pinned-host-key' }
    const writes = []
    let failSave = true
    let generated = false
    let tests = 0
    const installHelper = 'Install or update galaris-exec'
    let helper = active ? 'missing' : 'outdated'
    await jsonRoute(page, '**/api/agents?*', [{ id: 7, first_name: 'Alice', last_name: 'Example', agent_driver: 'internal' }])
    const tools = [{ id: 8, code: 'console', label: 'Console', can_disable: true, can_edit: false,
      connection_schema: { params: { host: { type: 'string' }, known_host_key: { type: 'password' },
        private_key: { type: 'password' }, code_runtime_port: { type: 'integer' }, code_runtime_token: { type: 'password' } } }, global_params: {} }]
    await jsonRoute(page, '**/api/services', tools)
    await jsonRoute(page, '**/api/connections/service-options', tools)
    for (const endpoint of ['file-share/bridges', 'messenger/bridges', 'mail/approvers']) {
      await jsonRoute(page, `**/api/${endpoint}`, [])
    }
    await page.route('**/api/connections?*', route => route.fulfill({ json: [connection] }))
    await page.route('**/api/connections/overview?*', route => route.fulfill({ json: [{ ...connection, params, configured_params: [] }] }))
    await page.route('**/api/connections/42/params?*', route => route.fulfill({ json: {
      ...connection, connection_id: 42, params: { host: params.host, code_runtime_port: params.code_runtime_port },
      configured_params: ['known_host_key', ...(generated ? ['private_key'] : [])],
    } }))
    await page.route('**/api/connections/42', route => {
      if (failSave) {
        failSave = false
        return route.abort()
      }
      const { params: changes, ...metadata } = route.request().postDataJSON()
      writes.push(metadata)
      Object.assign(connection, metadata)
      Object.assign(params, changes)
      return route.fulfill({ json: connection })
    })
    await page.route('**/api/console/connections/42/generate-key', route => {
      generated = true
      params.private_key = 'synthetic-private-key'
      return route.fulfill({ json: { connection_id: 42, public_key: 'ssh-ed25519 AAAASyntheticPublicKey' } })
    })
    await page.route('**/api/connections/42/test', route => {
      tests++
      return route.fulfill({ json: {
        status: 'success',
        checks: [{ protocol: 'console', status: 'success', message: 'SSH authentication succeeded' }],
      } })
    })
    await page.route('**/api/console/connections/42/software', route => route.fulfill({
      json: { helper, editor_configured: !active },
    }))
    await page.route('**/api/console/connections/42/install-helper', route => {
      helper = 'current'
      return route.fulfill({ json: {
        connection_id: 42, version: '2', path: '/home/agent/.galaris/bin/galaris-exec',
        status: { mode: 'enhanced', operation_recovery_available: true },
      } })
    })
    await mount(page, 'app/connection/components/ConnectionList.vue', {
      shell: true, dark: !active,
      privileges: ['CONNECTION_ACCESS', 'CONNECTION_EDIT', 'AGENT_MANAGE_ALL'],
    })
    if (!active) await page.locator('.q-drawer__backdrop').click({ position: { x: 380, y: 200 } })
    await page.getByRole('button', { name: 'All', exact: true }).click()
    const helperWarning = page.getByText(active ? 'galaris-exec not installed' : 'galaris-exec needs an update', { exact: true })
    const editorWarning = page.getByText(/^Remote code editor /)
    await expect(helperWarning).toBeVisible()
    await expect(editorWarning).toHaveCount(0)
    for (const action of ['Generate key', 'Test', installHelper]) {
      await page.getByRole('button', { name: 'Edit', exact: true }).click()
      const form = page.getByRole('dialog').first()
      // Unsaved activation changes must not take effect during a technical action.
      await form.getByRole('switch', { name: 'Active connection', exact: true }).click()
      const tools = form.getByText('SSH configuration tools', { exact: true }).locator('..')
      const button = form.getByRole('button', { name: action, exact: true })
      if (action === 'Generate key') {
        await button.click()
        await expect(page.getByRole('alert').filter({ hasText: 'SSH action failed' })).toBeVisible()
        expect(generated).toBe(false)
        await button.click()
        await expect(form.getByText(/grep.*ssh-ed25519 AAAASyntheticPublicKey/)).toBeVisible()
      } else if (action === 'Test') {
        await expect(button).toHaveCount(1)
        await button.click()
        const result = page.getByRole('dialog').last()
        await expect(result.getByText('Connection test', { exact: true })).toBeVisible()
        await expect(result.getByText('SSH authentication succeeded')).toBeVisible()
        await result.getByRole('button', { name: 'Close', exact: true }).click()
      } else {
        await expect(tools.getByRole('button', { name: /code editor/i })).toHaveCount(0)
        await button.click()
        await expect(page.getByRole('alert').filter({ hasText: 'operation recovery is verified' })).toBeVisible()
      }
      expect(writes.at(-1).active).toBe(active)
      await form.getByRole('button', { name: 'Cancel', exact: true }).click()
      await expect(page.getByRole('dialog')).toHaveCount(0)
    }
    await expect(helperWarning).toHaveCount(0)
    await expect(editorWarning).toHaveCount(0)
    await page.getByRole('button', { name: 'Edit', exact: true }).click()
    await expect(page.getByRole('switch', { name: 'Active connection', exact: true })).toHaveAttribute('aria-checked', String(active))
    expect(connection.active).toBe(active)
    expect(writes).toHaveLength(1)
    expect(tests).toBe(1)
  })
}

test('the console helper can be updated and removed directly from the connection form', async ({ page }) => {
  await jsonRoute(page, '**/api/agents?*', [{ id: 7, first_name: 'Alice', last_name: 'Example', agent_driver: 'internal' }])
  const status = { reachable: true, authenticated: true, host_key_verified: true, home_writable: true, sftp_available: true, galaris_exec_available: true, operation_recovery_available: false, mode: 'enhanced' }
  let installs = 0
  let removals = 0
  await page.route('**/api/console/connections/42/install-helper', route => {
    installs++
    if (installs === 1) return route.fulfill({ status: 502, json: { detail: 'Upload interrupted' } })
    status.operation_recovery_available = true
    return route.fulfill({ json: { connection_id: 42, version: '2', path: '/home/agent/.galaris/bin/galaris-exec', status } })
  })
  await page.route('**/api/console/connections/42/helper', route => {
    expect(route.request().method()).toBe('DELETE')
    removals++
    if (removals === 1) return route.fulfill({ status: 409, json: { detail: 'Close open editor sessions' } })
    return route.fulfill({ status: 204 })
  })
  await mount(page, 'app/connection/components/ConnectionForm.vue', {
    privileges: ['CONNECTION_ACCESS', 'CONNECTION_EDIT'],
    props: {
      connection: { id: 42, agent_id: 7, service_id: 8, active: true },
      connectionParams: { host: 'console.example.test' },
      configuredParams: ['private_key', 'known_host_key'],
      agentOptions: [{ value: 7, label: 'Alice', agentDriver: 'internal' }],
      serviceOptions: [{ id: 8, label: 'Console' }],
      tools: [{ id: 8, label: 'Console', code: 'console', connection_schema: { params: { host: { type: 'string' } } } }],
    },
  })
  await page.evaluate(() => window.testApp.setProps({
    persistForAction: async payload => ({ id: 42, ...payload.data }),
  }))
  const install = page.getByRole('button', { name: 'Install or update galaris-exec', exact: true })
  await expect(install).toBeVisible()
  await install.click()
  await expect(page.getByRole('alert').filter({ hasText: 'Upload interrupted' })).toBeVisible()
  await expect(install).toBeVisible()
  await install.click()
  await expect(page.getByRole('alert').filter({ hasText: 'operation recovery is verified' })).toBeVisible()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  const uninstallLabel = 'Uninstall galaris-exec'
  const uninstall = page.locator('#app').getByRole('button', { name: uninstallLabel, exact: true })
  const confirmation = page.getByRole('dialog').getByRole('button', { name: uninstallLabel, exact: true })
  await uninstall.click()
  await expect(confirmation).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(page.locator('[data-confirmation]')).toHaveCount(0)
  expect(removals).toBe(0)
  await uninstall.click()
  await confirmation.press('Enter')
  await expect(page.getByRole('alert').filter({ hasText: 'Close open editor sessions' })).toBeVisible()
  await expect(page.locator('[data-confirmation]')).toHaveCount(0)
  await uninstall.click()
  await confirmation.press('Enter')
  await expect(page.getByRole('alert').filter({ hasText: 'galaris-exec uninstalled' })).toBeVisible()
  await setPrivileges(page, ['CONNECTION_ACCESS'])
  await expect(install).toHaveCount(0)
  await expect(uninstall).toHaveCount(0)
  expect(installs).toBe(2)
  expect(removals).toBe(2)
})
