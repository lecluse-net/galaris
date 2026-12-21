import { test, expect } from '@playwright/test'
import { randomUUID } from 'node:crypto'
import { fixtureClient, seedAccount } from '../account.mjs'
import { notificationPrompt } from '../notification-prompt.mjs'

async function seedCampaigns() {
  const db = fixtureClient()
  await db.connect()
  try {
    const name = `Synthetic planner ${randomUUID().slice(-8)}`
    const config = {
      model: { code: 'synthetic-judge', binding: 'synthetic-model' },
      rubric: { version: 'synthetic/v1', critical_failure_cap_percent: 40,
        dimensions: [{ code: 'grounding', weight_percent: 100, label: 'Grounding', criteria: 'Use only given facts' }] },
      pass_threshold: 75, reasoning_effort: null,
    }
    const run = randomUUID()
    const { rowCount } = await db.query(`WITH dataset AS (
        INSERT INTO lab_evaluation_datasets(id,mechanism,name,updated_at)
        SELECT gen_random_uuid(),'planner',$1,now() WHERE current_database()='rust_test' RETURNING id
      ), run AS (
        INSERT INTO lab_evaluation_runs(id,dataset_id,status,total_cases,completed_cases,judged_cases)
        SELECT $2,id,'completed',2,2,2 FROM dataset RETURNING id
      ), outputs AS (
        INSERT INTO lab_evaluation_run_cases(id,run_id,case_snapshot,actual_output,score_details)
        SELECT gen_random_uuid(),id,jsonb_build_object('name',label,'input_data',jsonb_build_object('variable_value',label),
          'expected_output','{}'::jsonb),'{"text":"Synthetic plan"}','{"candidate_status":"completed"}'
        FROM run CROSS JOIN (VALUES ('Plan a workshop'), ('Plan a picnic')) cases(label) RETURNING id
      ), campaigns AS (
        INSERT INTO lab_judgment_campaigns(id,run_id,sequence,status,configuration)
        SELECT gen_random_uuid(),id,n,'completed',$3 FROM run CROSS JOIN generate_series(1,2) n RETURNING id,sequence
      )
      INSERT INTO lab_judgment_results(id,campaign_id,result_id,status,verdict,score_percent,output)
      SELECT gen_random_uuid(),campaigns.id,outputs.id,'completed','pass',70+10*sequence,'{"rubric_version":"synthetic/v1"}'
      FROM campaigns CROSS JOIN outputs`, [name, run, config])
    expect(rowCount).toBe(4)
    return { name, run }
  } finally { await db.end() }
}

async function seedPlannerWork(agent) {
  const db = fixtureClient()
  await db.connect()
  try {
    const work = randomUUID()
    const result = await db.query(`WITH source AS (
        INSERT INTO work(id,agent_id,label,objective,revision,ai,cost,status)
        SELECT $1,$2,'Captured report','Prepare a report',1,true,0,'SUCCESS' WHERE current_database()='rust_test'
        RETURNING id
      )
      INSERT INTO llm_calls(id,work_id,started_at,created_at,updated_at,status,provider_name,
        effective_model,requested_model,stream,request_messages,prompt,system_prompt,response_text,
        reasoning,tool_calls,usage,input_tokens,output_tokens,total_tokens,cache_read_tokens,
        cache_write_tokens,reasoning_tokens,duration)
      SELECT gen_random_uuid(),id,now(),now(),now(),'completed','Synthetic','effective','requested',false,
        '[]','Plan the report','You are the Planner. You receive an objective. Use the synthetic template.','','',
        '[{"arguments":{"clarification_questions":["Which report?"]}}]','{}',0,0,0,0,0,0,0 FROM source`, [work, agent])
    expect(result.rowCount).toBe(1)
    return work
  } finally { await db.end() }
}

async function signIn(page) {
  const fixture = await seedAccount()
  await page.addLocatorHandler(notificationPrompt(page), prompt => prompt.getByRole('button', { name: 'Plus tard', exact: true }).click())
  const refresh = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
  await page.goto('/user/login')
  await refresh
  await page.locator('input[type=email]').fill(fixture.email)
  await page.locator('input[type=password]').fill(fixture.password)
  const login = page.waitForResponse('**/api/auth/login-json')
  await page.locator('button[type=submit]').click()
  await expect(page.locator('.user-menu-wrapper').first()).toBeVisible()
  const session = await (await login).json()
  return { agent_id: fixture.agent_id, headers: { Authorization: `Bearer ${session.access_token}` } }
}

