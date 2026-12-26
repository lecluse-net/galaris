import { test, expect } from '@playwright/test'
import { fixtureClient, seedAccount } from '../account.mjs'
import { notificationPrompt } from '../notification-prompt.mjs'
import { prepareClipboard } from '../clipboard.mjs'

const trace = { result: { error: 'Synthetic timeout', success: false } }

async function seedJournal() {
  const account = await seedAccount()
  const db = fixtureClient()
  await db.connect()
  try {
    const { rows } = await db.query(`WITH patterns AS (
        INSERT INTO failure_patterns(id, fingerprint, kind, category, title, first_seen_at, last_seen_at)
        SELECT gen_random_uuid(), gen_random_uuid()::text, 'llm', 'timeout', message, now(), now()
        FROM unnest($1::text[]) AS messages(message)
        WHERE current_database()='rust_test' AND current_user='rust_test'
        RETURNING id, kind, category, title
      )
      INSERT INTO failure_incidents(id, pattern_id, idempotency_key, kind, category, phase,
        severity, error_type, error_message, occurred_at)
      SELECT gen_random_uuid(), id, 'synthetic:' || id::text, kind, category, 'execution',
        'error', 'TimeoutError', title, now() FROM patterns
      RETURNING id, pattern_id, error_message`, [[
      `Synthetic request timeout ${account.agent_id}`,
      `Synthetic stream timeout ${account.agent_id}`,
    ]])
    expect(rows).toHaveLength(2)
    const [first, other] = rows
    await db.query(`INSERT INTO failure_incident_traces(incident_id, schema_version, payload, content_hash, byte_size)
      VALUES ($1, 'galaris.failure-trace/v1', $2, repeat('a', 64), octet_length($2::jsonb::text))`, [first.id, trace])
    return {
      ...account,
      incident_id: first.id, pattern_id: first.pattern_id, incident_message: first.error_message,
      other_incident_id: other.id, other_pattern_id: other.pattern_id, other_message: other.error_message,
    }
  } finally {
    await db.end()
  }
}

