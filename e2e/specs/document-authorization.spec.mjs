import { test } from '../document-authorization.mjs'
import { expect } from '@playwright/test'
import { collectPageErrors } from '../page-errors.mjs'

for (const scenario of [
  { name: 'approve creation and background update', create: true, update: true, width: 1440 },
  { name: 'deny creation', create: false, update: false, width: 390 },
  { name: 'approve creation then deny background update', create: true, update: false, width: 390 },
]) {
  test(`document authorization: ${scenario.name}`, async ({ page, authorization }, testInfo) => {
    test.setTimeout(120_000)
    await page.setViewportSize({ width: scenario.width, height: 1000 })
    const errors = collectPageErrors(page)
    const { account: fixture, read } = authorization
    const refresh = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
    await page.goto('/user/login')
    await refresh
    await page.locator('input[type=email]').fill(fixture.email)
    await page.locator('input[type=password]').fill(fixture.password)
    await page.locator('button[type=submit]').click()
    await expect(page.locator('input[type=password]')).toHaveCount(0)
    await errors.settle()
    await page.goto(`/chat?room=${fixture.rooms[0]}`)
    await page.locator('.composer-fields textarea').fill('@work Crée un document de synthèse, puis complète-le en conservant le contenu initial.')
    await page.locator('.composer-fields textarea').press('Enter')

    // The Rust executor can only modify a document it created in this Work.
    // The embedded SDK keeps its lease while waiting for the exact MCP decision.
    const decide = async (operation, allowed) => {
      await expect.poll(async () => {
        const state = await read()
        const approval = state.approvals.at(-1)
        return approval?.function === operation && approval.status === 'pending' &&
          Boolean(approval.room) && state.attempts.at(-1)?.waiting === approval.id
      }, { timeout: 40_000 }).toBe(true)
      const state = await read()
      const approval = state.approvals.at(-1)
      expect(state.work_items).toHaveLength(1)
      expect(state.work_items[0]).toMatchObject({ leased: true, status: 'EXEC' })
      expect(approval.context).toBe(`work:${state.work_items[0].id}`)
      expect(state.attempts.at(-1)).toMatchObject({ status: 'CLAIMED', finished: false })
      if (operation === 'file_create') {
        expect(state.documents).toEqual([])
      } else {
        expect(state.approvals[0].status).toBe('completed')
        expect(state.documents).toHaveLength(1)
        expect(state.documents[0].revision).toBe(1)
        expect(state.documents[0].content).toContain('Initial content preserved.')
        expect(state.documents[0].content).not.toContain('Background work contribution.')
      }

      // Each request has its own private conversation. Reloading must recover it
      // without a second model call or an effect before the user's decision.
      await errors.settle()
      await page.goto(`/chat?room=${approval.room}`)
      const pending = page.getByRole('region', { name: 'Demande d’autorisation' }).filter({ hasText: operation })
      const action = pending.getByRole('button', { name: allowed ? 'Autoriser une fois' : 'Refuser une fois', exact: true })
      await expect(action).toBeEnabled()
      await errors.settle()
      await page.reload()
      await expect(action).toBeEnabled()
      if (operation === 'file_write') {
        await expect(pending).toContainText('Background work contribution.')
        await page.screenshot({ path: testInfo.outputPath('document-update-awaiting-consent.png'), fullPage: true })
      }
      const restored = await read()
      expect(restored.calls).toEqual(state.calls)
      expect(restored.documents).toEqual(state.documents)
      expect(restored.approvals).toEqual(state.approvals)
      const answered = page.waitForResponse(response => response.request().method() === 'POST'
        && new URL(response.url()).pathname.endsWith(`/interactions/${approval.interaction_id}/answer`))
      await action.focus()
      await page.keyboard.press('Enter')
      expect((await answered).ok()).toBeTruthy()
      return state
    }

    await decide('file_create', scenario.create)
    const waiting = scenario.create ? await decide('file_write', scenario.update) : null
    await expect.poll(async () => (await read()).work_items[0]?.status, { timeout: 40_000 }).toBe('SUCCESS')
    const final = await read()
    expect(final.attempts.at(-1)).toMatchObject({ status: 'SUCCESS', finished: true, waiting: null })
    expect(final.work_items).toHaveLength(1)
    expect(final.work_items[0]).toMatchObject({ paused: false, leased: false })
    expect(final.work_items[0].requests ?? []).toEqual([])
    const result = scenario.update ? 'Document complété' : 'Action interdite'
    expect(final.work_items[0].result).toContain(result)
    if (waiting) {
      expect(final.documents).toHaveLength(1)
      expect(final.documents[0].uri).toBe(waiting.documents[0].uri)
      expect(final.documents[0].revision).toBe(scenario.update ? 2 : 1)
      expect(final.documents[0].content.includes('Background work contribution.')).toBe(scenario.update)
      expect(final.documents[0].content).toContain('Initial content preserved.')
      // Restorable history keeps the first snapshot during the quiet period.
      expect(final.revisions).toEqual([1])
      expect(final.approvals.map(row => row.status)).toEqual(['completed', scenario.update ? 'completed' : 'denied'])
    } else {
      expect(final.documents).toEqual([])
      expect(final.revisions).toEqual([])
      expect(final.approvals.map(row => row.status)).toEqual(['denied'])
    }
    await errors.settle()
    await page.goto(`/chat?room=${fixture.rooms[0]}`)
    await expect(page.locator('.message-timeline')).toContainText(result)
    await errors.settle()
    await page.reload()
    await expect(page.locator('.message-timeline')).toContainText(result)
    expect((await read()).documents).toEqual(final.documents)
    expect((await read()).approvals).toEqual(final.approvals)
    await errors.settle()
    expect(errors()).toEqual([])
  })
}
