import { test, expect, mount, jsonRoute } from './fixtures.mjs'

test('note files stay local until publication and survive a rejected submission', async ({ page }) => {
  const task = { id: 8, title: 'Sample task', status: 'NEW', status_label: 'New', priority: 'NORMAL',
    progress: 0, lock_version: 3, comments: [], attachments: [], relations: [], topics: [], ancestors: [],
    can_comment: true, resource_uri: 'galaris://project_task/8' }
  await jsonRoute(page, '**/api/project/catalog', { projects: [], principals: [], trackers: [], categories: [], statuses: [] })
  await jsonRoute(page, '**/api/project/get', task)
  await jsonRoute(page, '**/api/project/list', { items: [], total: 0 })
  const commands = []
  await page.route('**/api/project/8/uploads/comment', async route => {
    const request = route.request()
    const form = await new Request('http://fixture.invalid', { method: 'POST',
      headers: { 'content-type': request.headers()['content-type'] }, body: request.postDataBuffer() }).formData()
    commands.push({ command: JSON.parse(form.get('command')), file: await form.get('file').text() })
    await route.fulfill({ status: commands.length === 1 ? 409 : 200, json: { id: 8 } })
  })
  await mount(page, 'app/project/components/TaskDialog.vue', {
    props: { taskId: 8 }, privileges: ['PROJECT_ACCESS', 'PROJECT_COMMENT'],
  })
  const notes = page.getByRole('tabpanel')
  const editor = notes.locator('[data-editor-surface]')
  await editor.fill('Read the example')
  const chooser = page.waitForEvent('filechooser')
  await notes.getByRole('button', { name: 'Upload', exact: true }).click()
  await (await chooser).setFiles({ name: 'sample.txt', mimeType: 'text/plain', buffer: Buffer.from('Synthetic sample') })
  const remove = notes.getByRole('button', { name: 'Remove sample.txt' })
  await expect(remove).toBeVisible()
  expect(commands).toHaveLength(0)
  const post = notes.getByRole('button', { name: 'Post', exact: true })
  await post.click()
  await expect(page.getByRole('alert')).toBeVisible()
  await expect(remove).toBeVisible()
  await expect(editor).toContainText('Read the example')
  await post.click()
  await expect(remove).toHaveCount(0)
  expect(commands).toHaveLength(2)
  expect(commands[0].file).toBe('Synthetic sample')
  expect(commands[1]).toEqual(commands[0])
})
