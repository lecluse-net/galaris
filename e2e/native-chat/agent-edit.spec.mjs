import { expect, test } from '@playwright/test'
import { expectApi, signIn, watchApi } from './fixture.mjs'

const code = 'synthetic-browser-harness-keeper'
const beforeName = 'Synthetic Harness Keeper'
const afterName = 'Renamed Harness Keeper'

test('edits an agent without changing its local Harness or offering a remote installation', async ({ page }, info) => {
  const seen = watchApi(page)
  try {
    await signIn(page, seen)
    const loading = page.waitForResponse(response => response.request().method() === 'GET'
      && new URL(response.url()).pathname === '/api/agents')
    await page.goto('/agent')
    const roster = await loading
    expect(roster.status()).toBe(200)
    const agent = (await roster.json()).find(item => item.code === code)
    expect(agent).toMatchObject({ agent_driver: 'internal', task_harness_id: null })
    const selection = `/api/harnesses/agents/${agent.id}`
    const card = name => page.locator('.agent-card').filter({ has: page.getByText(name, { exact: true }) })
    await card(beforeName).getByRole('button', { name: 'Edit agent', exact: true }).click()
    await expectApi(seen, 'GET', '/api/agents/drivers')
    await expectApi(seen, 'GET', '/api/harnesses/catalog')
    await expectApi(seen, 'GET', selection)

    const dialog = page.getByRole('dialog').filter({ has: page.getByLabel('First name *', { exact: true }) })
    const harness = dialog.getByLabel('Harness', { exact: true })
    await expect(harness).toHaveValue('Pydantic AI')
    await harness.click()
    await expect(page.getByRole('option', { name: 'Pydantic AI', exact: true })).toBeVisible()
    await expect(page.getByRole('option', { name: 'Synthetic external option', exact: true })).toHaveCount(0)
    await page.getByRole('option', { name: 'Pydantic AI', exact: true }).click()
    await dialog.getByLabel('First name *', { exact: true }).fill('Renamed')
    const save = dialog.getByRole('button', { name: 'Edit', exact: true })
    await expect(save).toBeEnabled()
    await save.click()
    await expectApi(seen, 'PUT', `/api/agents/${agent.id}`)
    await expect(dialog).toBeHidden()
    await expect(card(afterName)).toBeVisible()
    expect(seen.filter(event => event.method === 'PUT' && event.path === selection)).toEqual([])

    const since = seen.length
    await page.reload()
    await card(afterName).getByRole('button', { name: 'Edit agent', exact: true }).click()
    await expectApi(seen, 'GET', selection, 200, since)
    await expect(harness).toHaveValue('Pydantic AI')
    await expect(dialog.getByLabel('First name *', { exact: true })).toHaveValue('Renamed')
  } finally {
    await info.attach('agent-editor-api-statuses', { contentType: 'application/json', body: JSON.stringify(seen) })
  }
})
