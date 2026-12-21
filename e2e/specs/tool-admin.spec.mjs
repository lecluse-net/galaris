import { seedAccount } from '../account.mjs'
import { createServer } from 'node:http'
import { once } from 'node:events'
import { setupAgentAdministration } from '../agent-administration.mjs'
import { openCustomService, addServiceProtocol } from '../services.mjs'
import { notificationPrompt } from '../notification-prompt.mjs'
import { test as base, expect } from '@playwright/test'
import { collectPageErrors } from '../page-errors.mjs'
import { selectOption } from '../select-option.mjs'

const test = base.extend({
  remote: async ({}, use) => {
    const calls = []
    const peer = { calls, secret: null }
    const server = createServer(async (req, res) => {
      if (!peer.secret || req.headers.authorization !== `Bearer ${peer.secret}`) {
        return res.writeHead(401).end()
      }
      let body = ''
      for await (const chunk of req) body += chunk
      const { id, method } = JSON.parse(body)
      calls.push(method)
      if (method === 'notifications/initialized') return res.writeHead(202).end()
      const result = method === 'initialize'
        ? { protocolVersion: '2025-11-25', capabilities: { tools: {} }, serverInfo: { name: 'Synthetic', version: '1.0' } }
        : { tools: [{ name: 'lookup', description: 'Synthetic lookup', inputSchema: { type: 'object', properties: {} } }] }
      res.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify({ jsonrpc: '2.0', id, result }))
    })
    server.listen(0, '0.0.0.0')
    await once(server, 'listening')
    peer.url = `http://agent-ui:${server.address().port}/rpc`
    try {
      await use(peer)
    } finally {
      server.close()
      server.closeAllConnections()
    }
  },
})

