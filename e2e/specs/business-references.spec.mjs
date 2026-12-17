import { seedAccount } from '../account.mjs'
import { createDocument } from '../documents.mjs'
import { test, expect } from '@playwright/test'
import { collectPageErrors } from '../page-errors.mjs'
import { prepareClipboard } from '../clipboard.mjs'

test('activity and topic references persist as compact cards and open modals after reloading a document', async ({ page, request, context, browserName }) => {
  await prepareClipboard(context, browserName)
  const errors = collectPageErrors(page)
  const fixture = await seedAccount()
  await page.goto('/user/login')
  await page.locator('input[type=email]').fill(fixture.email)
  await page.locator('input[type=password]').fill(fixture.password)
  const authenticated = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
  await page.locator('button[type=submit]').click()
  const session = await (await authenticated).json()
  const headers = { Authorization: `Bearer ${session.access_token}`, 'X-Editorial-Profile-Version': '1' }
  async function checked(response) { expect(response.ok(), await response.text()).toBeTruthy(); return response.json() }
  const topic = await checked(await request.post('/api/topics', { headers, data: { title: 'Synthetic reference dossier', description: 'Dossier details', keywords: [] } }))
  const work = await checked(await request.post('/api/work', { headers, data: {
    label: `Synthetic reference work ${fixture.agent_id}`, objective: '<p>Full objective kept outside the card</p>', agent_id: fixture.agent_id,
    status: 'SUCCESS', topic_id: topic.id,
  } }))
  const document = await checked(await createDocument(request, { headers, data: {
    owner_agent_id: fixture.agent_id, title: 'Synthetic reference report', node_kind: 'document', media_type: 'text/html',
    payload: { text: '<p>Preserve authored content</p>' },
  } }))
  await errors.settle()
  await page.goto(`/work?work_id=${work.id}`)
  await expect(page.getByRole('dialog').locator('.work-detail')).toContainText('Full objective kept outside the card')
  await page.keyboard.press('Escape')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await page.goto('/work?tab=work')
  const row = page.locator('.active-work-row').filter({ hasText: work.label })
  await expect(row).toBeVisible()
  await row.click({ button: 'right' })
  await page.getByRole('menuitem', { name: /^(Copy reference|Copier la référence)$/ }).click()
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(`galaris://work/${work.id}`)
  await page.goto(`/documents?document_id=${document.id}`)
  const editor = page.locator('[data-editor-surface]')
  await expect(editor).toContainText('Preserve authored content')
  await editor.click(); await page.keyboard.press('Control+End'); await page.keyboard.press('Enter')
  if (browserName === 'chromium') await page.keyboard.press('Control+v')
  else {
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(`galaris://work/${work.id}`)
    await editor.evaluate(async element => {
      const clipboardData = new DataTransfer()
      clipboardData.setData('text/plain', await navigator.clipboard.readText())
      const event = new ClipboardEvent('paste', { clipboardData, bubbles: true, cancelable: true })
      // Firefox replaces constructor-supplied clipboard data with an empty store.
      Object.defineProperty(event, 'clipboardData', { value: clipboardData })
      element.dispatchEvent(event)
    })
  }
  await expect(editor.locator('a')).toHaveText(work.label)
  await editor.locator('a').evaluate(element => {
    const range = document.createRange(); range.selectNodeContents(element)
    const selection = window.getSelection(); selection.removeAllRanges(); selection.addRange(range)
    document.dispatchEvent(new Event('selectionchange'))
  })
  const save = () => page.waitForResponse(response => new URL(response.url()).pathname === `/api/documents/${document.id}` && response.request().method() === 'PATCH')
  const cardSaved = save()
  await page.getByRole('button', { name: /^(Show card|Afficher une carte)$/ }).click()
  const card = editor.locator('.galaris-link-card')
  await expect(card).toContainText(work.label)
  await expect(card).not.toContainText('Full objective')
  expect((await cardSaved).ok()).toBeTruthy()
  await page.reload()
  await expect(card).toContainText(work.label)
  const route = page.url()
  await card.locator('a').click({ modifiers: ['Control'] })
  await expect(page.getByRole('dialog').locator('.work-detail')).toContainText('Full objective kept outside the card')
  expect(page.url()).toBe(route)
  await page.keyboard.press('Escape')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  // Topic URIs resolve through the Topic API; a dossier is not a file resource.
  // Navigate to the authored text without clicking the floating card toolbar
  // that can occupy the empty centre of the paragraph's block box.
  await editor.focus(); await editor.press('Control+Home')
  const topicSaved = save()
  await editor.evaluate((element, uri) => {
    const clipboardData = new DataTransfer()
    clipboardData.setData('text/plain', uri)
    const event = new ClipboardEvent('paste', { clipboardData, bubbles: true, cancelable: true })
    Object.defineProperty(event, 'clipboardData', { value: clipboardData })
    element.dispatchEvent(event)
  }, `galaris://topic/${topic.id}`)
  const topicLink = editor.getByRole('link', { name: topic.title, exact: true })
  await expect(topicLink).toBeVisible()
  expect((await topicSaved).ok()).toBeTruthy()
  // Resolving a pasted reference may queue another save after its initial text.
  await expect.poll(async () => (await checked(await request.get(`/api/documents/${document.id}`, { headers }))).item.payload.text)
    .toContain(`galaris://topic/${topic.id}`)
  const persisted = await checked(await request.get(`/api/documents/${document.id}`, { headers }))
  expect(persisted.item.payload.text).toContain(`galaris://work/${work.id}`)
  expect(persisted.item.payload.text).toContain(`galaris://topic/${topic.id}`)
  await page.reload()
  await expect(topicLink).toBeVisible()
  await topicLink.click(); await page.keyboard.press('Alt+Enter')
  await expect(page.getByRole('dialog').getByRole('tab', { name: /^(WorkItems|Travaux)$/ })).toBeVisible()
  await expect(page.getByRole('dialog')).toContainText('Dossier details')
  expect(page.url()).toBe(route)
  await page.keyboard.press('Escape')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(`/documents?document_id=${document.id}`)
  await expect(card).toBeVisible()
  await card.screenshot({ path: test.info().outputPath('work-reference-mobile.png') })
  await errors.settle()
})
