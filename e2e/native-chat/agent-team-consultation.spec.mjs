import { expect, test } from '@playwright/test'
import { consultTeamAgents, consultTeamConnections, northAgent, southAgent, teamConnector } from '../agent-team-consultation.mjs'
import { collectPageErrors } from '../page-errors.mjs'
import { expectApi, signIn, watchApi } from './fixture.mjs'

const bearer = token => ({ Authorization: `Bearer ${token}` })
const withConnections = process.env.NATIVE_CHAT_PROFILE === 'agent-team-connections'

async function json(response) {
  expect(response.ok(), await response.text()).toBe(true)
  return response.json()
}

test(`team agent consultation${withConnections ? ' and read-only connections' : ''} honors a live membership removal`, async ({ page, request }, info) => {
  const seen = watchApi(page)
  const errors = collectPageErrors(page)
  try {
    const login = page.waitForResponse(response => response.request().method() === 'POST'
      && new URL(response.url()).pathname === '/api/auth/login-json')
    await signIn(page, seen)
    const headers = bearer((await json(await login)).access_token)
    const { id: reader } = await json(await request.get('/api/auth/me', { headers }))
    const roster = await json(await request.get('/api/agents', { headers }))
    expect(roster.map(agent => agent.first_name).sort()).toEqual([northAgent, southAgent])
    const north = roster.find(agent => agent.first_name === northAgent)
    const south = roster.find(agent => agent.first_name === southAgent)
    expect(north.team_ids).toHaveLength(1)
    const northConnection = (await json(await request.get('/api/connections/overview', { headers })))
      .find(connection => connection.agent_id === north.id)
    expect(northConnection).toMatchObject({ active: true, managed: false, params: {} })
    expect(await json(await request.get(`/api/connections/${northConnection.id}`, { headers })))
      .toMatchObject({ id: northConnection.id, managed: false })

    await consultTeamAgents(page, 'Synthetic South')
    if (withConnections) {
      const options = '/api/connections/service-options'
      const serviceOptions = await json(await request.get(options, { headers }))
      const option = serviceOptions.find(service => service.id === northConnection.service_id)
      expect(option).toMatchObject({ label: teamConnector })
      expect(option.global_params).toEqual({})
      expect(JSON.stringify(option)).not.toContain('synthetic-team-global.invalid')
      await consultTeamConnections(page)
      await expectApi(seen, 'GET', options)
    }
    const refused = await request.put(`/api/agents/${north.id}`, { headers, data: { first_name: 'Denied agent edit' } })
    expect(refused.status(), await refused.text()).toBe(403)

    const manager = await json(await request.post('/api/auth/login-json', { data: {
      email: 'native-chat-owner@example.com', password: process.env.NATIVE_CHAT_TEST_PASSWORD,
    } }))
    const membership = await request.put(`/api/teams/${north.team_ids[0]}/humans/${reader}`, {
      headers: bearer(manager.access_token), data: { present: false },
    })
    expect(membership.status(), await membership.text()).toBe(204)

    // Keep using the exact same reader session. Reload the page, not the role.
    expect((await request.get(`/api/agents/${north.id}`, { headers })).status()).toBe(404)
    expect((await request.get(`/api/connections/${northConnection.id}`, { headers })).status()).toBe(404)
    expect((await json(await request.get(`/api/agents/${south.id}`, { headers }))).id).toBe(south.id)
    expect((await json(await request.get('/api/connections/overview', { headers })))
      .some(connection => connection.id === northConnection.id)).toBe(false)

    await page.goto('/agent')
    await expect(page.getByText(southAgent, { exact: true })).toBeVisible()
    await expect(page.getByText(northAgent, { exact: true })).toHaveCount(0)
    await expect(page.getByRole('button', { name: 'Edit agent', exact: true })).toHaveCount(0)
    if (withConnections) {
      await page.goto('/services?tab=connections')
      await page.getByRole('combobox', { name: 'Filter by agent', exact: true }).click()
      await expect(page.getByRole('option', { name: southAgent, exact: true })).toBeEnabled()
      await expect(page.getByRole('option', { name: northAgent, exact: true })).toHaveCount(0)
      await expect(page.getByText(teamConnector, { exact: true })).toHaveCount(0)
    }
    expect(seen.filter(event => event.path.startsWith('/api/__test'))).toEqual([])
    expect(errors()).toEqual([])
  } finally {
    await info.attach('agent-team-api-statuses', { contentType: 'application/json', body: JSON.stringify(seen) })
  }
})
