import { expect, test } from '@playwright/test'
import { collectPageErrors } from '../page-errors.mjs'
import { signIn, watchApi } from './fixture.mjs'

const code = 'synthetic-browser-harness-keeper'
const beforeName = 'Synthetic Harness Keeper'
const selectedName = 'Configured Harness Keeper'
const afterName = 'Restored Harness Keeper'
const internal = { internal: true, driver_code: 'internal', containerized: false, harness_id: null }
const matches = (method, path) => response => response.request().method() === method
  && new URL(response.url()).pathname === path

async function json(response, status) {
  expect(response.status(), `${response.url()}: ${await response.text()}`).toBe(status)
  return response.json()
}

test('Agent editor saves a never-provisioned Codex preference and returns to internal after real Task checks', async ({ page }, info) => {
  const seen = watchApi(page)
  const errors = collectPageErrors(page)
  const sequence = []
  try {
    await signIn(page, seen)
    const roster = page.waitForResponse(matches('GET', '/api/agents'))
    await page.goto('/agent')
    const agent = (await json(await roster, 200)).find(item => item.code === code)
    expect(agent).toMatchObject({ id: expect.any(Number), agent_driver: 'internal', task_harness_id: null })
    const agentPath = `/api/agents/${agent.id}`
    const selectionPath = `/api/harnesses/agents/${agent.id}`
    const blockersPath = `${selectionPath}/task-blockers`
    const noBlockers = { paused_tasks: [], active_count: 0, active_tasks: [] }
    const card = name => page.locator('.agent-card').filter({ has: page.getByText(name, { exact: true }) })
    const dialog = page.getByRole('dialog').filter({ has: page.getByLabel('First name *', { exact: true }) })
    const harness = dialog.getByLabel('Harness', { exact: true })
    const edit = dialog.getByRole('button', { name: 'Edit', exact: true })

    page.on('request', request => {
      const current = new URL(request.url()).pathname
      if (current === blockersPath && request.method() === 'GET') sequence.push('inspect')
      if (current === agentPath && request.method() === 'PUT') sequence.push('profile')
      if (current === selectionPath && request.method() === 'PUT') sequence.push('preference')
    })

    async function openEditor(name, choice) {
      const read = page.waitForResponse(matches('GET', selectionPath))
      await card(name).getByRole('button', { name: 'Edit agent', exact: true }).click()
      const detail = await json(await read, 200)
      await expect(harness).toHaveValue(choice)
      return detail
    }

    async function choose(label) {
      await harness.click()
      await page.getByRole('option', { name: label, exact: true }).click()
      await expect(harness).toHaveValue(label)
    }

    async function saveChoice(firstName, preference, confirm = false) {
      await dialog.getByLabel('First name *', { exact: true }).fill(firstName)
      const blockers = page.waitForResponse(matches('GET', blockersPath))
      const profile = page.waitForResponse(matches('PUT', agentPath))
      const selection = page.waitForResponse(matches('PUT', selectionPath))
      await edit.click()
      if (confirm) {
        const change = page.getByRole('dialog').filter({ hasText: 'Change harness?' })
        await expect(change).toBeVisible()
        await change.getByRole('button', { name: 'Delete and save', exact: true }).click()
      }
      expect(await json(await blockers, 200)).toEqual(noBlockers)
      const updatedAgent = await profile
      expect(updatedAgent.request().postDataJSON()).toMatchObject({ first_name: firstName })
      expect(await json(updatedAgent, 200)).toMatchObject({ id: agent.id, first_name: firstName })
      const saved = await selection
      expect(saved.request().postDataJSON()).toEqual(preference)
      const receipt = await json(saved, 202)
      await expect(dialog).toBeHidden()
      return receipt
    }

    const catalogueResponse = page.waitForResponse(matches('GET', '/api/harnesses/catalog'))
    const original = await openEditor(beforeName, 'Pydantic AI')
    expect(original).toMatchObject(internal)
    const catalogue = await json(await catalogueResponse, 200)
    const codex = catalogue.find(option => option.provider_code === 'codex')
    expect(codex).toMatchObject({ id: expect.any(String), enabled: true, selectable: true, assigned_agents: 0 })

    await choose('Codex')
    const chosen = await saveChoice('Configured', { harness_id: codex.id })
    expect(chosen).toMatchObject({ harness_id: codex.id, internal: false, containerized: true,
      provider_code: 'codex', driver_code: 'openai_messages', lifecycle_status: 'absent',
      base_url: null, model: null, token_configured: false, revision: 1, last_error: null })
    await page.reload()
    expect(await openEditor(selectedName, 'Codex')).toEqual(chosen)

    await choose('Pydantic AI')
    expect(await saveChoice('Restored', { driver_code: 'internal' }, true)).toEqual(original)
    await page.reload()
    expect(await openEditor(afterName, 'Pydantic AI')).toEqual(original)
    await expect(dialog.getByLabel('First name *', { exact: true })).toHaveValue('Restored')

    expect(sequence).toEqual(['inspect', 'profile', 'preference', 'inspect', 'profile', 'preference'])
    expect(seen.filter(event => event.path.startsWith('/api/harnesses/') && event.method !== 'GET'))
      .toEqual([{ method: 'PUT', path: selectionPath, status: 202 }, { method: 'PUT', path: selectionPath, status: 202 }])
    expect(seen.filter(event => event.path.startsWith('/api/__test'))).toEqual([])
    expect(errors()).toEqual([])
  } finally {
    await info.attach('agent-codex-native-http', {
      contentType: 'application/json', body: JSON.stringify({ seen, sequence }),
    })
  }
})
