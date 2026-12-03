import { expect, test } from '@playwright/test'
import { expectApi, signIn, watchApi } from './fixture.mjs'

const provider = 'http://127.0.0.1:19091'
const route = '/api/llm/me/transcription'
const title = 'Abandoned synthetic dictation Goal'
const manual = 'Synthetic objective'
const prefix = 'record blue petals'
const transcript = 'record blue petals in the laboratory.'

test('New Goal dictates two real microphone snapshots without persisting its canceled draft', async ({ context, page, request }, info) => {
  await context.grantPermissions(['microphone'], { origin: 'http://localhost:8484' })
  const statuses = watchApi(page)
  const goalsCreated = []
  page.on('request', candidate => {
    if (candidate.method() === 'POST' && new URL(candidate.url()).pathname === '/api/goals') goalsCreated.push(candidate.url())
  })
  const state = async () => (await request.get(`${provider}/fixture/state`)).json()
  const release = number => request.post(`${provider}/fixture/release/${number}`)
  const isSnapshot = response => response.request().method() === 'POST' && new URL(response.url()).pathname === route
  const assertSnapshot = async (response, text) => {
    expect(response.status()).toBe(200)
    expect(response.request().headers()['content-type']).toContain('multipart/form-data')
    expect(response.headers()['cache-control']).toBe('no-store')
    expect(await response.json()).toEqual({ text })
  }

  try {
    await signIn(page, statuses)
    await page.goto('/goal')
    await expectApi(statuses, 'GET', '/api/goals')
    await page.getByRole('button', { name: 'New Goal', exact: true }).click()
    const goal = page.getByRole('dialog')
    await goal.getByRole('textbox', { name: 'Title', exact: true }).fill(title)
    const editor = goal.locator('[data-editor-surface]')
    await editor.fill(manual)
    await editor.press('End')
    await expect(editor).toHaveText(manual)

    await goal.getByRole('button', { name: 'Dictate', exact: true }).click()
    const finish = goal.getByRole('button', { name: 'Finish dictation', exact: true })
    await expect(finish).toBeEnabled()
    await expect.poll(async () => (await state()).length, { intervals: [25, 50, 100] }).toBe(1)
    // Let stopping the real MediaRecorder produce the final cumulative
    // snapshot while the provider holds its response to the first one.
    await finish.click()
    const first = page.waitForResponse(isSnapshot)
    expect((await release(1)).status()).toBe(204)
    await assertSnapshot(await first, prefix)
    await expect(editor).toHaveText(`${manual} ${prefix}`)

    await expect.poll(async () => (await state()).length).toBe(2)
    const second = page.waitForResponse(isSnapshot)
    expect((await release(2)).status()).toBe(204)
    await assertSnapshot(await second, transcript)
    await expect(editor).toHaveText(`${manual} ${transcript}`)
    await expect(goal.getByRole('textbox', { name: 'Title', exact: true })).toHaveValue(title)
    await expect(goal.getByRole('button', { name: 'Dictate', exact: true })).toBeEnabled()

    const snapshots = await state()
    expect(snapshots).toEqual(Array.from({ length: 2 }, () => ({
      model: 'openai/whisper-large-v3', language: 'en', format: 'webm', bytes: expect.any(Number),
    })))
    expect(snapshots[0].bytes).toBeGreaterThan(4)
    expect(snapshots[1].bytes).toBeGreaterThan(snapshots[0].bytes)
    await info.attach('provider-snapshots', { body: JSON.stringify(snapshots), contentType: 'application/json' })

    await goal.getByRole('button', { name: 'Cancel', exact: true }).click()
    await expect(goal).toHaveCount(0)
    await expect(page.getByText(title, { exact: true })).toHaveCount(0)
    expect(goalsCreated).toEqual([])
  } finally {
    await Promise.all([release(1), release(2)]).catch(() => undefined)
    await info.attach('api-statuses', { body: JSON.stringify(statuses), contentType: 'application/json' })
  }
})