test('the failure journal can copy a trace, remove one group and then empty the remaining journal', async ({ page, context, browserName }) => {
  await prepareClipboard(context, browserName)
  const fixture = await seedJournal()
  await page.addLocatorHandler(notificationPrompt(page), prompt =>
    prompt.getByRole('button', { name: /^(Plus tard|Later)$/, exact: true }).click())
  await page.goto('/user/login')
  await page.locator('input[type=email]').fill(fixture.email)
  await page.locator('input[type=password]').fill(fixture.password)
  await page.locator('button[type=submit]').click()
  await expect(page.locator('.user-menu-wrapper').first()).toBeVisible()
  await page.goto('/params')
  const journal = page.getByRole('complementary').getByRole('link', { name: 'Journal des échecs', exact: true })
  await expect(journal).toHaveAttribute('href', '/incident')
  const loaded = page.waitForResponse(response => response.url().includes('/api/incidents?'))
  await journal.click()
  expect((await loaded).status()).toBe(200)
  await expect(page).toHaveURL(/\/incident$/)
  const content = page.locator('.q-page')
  await expect(content.getByRole('heading', { name: 'Journal des échecs', exact: true })).toBeVisible()
  await expect(content.getByRole('tab', { name: 'Occurrences' })).toBeVisible()
  await expect(content.getByRole('tab', { name: 'Motifs regroupés' })).toBeVisible()
  const occurrenceTable = content.getByRole('table').filter({
    has: page.getByRole('columnheader', { name: 'Survenu le', exact: true }),
  })
  const patternTable = content.getByRole('table').filter({
    has: page.getByRole('columnheader', { name: 'Dernière occurrence', exact: true }),
  })
  const occurrence = occurrenceTable.getByText(fixture.incident_message, { exact: true })
  const otherOccurrence = occurrenceTable.getByText(fixture.other_message, { exact: true })
  await expect(occurrence).toBeVisible()

  await occurrence.click()
  const detail = page.getByRole('dialog')
  const editor = detail.getByRole('textbox', { name: 'JSON' })
  await expect(editor).not.toBeEditable()
  const copy = detail.getByRole('button', { name: /Copier/ })
  await copy.press('Enter')
  const displayed = await editor.inputValue()
  expect(JSON.parse(displayed)).toEqual(trace)
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(displayed)
  await copy.press('Escape')
  await expect(detail).toBeHidden()

  const emptyLog = content.getByRole('button', { name: 'Vider le journal des erreurs' })
  const confirmation = page.getByRole('dialog', { name: 'Vider le journal des erreurs ?' })
  await emptyLog.click()
  await confirmation.getByRole('button', { name: 'Annuler' }).click()
  await expect(confirmation).toBeHidden()
  await expect(occurrence).toBeVisible()

  const patterns = page.waitForResponse(response => response.url().includes('/api/incidents/patterns'))
  await content.getByRole('tab', { name: 'Motifs regroupés' }).click()
  const initialPatterns = await patterns
  expect(initialPatterns.status()).toBe(200)
  expect((await initialPatterns.json()).items.map(item => item.id)).toContain(fixture.pattern_id)

  const patternTab = content.getByRole('tab', { name: 'Motifs regroupés' })
  const occurrencesTab = content.getByRole('tab', { name: 'Occurrences' })
  const patternRow = patternTable.getByRole('row').filter({ hasText: fixture.incident_message })
  const removePattern = patternRow.getByRole('button', { name: 'Supprimer ce motif et ses erreurs' })
  const patternConfirmation = page.getByRole('dialog', { name: 'Supprimer ce motif d’échec ?' })
  const confirmDeletion = patternConfirmation.getByRole('button', { name: 'Supprimer', exact: true })
  await removePattern.click()
  await expect(patternConfirmation).toContainText(fixture.incident_message)
  await expect(confirmDeletion).toBeFocused()
  await confirmDeletion.press('Escape')
  await expect(patternConfirmation).toBeHidden()
  await expect(patternRow).toBeVisible()

  const remove = page.waitForResponse(response => response.request().method() === 'DELETE' && response.url().endsWith(`/api/incidents/patterns/${fixture.pattern_id}`))
  const afterRemove = page.waitForResponse(response => response.request().method() === 'GET' && response.url().includes('/api/incidents/patterns?'))
  await removePattern.click()
  await expect(confirmDeletion).toBeFocused()
  await confirmDeletion.press('Enter')
  expect((await remove).status()).toBe(204)
  const remaining = (await (await afterRemove).json()).items.map(item => item.id)
  expect(remaining).not.toContain(fixture.pattern_id)
  expect(remaining).toContain(fixture.other_pattern_id)
  await expect(patternRow).toBeHidden()
  const afterRemoveOccurrences = page.waitForResponse(response => response.url().includes('/api/incidents?'))
  await occurrencesTab.click()
  const remainingOccurrences = (await (await afterRemoveOccurrences).json()).items.map(item => item.id)
  expect(remainingOccurrences).not.toContain(fixture.incident_id)
  expect(remainingOccurrences).toContain(fixture.other_incident_id)
  await expect(otherOccurrence).toBeVisible()
  await expect(occurrence).toBeHidden()
  await patternTab.click()
  await expect(patternTable.getByRole('row').filter({ hasText: fixture.other_message })).toBeVisible()

  await emptyLog.click()
  const purge = page.waitForResponse(response => response.request().method() === 'DELETE' && response.url().endsWith('/api/incidents/cleanup'))
  const refreshedPatterns = page.waitForResponse(response => response.url().includes('/api/incidents/patterns'))
  await confirmation.getByRole('button', { name: 'Purger' }).click()
  expect((await purge).status()).toBe(204)
  expect((await (await refreshedPatterns).json()).items.map(item => item.id)).not.toContain(fixture.other_pattern_id)

  const refreshedOccurrences = page.waitForResponse(response => response.url().includes('/api/incidents?'))
  await occurrencesTab.click()
  expect((await (await refreshedOccurrences).json()).items.map(item => item.id)).not.toContain(fixture.other_incident_id)
  await expect(otherOccurrence).toBeHidden()
  await expect(content).not.toContainText(/Laboratoire|Ajouter un cas au Lab/)
  await page.goto('/lab')
  await expect(page.locator('.lab-home').locator('a[href="/incident"]')).toHaveCount(0)
})