test('judge repeatability reads saved campaigns through the real API and reopens on mobile', async ({ page }) => {
  await signIn(page)
  const fixture = await seedCampaigns()
  const failures = []
  page.on('pageerror', error => failures.push(error.message))
  page.on('response', response => {
    if (new URL(response.url()).pathname.startsWith('/api/') && response.status() >= 400) failures.push(`${response.status()} ${response.url()}`)
  })
  await openLab(page, 'planner')
  await expect(page.getByRole('combobox', { name: 'Jeu de tests', exact: true })).toHaveValue(fixture.name)
  await page.getByRole('tab', { name: 'Benchmarks', exact: true }).click()
  for (const width of [1440, 390]) {
    await page.setViewportSize({ width, height: 900 })
    const results = page.waitForResponse(response => response.url().endsWith(`/runs/${fixture.run}/judge-repeatability`))
    await page.getByRole('button', { name: 'Visualiser', exact: true }).click()
    expect((await results).ok()).toBeTruthy()
    const dialog = page.getByRole('dialog')
    const panel = dialog.getByRole('region', { name: 'Répétabilité du juge', exact: true })
    await expect(panel.getByText('4/4 jugements exploitables · 0 absents · 0 invalides')).toBeVisible()
    await expect(panel.getByText('2 sorties jugées au moins deux fois · 2 paires de jugements')).toBeVisible()
    await expect(panel).toContainText('moyenne par cas 10')
    await expect(panel).toContainText('Moins de 20 cas distincts')
    await panel.getByRole('button', { name: 'Actualiser le rapport', exact: true }).press('Enter')
    await expect(panel.getByText('4/4 jugements exploitables · 0 absents · 0 invalides')).toBeVisible()
    const scoreEstimate = panel.getByText(/2 cas distincts.*moyenne par cas 10/)
    await scoreEstimate.scrollIntoViewIfNeeded()
    await expect(scoreEstimate).toBeInViewport({ ratio: 1 })
    await page.screenshot({ path: test.info().outputPath(`lab-repeatability-${width}.png`), animations: 'disabled' })
    await dialog.getByRole('button', { name: 'Fermer', exact: true }).click()
    await expect(dialog).toHaveCount(0)
  }
  expect(failures).toEqual([])
})

async function openLab(page, slug) {
  // Use the app navigation: a full document teardown aborts unrelated dashboard
  // requests and WebKit reports those aborts as page errors in the next scenario.
  await page.getByRole('link', { name: 'Laboratoire', exact: true }).click()
  await page.locator(`.lab-home a[href="/lab/${slug}"]`).click()
  await expect(page).toHaveURL(new RegExp(`/lab/${slug}$`))
}

test('every lab exposes its single variable and result', async ({ page }) => {
  await signIn(page)
  const errors = []
  page.on('pageerror', error => errors.push(error.message))
  for (const slug of ['dispatcher', 'planner', 'topic-detection', 'memory-extraction', 'learning', 'goal-tracking', 'work-executor', 'conversation-executor', 'voice-executor']) {
    await openLab(page, slug)
    await expect(page.locator('.contract-summary')).toContainText('Variable testée')
    await expect(page.locator('.contract-summary')).toContainText('Résultat à tester')
  }
  await openLab(page, 'ai-evaluations')
  await page.getByText('Tester et juger les diagnostics', { exact: true }).click()
  await expect(page.locator('.contract-summary')).toContainText('Dossier d’exécution')
  expect(errors).toEqual([])
})

