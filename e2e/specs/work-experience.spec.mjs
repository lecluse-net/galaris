import { notificationPrompt } from '../notification-prompt.mjs'
import { once } from 'node:events'
import { createServer } from 'node:http'
import { test as base, expect } from '@playwright/test'
import { fixtureClient, seedAccount } from '../account.mjs'
import { replyMessages } from '../agent/messages.mjs'
import { collectPageErrors } from '../page-errors.mjs'
import { selectOption } from '../select-option.mjs'

const title = 'Synthetic first mission summary'

function tool(id, name, args) {
  return { tool_calls: [{ index: 0, id, type: 'function', function: { name, arguments: JSON.stringify(args) } }] }
}

const test = base.extend({
  mission: async ({ request }, use) => {
    const account = await seedAccount()
    const db = fixtureClient()
    await db.connect()
    try {
      const grant = await db.query(`INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
        SELECT c.id,'file_create',true,'enabled' FROM connections c JOIN services s ON s.id=c.service_id
        WHERE c.agent_id=$1 AND s.code='file_sharing' AND current_database()='rust_test'
        ON CONFLICT(connection_id,capability_kind,function_name) DO UPDATE SET enabled=true,state='enabled'`, [account.agent_id])
      expect(grant.rowCount).toBe(1)
    } finally { await db.end() }

    // Only the upstream model is simulated. The executor must return the real
    // file_create receipt before the model can give the user a document link.
    let failure, restoreLanguage, uri
    let requested = false
    let calls = 0
    const server = createServer(async (req, res) => {
      try {
        const path = req.url.split('?')[0]
        if (path === '/v1/messages/count_tokens') return res.end(JSON.stringify({ input_tokens: 7 }))
        const chunks = []
        let length = 0
        for await (const chunk of req) {
          length += chunk.length
          if (length > 1024 * 1024) throw new Error('Oversized mission prompt')
          chunks.push(chunk)
        }
        const { model, messages, tools = [], stream } = JSON.parse(Buffer.concat(chunks))
        const id = 'mission-' + ++calls
        if (path !== '/v1/messages' || req.method !== 'POST' || stream !== true) throw new Error('Expected streamed Messages')
        if (tools[0]?.name === 'final_result') {
          return replyMessages(res, model, tool('prepare', 'final_result', {
            label: title, objective: 'Create a document summarizing the venue booking.', write_targets: [],
          }), id)
        }
        const result = messages.at(-1).content.find?.(part => part.type === 'tool_result' && part.tool_use_id === 'toolu_summary')
        if (result) {
          const receipt = JSON.parse(typeof result.content === 'string' ? result.content : result.content[0].text)
          if (result.is_error || receipt.state !== 'created' || !receipt.uri?.startsWith('document://')) {
            throw new Error('Missing document creation receipt')
          }
          uri = receipt.uri
          return replyMessages(res, model, { content: 'Summary saved in ' + uri }, id)
        }
        if (requested) throw new Error('Expected the creation receipt instead of another tool call')
        if (!tools.some(t => t.name === 'mcp__galaris__file_create')) throw new Error('Missing document creation tool')
        requested = true
        return replyMessages(res, model, tool('toolu_summary', 'mcp__galaris__file_create', {
          path: 'document://', name: title, content: '<p>The venue is booked.</p>', encoding: 'utf-8',
        }), id)
      } catch (error) {
        failure ??= error
        res.writeHead(400).end()
      }
    })
    server.listen(9108, '0.0.0.0')
    await once(server, 'listening')
    try {
      await use({
        account,
        get documentUri() { return uri },
        async setLanguage(headers) {
          const params = await request.get('/api/params', { headers })
          expect(params.ok()).toBeTruthy()
          const previous = (await params.json()).params.find(param => param.name === 'DEFAULT_LANGUAGE').value
          const set = async value => expect((await request.put('/api/params/DEFAULT_LANGUAGE', { headers, data: { value } })).ok()).toBeTruthy()
          restoreLanguage = () => set(previous)
          await set('fr')
        },
      })
      if (failure) throw failure
    } finally {
      const closed = once(server, 'close')
      server.close()
      server.closeAllConnections()
      await closed
      await restoreLanguage?.()
    }
  },
})

test('Welcome keeps the first mission and its saved document available on desktop and mobile', async ({ page, request, mission }) => {
  test.setTimeout(120_000)
  const errors = collectPageErrors(page)
  await page.addLocatorHandler(notificationPrompt(page), prompt => prompt.getByRole('button', { name: 'Plus tard', exact: true }).click())
  const fixture = mission.account
  const refresh = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
  await page.goto('/user/login'); await refresh
  await page.locator('input[type=email]').fill(fixture.email)
  await page.locator('input[type=password]').fill(fixture.password)
  const login = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
  await page.locator('button[type=submit]').click()
  const session = await (await login).json()
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  const headers = { Authorization: `Bearer ${session.access_token}`, 'X-Editorial-Profile-Version': '1' }
  await mission.setLanguage(headers)
  await errors.settle()
  await page.goto('/welcome')
  const agentResponse = await request.get(`/api/agents/${fixture.agent_id}`, { headers })
  expect(agentResponse.ok()).toBeTruthy()
  const agent = await agentResponse.json()
  await errors.settle()
  await selectOption(page, page.getByRole('combobox', { name: 'Agent', exact: true }), `${agent.first_name} ${agent.last_name}`)
  const prompt = page.getByRole('textbox', { name: 'Demande à confier', exact: true })
  await prompt.fill(`@exec @standard ${await prompt.inputValue()}`)
  await page.getByRole('button', { name: 'Lancer la mission', exact: true }).click()
  const document = page.getByRole('link', { name: title, exact: true })
  await expect(document).toBeVisible({ timeout: 45_000 })
  await expect(page.getByRole('region', { name: 'Réaliser votre première mission', exact: true }).getByRole('status')).toContainText('son document est disponible')
  const href = await document.getAttribute('href')
  expect(mission.documentUri).toBe(`document://${new URL(href, page.url()).searchParams.get('document_id')}`)
  await page.screenshot({ path: test.info().outputPath('first-mission-complete.png') })
  await errors.settle()
  await page.goto('/welcome')
  await expect(document).toHaveAttribute('href', href)
  await document.click()
  await expect(page.locator('[data-editor-surface]')).toContainText('The venue is booked.')
  await errors.settle()
  await page.goto('/')
  await expect(page.getByRole('heading', { name: 'Bienvenue sur Galaris' })).toBeVisible()
  await page.getByRole('button', { name: 'Configuration terminée — ouvrir l’accueil', exact: true }).click()
  await expect(page.locator('.home-page')).toBeVisible()
  await page.setViewportSize({ width: 390, height: 1000 })
  await errors.settle()
  await page.goto('/')
  await expect(page.locator('.home-page')).toBeVisible()
  const backdrop = page.locator('.q-drawer__backdrop')
  if (await backdrop.isVisible()) await backdrop.click({ position: { x: 380, y: 200 } })
  await errors.settle()
  await page.screenshot({ path: test.info().outputPath('home-mobile.png'), fullPage: true, animations: 'disabled' })
  await page.goto('/welcome')
  await expect(document).toHaveAttribute('href', href)
  await errors.settle()
  await page.screenshot({ path: test.info().outputPath('welcome-first-mission-mobile.png'), fullPage: true, animations: 'disabled' })
  await errors.settle()
  expect(errors()).toEqual([])
})
