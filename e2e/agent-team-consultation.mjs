import { expect } from '@playwright/test'

export const northAgent = 'Synthetic North Agent'
export const southAgent = 'Synthetic South Agent'
export const teamConnector = 'Synthetic team connector'
export const teamProfile = 'Synthetic team profile'

// Used by the release scenario and the isolated native profile. Only their
// fixture preparation differs. No route responses are intercepted here.
export async function consultTeamAgents(page, southTeam) {
  await page.goto('/agent')
  const north = page.getByText(northAgent, { exact: true })
  const south = page.getByText(southAgent, { exact: true })
  await expect(north).toBeVisible()
  await expect(south).toBeVisible()
  await expect(page.locator('.agent-card')).toHaveCount(2)
  await page.getByRole('tab', { name: southTeam, exact: true }).click()
  await expect(north).toHaveCount(0)
  await expect(south).toBeVisible()
  await page.locator('.agent-card').getByText(teamProfile, { exact: true }).click()
  const profile = page.getByRole('dialog')
  await expect(profile.getByText(teamProfile, { exact: true })).toBeVisible()
  await expect(profile.getByRole('button', { name: 'Save', exact: true })).toHaveCount(0)
  await page.keyboard.press('Escape')
  await expect(profile).toHaveCount(0)
}

export async function consultTeamConnections(page) {
  await page.goto('/services?tab=connections')
  const filter = page.getByRole('combobox', { name: 'Filter by agent', exact: true })
  await filter.click()
  const northOption = page.getByRole('option', { name: northAgent, exact: true })
  await expect(northOption).toBeEnabled()
  await expect(page.getByRole('option', { name: southAgent, exact: true })).toBeEnabled()
  await northOption.click()
  await expect(filter.locator('..')).toContainText(northAgent)
  await expect(page.getByRole('button', { name: 'New Connection', exact: true })).toHaveCount(0)
  const teamConnection = page.locator('.connection-table tbody tr').filter({ hasText: teamConnector })
  await teamConnection.getByRole('button', { name: 'View connection', exact: true }).click()
  const connection = page.getByRole('dialog')
  await expect(connection.getByText('Read only', { exact: true })).toBeVisible()
  await expect(connection.getByText(northAgent, { exact: true })).toBeVisible()
  await expect(connection.getByText(teamConnector, { exact: true })).toBeVisible()
}