test('shared settings belong to the dataset and history belongs to each item on desktop and mobile', async ({ page }) => {
  await signIn(page)
  const errors = []
  page.on('pageerror', error => errors.push(error.message))
  await openLab(page, 'planner')
  await page.getByRole('button', { name: 'Nouveau jeu', exact: true }).click()
  let dialog = page.getByRole('dialog').last()
  await dialog.getByLabel('Nom', { exact: true }).fill(`Planner browser ${Date.now()}`)
  await dialog.getByRole('button', { name: 'Créer', exact: true }).click()
  await expect(dialog).not.toBeVisible()
  await page.getByRole('tab', { name: 'Paramètres du jeu', exact: true }).click()
  await expect(page.locator('[data-parameter="history"]')).toHaveCount(0)
  await page.getByRole('button', { name: 'Développer "Consignes et objectifs"', exact: true }).click()
  const contractParameter = page.locator('[data-parameter="result_contract"]')
  await contractParameter.getByRole('button', { name: 'Développer "Contraintes du résultat"', exact: true }).press('Enter')
  await contractParameter.locator('textarea').fill('{"format":"report"}')
  const savedDataset = page.waitForResponse(response => response.request().method() === 'PATCH' && /\/datasets\//.test(response.url()))
  await page.getByRole('button', { name: 'Enregistrer', exact: true }).click()
  await savedDataset
  await page.getByRole('tab', { name: 'Items', exact: true }).click()
  await page.getByRole('button', { name: 'Nouvel item', exact: true }).click()
  dialog = page.getByRole('dialog').last()
  await dialog.getByLabel('Nom', { exact: true }).fill('Prepare the report')
  await dialog.getByRole('button', { name: 'Créer', exact: true }).click()
  dialog = page.getByRole('dialog').last()
  await dialog.getByLabel('Variable : Objectif', { exact: true }).fill('Prepare a verified report')
  await expect(dialog.locator('[data-parameter="result_contract"]')).toHaveCount(0)
  const history = [{ text: 'Previous request', role: 'human' }]
  await dialog.locator('[data-parameter="history"] .q-item').first().click()
  await dialog.locator('[data-parameter="history"] textarea').fill(JSON.stringify(history))
  const previewResponse = page.waitForResponse(response => response.url().endsWith('/preview'))
  await dialog.getByRole('button', { name: 'Prévisualiser les entrées', exact: true }).click()
  const preview = await (await previewResponse).json()
  expect(preview.input.variable_value).toBe('Prepare a verified report')
  expect(preview.parameters.result_contract).toEqual({ format: 'report' })
  expect(preview.origins.result_contract).toBe('dataset')
  expect(Object.keys(preview.input)).toEqual(['variable_value', 'context'])
  expect(preview.input.context.history).toEqual(history)
  expect(preview.native_input.history).toEqual(history)
  expect(preview.origins.history).toBe('item')
  expect(preview.origins.language).toBe('dataset')
  await dialog.getByRole('button', { name: 'Enregistrer', exact: true }).click()
  await expect(dialog).toHaveCount(0)
  await page.setViewportSize({ width: 390, height: 844 })
  // The responsive table changes after Quasar's screen update. Target the mobile
  // control, not the desktop button that can disappear between pointer events.
  await page.locator('.q-table__grid-content').getByRole('button', { name: 'Visualiser', exact: true }).click()
  await expect(page.getByRole('dialog').getByLabel('Variable : Objectif', { exact: true })).toHaveValue('Prepare a verified report')
  await page.getByRole('dialog').locator('[data-parameter="history"] .q-item').first().click()
  await expect(page.getByRole('dialog').locator('[data-parameter="history"] textarea')).toHaveValue(/Previous request/)
  await page.keyboard.press('Escape')
  expect(errors).toEqual([])
})


test('capture differences require explicit confirmation and cancellation adds nothing', async ({ page, request }, testInfo) => {
  const account = await signIn(page)
  const work = await seedPlannerWork(account.agent_id)
  await openLab(page, 'planner')
  await page.getByRole('button', { name: 'Nouveau jeu', exact: true }).click()
  let dialog = page.getByRole('dialog').last()
  await dialog.getByLabel('Nom', { exact: true }).fill(`Shared parameters ${testInfo.testId} ${testInfo.repeatEachIndex}`)
  const created = page.waitForResponse(response => response.request().method() === 'POST' && response.url().endsWith('/planner/datasets'))
  await dialog.getByRole('button', { name: 'Créer', exact: true }).click()
  const response = await created
  expect(response.ok(), await response.text()).toBeTruthy()
  await expect(dialog).not.toBeVisible()
  await page.getByRole('tab', { name: 'Items', exact: true }).click()
  const captures = []
  const dataset = await response.json()
  const cases = `/api/evaluation/planner/datasets/${dataset.id}/cases`
  const endpoint = `${cases}/from-work`
  async function persistedCases() {
    const response = await request.get(cases, { headers: account.headers })
    expect(response.ok()).toBeTruthy()
    return response.json()
  }
  page.on('request', request => {
    if (request.url().endsWith(endpoint)) captures.push(request.postDataJSON())
  })
  await page.getByRole('button', { name: 'Capturer une source', exact: true }).click()
  dialog = page.getByRole('dialog').last()
  await dialog.getByLabel('URI du travail source', { exact: true }).fill(`galaris://work/${work}`)
  const mismatch = page.waitForResponse(response => response.url().endsWith(endpoint))
  await dialog.getByRole('button', { name: 'Capturer le travail', exact: true }).click()
  const conflict = await mismatch
  expect(conflict.status()).toBe(409)
  const { detail } = await conflict.json()
  expect(detail.code).toBe('dataset_parameters_mismatch')
  expect(detail.differences).toContainEqual(expect.objectContaining({ name: 'system_prompt' }))
  const confirmation = page.getByRole('dialog').filter({ hasText: 'Les paramètres de la source diffèrent' })
  await expect(confirmation).toContainText('Shared parameters')
  await expect(confirmation).toContainText('Dans la source')
  await expect(confirmation).toContainText('Dans le jeu de tests')
  expect(captures).toHaveLength(1)
  await confirmation.getByRole('button', { name: 'Annuler', exact: true }).click()
  await expect(confirmation).not.toBeVisible()
  expect(captures).toHaveLength(1)
  expect(await persistedCases()).toEqual([])
  const retry = page.waitForResponse(response => response.url().endsWith(endpoint))
  await dialog.getByRole('button', { name: 'Capturer le travail', exact: true }).click()
  const retried = await retry
  expect(retried.status()).toBe(409)
  const token = (await retried.json()).detail.confirmation_token
  expect(token).toBeTruthy()
  await confirmation.getByRole('button', { name: 'Ajouter avec les paramètres du jeu', exact: true }).click()
  await expect(page.getByRole('dialog').getByLabel('Variable : Objectif', { exact: true })).toHaveValue('Prepare a report')
  expect(captures).toHaveLength(3)
  expect(captures[2].confirmation_token).toBe(token)
  expect(await persistedCases()).toMatchObject([{ source_work_id: work, input_data: { variable_value: 'Prepare a report' } }])
  await expect(page.getByRole('dialog').locator('[data-parameter="language"]')).toHaveCount(0)
  await expect(page.getByRole('dialog').locator('[data-parameter="history"]')).toHaveCount(1)
})
