import { seedAccount } from '../account.mjs'
import { test, expect } from '@playwright/test'
import { collectPageErrors } from '../page-errors.mjs'

test('the production process catalogue creates a process and loads its execution summaries', async ({ page, request }, testInfo) => {
  const errors = collectPageErrors(page)
  const fixture = await seedAccount()
  const title = `Synthetic catalogue process ${fixture.agent_id}`
  const externalTitle = `Synthetic external catalogue process ${fixture.agent_id}`
  await page.goto('/user/login')
  await page.locator('input[type=email]').fill(fixture.email)
  await page.locator('input[type=password]').fill(fixture.password)
  const authentication = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
  await page.locator('button[type=submit]').click()
  const session = await (await authentication).json()
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  await page.goto('/process')
  await page.getByRole('link', { name: /^(Create an internal process|Créer un processus interne)$/ }).click()
  await page.getByRole('textbox', { name: /^(Title|Titre)$/ }).fill(title)
  await expect(page.getByRole('combobox', { name: /^(Owner|Propriétaire)$/ })).toHaveAttribute('aria-disabled', 'false')
  const creation = page.waitForResponse(response => response.request().method() === 'POST'
    && new URL(response.url()).pathname === '/api/processes/internal/definitions')
  await page.getByRole('button', { name: /^(Save|Enregistrer)$/ }).click()
  const created = await creation
  expect(created.ok(), await created.text()).toBeTruthy()
  const definition = await created.json()
  await expect(page).toHaveURL(new RegExp(`/process/internal/${definition.code}$`))
  const runIds = []
  for (let index = 0; index < 5; index++) {
    const launched = await request.post(`/api/processes/internal/definitions/${definition.code}/runs`, {
      headers: { Authorization: `Bearer ${session.access_token}` },
      data: { agent_id: fixture.agent_id, input: {}, idempotency_key: `catalogue-${definition.id}-${index}` },
    })
    expect(launched.ok(), await launched.text()).toBeTruthy()
    runIds.push((await launched.json()).run_id)
  }
  const checkRunSummaries = async () => {
    const response = await request.get(`/api/processes/runs?process_id=${definition.id}&page_size=500`, {
      headers: { Authorization: `Bearer ${session.access_token}` },
    })
    expect(response.ok(), await response.text()).toBeTruthy()
    const summaries = await response.json()
    expect(summaries.total).toBe(runIds.length)
    expect(summaries.items.map(run => run.id).sort()).toEqual([...runIds].sort())
    for (const run of summaries.items) {
      expect(run.process_label).toBe(title)
      expect(run.workflow_id).toBe(definition.code)
      expect(run.launcher_agent_id).toBe(fixture.agent_id)
      expect(run.fresh).toBe(true)
      expect(run).not.toHaveProperty('execution_state')
      expect(run).not.toHaveProperty('raw_snapshot')
    }
  }
  await checkRunSummaries()
  const fullAgentReads = []
  page.on('request', request => { if (new URL(request.url()).pathname === '/api/agents') fullAgentReads.push(request.method()) })
  const definitions = page.waitForResponse(response => new URL(response.url()).pathname === '/api/processes/catalogue')
  const runs = page.waitForResponse(response => new URL(response.url()).pathname === '/api/processes/internal/runs')
  const started = Date.now()
  await errors.settle()
  await page.goto('/process')
  const link = page.getByRole('link', { name: new RegExp(`^(Edit|Modifier): ${title}$`) })
  await expect(link).toBeVisible()
  await page.getByPlaceholder(/^(Filter processes…|Filtrer les processus…)$/).fill(title)
  const catalogueMs = Date.now() - started
  await page.getByLabel(new RegExp(`^(Runs|Exécutions): ${title}$`), { exact: true }).click()
  expect((await runs).ok()).toBeTruthy()
  for (const id of runIds) await expect(page.locator('.native-runs-table').getByRole('link', { name: new RegExp(id) })).toBeVisible()
  const executionsMs = Date.now() - started
  const catalogueResponse = await definitions
  expect(catalogueResponse.ok()).toBeTruthy()
  const summary = (await catalogueResponse.json()).items.find(item => item.id === definition.id)
  expect(summary.code).toBe(definition.code)
  expect(runIds).toContain(summary.latest_run.id)
  expect(summary).not.toHaveProperty('bpmn_xml')
  expect(fullAgentReads).toEqual([])
  await testInfo.attach('process-catalogue-timing.json', { body: JSON.stringify({ catalogue_ms: catalogueMs, executions_ms: executionsMs, execution_count: runIds.length }), contentType: 'application/json' })
  await page.screenshot({ path: testInfo.outputPath('process-catalogue.png'), animations: 'disabled' })
  await link.click()
  await expect(page).toHaveURL(new RegExp(`/process/internal/${definition.code}$`))
  await expect(page.getByRole('textbox', { name: /^(Title|Titre)$/ })).toHaveValue(title)
  await page.getByRole('main').getByRole('link', { name: /^(Back to list|Retour à la liste)$/ }).click()
  await expect(page.getByPlaceholder(/^(Filter processes…|Filtrer les processus…)$/)).toHaveValue(title)
  await expect(page.getByLabel(new RegExp(`^(Runs|Exécutions): ${title}$`), { exact: true })).toHaveAttribute('aria-expanded', 'true')
  for (const id of runIds) await expect(page.locator('.native-runs-table').getByRole('link', { name: new RegExp(id) })).toBeVisible()

  await checkRunSummaries()
  const headers = { Authorization: `Bearer ${session.access_token}` }
  const toolsResponse = await request.get('/api/processes/services', { headers })
  expect(toolsResponse.ok(), await toolsResponse.text()).toBeTruthy()
  const tools = await toolsResponse.json()
  let externalTool = tools.find(tool => tool.code === 'n8n')
  if (!externalTool) {
    const toolResponse = await request.post('/api/services', { headers, data: {
      code: 'n8n', label: 'Synthetic external engine',
    } })
    expect(toolResponse.ok(), await toolResponse.text()).toBeTruthy()
    externalTool = await toolResponse.json()
  }
  const externalResponse = await request.post('/api/processes/definitions', { headers, data: {
    agent_id: fixture.agent_id, service_id: externalTool.id,
    engine_process_id: `synthetic-external-catalogue-${fixture.agent_id}`, label: externalTitle, description: 'Synthetic original description',
  } })
  expect(externalResponse.ok(), await externalResponse.text()).toBeTruthy()
  await page.setViewportSize({ width: 390, height: 1000 })
  await page.addLocatorHandler(page.locator('.q-drawer__backdrop'), backdrop =>
    backdrop.click({ position: { x: 380, y: 150 } }))
  const filtered = page.waitForResponse(response => {
    const url = new URL(response.url())
    return url.pathname === '/api/processes/catalogue' && url.searchParams.get('search') === externalTitle
  })
  const search = page.getByPlaceholder(/^(Filter processes…|Filtrer les processus…)$/)
  await search.fill(externalTitle)
  const externalSearch = await filtered
  expect(new URL(externalSearch.url()).searchParams.get('kind')).toBe('native')
  expect((await externalSearch.json()).items).toEqual([])
  await expect(page.getByRole('link', { name: new RegExp(`^(Edit|Modifier): ${externalTitle}$`) })).toHaveCount(0)
  await search.fill(title)
  await expect(link).toBeVisible()
  await link.click()
  await expect(page).toHaveURL(new RegExp(`/process/internal/${definition.code}$`))
  await expect(page.getByRole('textbox', { name: /^(Title|Titre)$/ })).toHaveValue(title)
  expect(errors()).toEqual([])
})