for (const mobile of [false, true]) {
  test(`ServiceAdmin prepares a secret candidate and administers a Service (${mobile ? 'mobile' : 'desktop'})`, async ({ page, request, remote }) => {
    if (mobile) await page.setViewportSize({ width: 390, height: 844 })
    const pageErrors = collectPageErrors(page)
    await page.addLocatorHandler(notificationPrompt(page), prompt => prompt.getByRole('button', { name: /^(Plus tard|Later|稍后)$/, exact: true }).click())
    const fixture = await seedAccount()
    const refresh = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
    await pageErrors.settle()
    await page.goto('/user/login')
    await refresh
    await page.locator('input[type=email]').fill(fixture.email)
    await page.locator('input[type=password]').fill(fixture.password)
    const login = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
    await page.locator('button[type=submit]').click()
    const session = await (await login).json()
    await expect(page.locator('input[type=password]')).toHaveCount(0)
    const headers = { Authorization: `Bearer ${session.access_token}` }
    const errors = []
    page.on('response', response => {
      const path = new URL(response.url()).pathname
      if (path.startsWith('/api/') && response.status() >= 400) errors.push(`${response.status()} ${path}`)
    })
    const tools = await (await request.get('/api/services', { headers })).json()
    const admin = tools.find(tool => tool.code === 'service')
    const grants = await (await request.get(`/api/connections?service_id=${admin.id}&agent_id=${fixture.agent_id}`, { headers })).json()
    const grant = grants.length ? grants[0] : await (await request.post('/api/connections', {
      headers, data: { service_id: admin.id, agent_id: fixture.agent_id, active: true },
    })).json()
    expect(grant.id).toBeTruthy()
    expect((await request.patch(`/api/connections/${grant.id}`, { headers, data: { active: true,
      params: { 'services.management_scope': 'all' } } })).ok()).toBeTruthy()
    const { invokeWithApproval: invoke } = await setupAgentAdministration(request, headers, fixture.agent_id)
    const allowed = async (name, data) => {
      const result = await invoke(name, data)
      expect(result.isError, JSON.stringify(result)).toBe(false)
      const response = JSON.parse(result.structuredContent.result)
      expect(response.success, JSON.stringify(response)).toBe(true)
      return response
    }
    const code = `candidate_${fixture.agent_id}`
    await pageErrors.settle()
    await page.goto('/services')
    if (mobile) await page.addLocatorHandler(page.locator('.q-drawer__backdrop'), backdrop => backdrop.click({ position: { x: 380, y: 150 } }))
    await openCustomService(page)
    const editor = page.getByRole('dialog').first()
    await editor.getByLabel('Nom technique *', { exact: true }).fill(code)
    await editor.getByLabel('Libellé *', { exact: true }).fill('Synthetic ServiceAdmin candidate')
    await editor.getByRole('button', { name: 'Ajouter un paramètre', exact: true }).click()
    await editor.getByLabel('Nom *', { exact: true }).fill('token')
    await editor.getByRole('combobox', { name: 'Type', exact: true }).press('ArrowDown')
    await page.getByRole('option', { name: 'password', exact: true }).click()
    await addServiceProtocol(page, 'HTTP')
    await editor.getByLabel('URL *', { exact: true }).fill(remote.url)
    await editor.getByRole('combobox', { name: "Type d'auth", exact: true }).press('ArrowDown')
    await page.getByRole('option', { name: 'bearer — Authorization: Bearer', exact: true }).click()
    await editor.getByRole('combobox', { name: 'Param contenant le token', exact: true }).press('ArrowDown')
    await page.getByRole('option', { name: 'token', exact: true }).click()
    await editor.getByRole('button', { name: 'Tester la connexion', exact: true }).click()
    const diagnostic = page.getByRole('dialog').last()
    const secret = `synthetic-browser-secret-${fixture.agent_id}`
    remote.secret = secret
    await diagnostic.getByLabel('token *', { exact: true }).fill(secret)
    const agent = await (await request.get(`/api/agents/${fixture.agent_id}`, { headers })).json()
    const choices = await (await request.get('/api/agents/selection?scope=management', { headers })).json()
    expect(choices.some(choice => choice.id === fixture.agent_id)).toBe(true)
    await selectOption(page, diagnostic.getByRole('combobox', { name: 'Agent destinataire du candidat MCP', exact: true }), `${agent.first_name} ${agent.last_name}`)
    await diagnostic.getByRole('button', { name: 'Préparer le candidat pour cet agent', exact: true }).focus()
    await page.keyboard.press('Enter')
    const referenceInput = diagnostic.getByLabel('Référence à transmettre à l’agent', { exact: true })
    await expect(referenceInput).toBeVisible()
    const reference = await referenceInput.inputValue()
    expect(reference).not.toContain(secret)
    const before = await allowed('service_list', { search: code })
    expect(before.total).toBe(0)
    const tested = await allowed('service_mcp_test', { candidate_reference: reference })
    expect(tested.diagnostic.success, JSON.stringify(tested)).toBe(true)
    expect(tested.diagnostic.tools.map(tool => tool.name)).toContain('lookup')
    expect(JSON.stringify(tested)).not.toContain(secret)
    expect(remote.calls).toContain('tools/list')
    expect(remote.calls).not.toContain('tools/call')
    // Closing clears the temporary inputs; reopening cannot display the secret/reference.
    if (mobile) await page.keyboard.press('Escape')
    else await page.locator('.q-dialog__backdrop').last().click({ position: { x: 2, y: 2 } })
    await expect(page.getByRole('dialog')).toHaveCount(1)
    await editor.getByRole('button', { name: 'Tester la connexion', exact: true }).click()
    await expect(page.getByRole('dialog').last().getByLabel('token *', { exact: true })).toHaveValue('')
    await expect(page.getByLabel('Référence à transmettre à l’agent', { exact: true })).toHaveCount(0)
    await page.getByRole('dialog').last().getByRole('button', { name: 'Fermer', exact: true }).first().click()
    await expect(page.getByRole('dialog')).toHaveCount(1)
    await editor.getByRole('button', { name: 'Fermer', exact: true }).click()
    await expect(page.getByRole('dialog')).toHaveCount(0)
    const created = await allowed('service_create', { candidate_reference: reference })
    expect(created.persisted).toBe(true)
    expect(JSON.stringify(created)).not.toContain(secret)
    const account = { service_code: code, agent_id: fixture.agent_id }
    // Rust reserves external connection mutations for the signed-in manager.
    const refused = await invoke('service_connection_create', {
      ...account, expected_version: created.version,
    })
    expect(refused.isError).toBe(true)
    const read = async response => {
      expect(response.ok(), await response.text()).toBeTruthy()
      const body = await response.json()
      expect(JSON.stringify(body)).not.toContain(secret)
      return body
    }
    const service = (await read(await request.get('/api/services', { headers }))).find(item => item.code === code)
    const connection = await read(await request.post('/api/connections', {
      headers, data: { service_id: service.id, agent_id: fixture.agent_id, active: false },
    }))
    const path = `/api/connections/${connection.id}`
    const connected = await allowed('service_connection_get', account)
    expect(connected.connection.active).toBe(false)
    expect(connected.connection.effective_params.token.configured).toBe(true)
    const connectionTest = await read(await request.post(`${path}/test`, { headers }))
    expect(connectionTest.status).toBe('success')
    const active = await read(await request.patch(path, { headers, data: { active: true } }))
    expect(active.active).toBe(true)
    const lookup = async () => (await read(await request.get(`${path}/functions`, { headers })))
      .functions.find(fn => fn.name === 'lookup' && fn.source === 'external')
    expect((await lookup()).effective).toBe(true)
    const revoked = await read(await request.put(`${path}/capabilities`, {
      headers, data: { capability_kind: 'tool', function_name: 'lookup', state: 'disabled' },
    }))
    expect(revoked.effective).toBe(false)
    expect((await lookup()).effective).toBe(false)
    expect(remote.calls).not.toContain('tools/call')
    await pageErrors.settle()
    await page.reload()
    // Services share one catalogue of cards.
    await expect(page.getByText(code, { exact: true })).toBeVisible()
    const current = await allowed('service_get', { service_code: code })
    const blocked = await invoke('service_delete', { service_code: code, expected_version: current.version })
    expect(blocked.isError).toBe(true)
    expect((await allowed('service_get', { service_code: code })).version).toBe(current.version)
    const remove = () => request.delete(`/api/services/${service.id}`, { headers })
    expect((await allowed('service_impact', { service_code: code })).deletion_blocked).toBe(true)
    expect((await remove()).status()).toBe(422)
    expect((await request.delete(path, { headers })).status()).toBe(204)
    expect((await allowed('service_impact', { service_code: code })).deletion_blocked).toBe(false)
    expect((await remove()).status()).toBe(204)
    await pageErrors.settle()
    await page.reload()
    // Services share one catalogue of cards.
    await expect(page.getByText(code, { exact: true })).toHaveCount(0)
    expect([...errors, ...pageErrors()]).toEqual([])
  })
}