test('a saved BPMN with a calendar date and an unassigned task reopens in the editor', async ({ page, request }, testInfo) => {
  const errors = collectPageErrors(page)
  const fixture = await seedAccount()
  await page.goto('/user/login')
  await page.locator('input[type=email]').fill(fixture.email)
  await page.locator('input[type=password]').fill(fixture.password)
  const login = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
  await page.locator('button[type=submit]').click()
  const headers = { Authorization: `Bearer ${(await (await login).json()).access_token}` }
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
    xmlns:g="https://galaris.ai/bpmn/v1" targetNamespace="urn:synthetic">
    <process id="example" isExecutable="true">
      <extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","variables":[
        {"name":"day","type":"date","nullable":false}]}</g:workflow></extensionElements>
      <startEvent id="begin"><extensionElements><g:variables>{"inputs":["day"]}</g:variables>
        <g:config>{}</g:config></extensionElements></startEvent>
      <task id="review" name="Review sample"><extensionElements>
        <g:config>{"actor":null,"prompt":"Review the sample"}</g:config>
      </extensionElements></task>
      <endEvent id="finish"/>
      <sequenceFlow id="enter" sourceRef="begin" targetRef="review"/>
      <sequenceFlow id="leave" sourceRef="review" targetRef="finish"/>
    </process></definitions>`
  const created = await request.post('/api/processes/internal/definitions', {
    headers, data: { agent_id: fixture.agent_id, owner: 'user', title: 'Calendar review', xml },
  })
  expect(created.ok(), await created.text()).toBeTruthy()
  const { code } = await created.json()
  await page.goto(`/process/internal/${code}`)
  const review = page.getByRole('button', { name: 'Review sample · review' })
  await expect(review).toBeVisible()
  await page.getByRole('textbox', { name: /^(Title|Titre)$/ }).fill('Updated calendar review')
  const saving = page.waitForResponse(response => response.request().method() === 'PUT'
    && response.url().endsWith(`/api/processes/internal/definitions/${code}`))
  await page.getByRole('button', { name: /^(Save|Enregistrer)$/ }).click()
  const saved = await saving
  expect(saved.ok(), await saved.text()).toBeTruthy()
  expect((await saved.json()).graph.variables[0].type).toBe('date')
  await page.reload()
  await expect(review).toBeVisible()
  await expect(page.getByRole('textbox', { name: /^(Title|Titre)$/ })).toHaveValue('Updated calendar review')
  await page.screenshot({ path: testInfo.outputPath('calendar-review.png'), animations: 'disabled' })
  expect(errors()).toEqual([])
})
