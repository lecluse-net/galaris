import { test, expect, mount, jsonRoute } from './fixtures.mjs'

test('note files stay local until publication and survive a rejected submission', async ({ page }) => {
  const task = { id: 8, title: 'Sample task', status: 'NEW', status_label: 'New', priority: 'NORMAL',
    progress: 0, lock_version: 3, comments: [], attachments: [], relations: [], topics: [], ancestors: [],
    can_comment: true, resource_uri: 'galaris://task/8' }
  await jsonRoute(page, '**/api/project/catalog', { projects: [], principals: [], trackers: [], categories: [], statuses: [] })
  await page.route('**/api/project/get', route => route.fulfill({ json: route.request().postDataJSON().id === 9 ? { id: 9, title: 'Linked task' } : task }))
  await jsonRoute(page, '**/api/project/list', { items: [], total: 0 })
  const commands = []
  await page.route('**/api/project/8/uploads/comment', async route => {
    const request = route.request()
    const form = await new Request('http://fixture.invalid', { method: 'POST',
      headers: { 'content-type': request.headers()['content-type'] }, body: request.postDataBuffer() }).formData()
    commands.push({ command: JSON.parse(form.get('command')), files: await Promise.all(form.getAll('file').map(file => file.text())) })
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
  const preview = notes.getByRole('button', { name: 'Open preview of sample.txt' })
  await preview.focus()
  await preview.press('Enter')
  await expect(page.getByText('Synthetic sample', { exact: true })).toBeVisible()
  await page.keyboard.press('Escape')
  await preview.hover({ position: { x: 8, y: 10 } })
  const downloaded = page.waitForEvent('download')
  await notes.getByRole('button', { name: 'Download sample.txt' }).click()
  expect((await downloaded).suggestedFilename()).toBe('sample.txt')
  const paste = notes.getByRole('textbox', { name: 'Paste a file or link' })
  await paste.evaluate(input => {
    const data = new DataTransfer()
    data.setData('text/plain', 'galaris://task/7')
    data.items.add(new File(['Clipboard sample'], 'clipboard.txt', { type: 'text/plain' }))
    input.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }))
  })
  await expect(notes.getByRole('button', { name: 'Remove clipboard.txt' })).toBeVisible()
  for (const text of ['Not a link', '/project/9']) {
    await paste.evaluate((input, text) => {
      const data = new DataTransfer()
      data.setData('text/plain', text)
      input.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }))
    }, text)
    if (text === 'Not a link') await expect(notes.getByText('Unrecognized internal link.')).toBeVisible()
  }
  await expect(notes.getByText('Linked task')).toBeVisible()
  await expect(paste).toHaveValue('')
  await editor.evaluate(node => {
    const dataTransfer = new DataTransfer()
    dataTransfer.setData('text/plain', 'Unwanted text')
    for (const name of ['first', 'second']) {
      dataTransfer.items.add(new File([name], name + '.txt', { type: 'text/plain' }))
    }
    for (const type of ['dragover', 'drop']) {
      node.dispatchEvent(new DragEvent(type, { dataTransfer, bubbles: true, cancelable: true }))
    }
  })
  await expect(notes.getByRole('button', { name: 'Remove second.txt' })).toBeVisible()
  await expect(editor).toHaveText('Read the example')
  expect(commands).toHaveLength(0)
  const post = notes.getByRole('button', { name: 'Post', exact: true })
  await post.click()
  await expect(page.getByRole('alert')).toBeVisible()
  await expect(remove).toBeVisible()
  await expect(editor).toContainText('Read the example')
  await post.click()
  await expect(remove).toHaveCount(0)
  expect(commands).toHaveLength(2)
  expect(commands[0].files).toEqual(['Synthetic sample', 'Clipboard sample', 'first', 'second'])
  expect(commands[0].command.resource_uris).toEqual(['galaris://task/9'])
  expect(commands[1]).toEqual(commands[0])
})

test('linked projects and tasks with the same id open distinct cards', async ({ page }) => {
  await jsonRoute(page, '**/api/project/project', { id: 8, label: 'Field survey', description: 'Map the trails' })
  await jsonRoute(page, '**/api/project/get', { id: 8, title: 'Collect samples', status: 'NEW', status_label: 'New' })
  await mount(page, 'app/project/components/TaskAttachment.vue', {
    props: { busy: false, task: { resource_uri: 'galaris://task/9', attachments: [
      { id: 'a', comment_id: null, resource_uri: 'galaris://project/8' },
      { id: 'b', comment_id: null, resource_uri: 'galaris://task/8' },
    ] } }, privileges: ['PROJECT_ACCESS'],
  })
  await expect(page.getByRole('link', { name: /Collect samples/ })).toHaveAttribute('href', '/project/8')
  await page.getByRole('link', { name: /Field survey/ }).click()
  await expect(page.getByRole('dialog')).toContainText('Map the trails')
})

test('pasted references require verification and confirmation, preserve failed input and preview task files', async ({ page }) => {
  const fileId = '00000000-0000-4000-8000-000000000075'
  const uri = 'file://' + fileId
  const task = { id: 8, title: 'Sample task', status: 'NEW', status_label: 'New', priority: 'NORMAL',
    progress: 0, lock_version: 3, comments: [], attachments: [
      { id: fileId, resource_uri: uri, comment_id: null, name: 'Source.txt', media_type: 'text/plain', size_bytes: 12 },
    ], relations: [], topics: [], ancestors: [],
    can_write: true, can_comment: true, resource_uri: 'galaris://task/8' }
  await jsonRoute(page, '**/api/project/catalog', { projects: [], principals: [], trackers: [], categories: [], statuses: [] })
  await page.route('**/api/project/get', route => route.fulfill({ json: route.request().postDataJSON().id === 9 ? { id: 9, title: 'Linked task' } : task }))
  await jsonRoute(page, '**/api/file-share/browser/schemes?*', [])
  await page.route('**/api/project/8/attachments/' + fileId, route => route.fulfill({ body: 'Task content' }))
  await jsonRoute(page, '**/api/project/list', { items: [], total: 0 })
  const commands = []
  await page.route('**/api/project/attach', route => {
    commands.push(route.request().postDataJSON())
    return route.fulfill({ status: commands.length === 1 ? 409 : 200, json: { id: 8 } })
  })
  await mount(page, 'app/project/components/TaskDialog.vue', {
    props: { taskId: 8 }, privileges: ['PROJECT_ACCESS', 'PROJECT_COMMENT', 'FILE_ACCESS'],
  })
  const area = page.getByRole('article').getByRole('region', { name: 'Attachments', exact: true })
  await area.getByRole('button', { name: 'Add an internal attachment' }).click()
  const input = page.getByRole('textbox', { name: 'Paste a file or link' })
  const attach = page.getByRole('button', { name: 'Attach', exact: true })
  await input.fill('file://malformed')
  await expect(page.getByText('Unrecognized internal link.')).toBeVisible()
  await expect(attach).toBeDisabled()
  await page.route('**/api/project/attachments/*', route => route.fulfill({ contentType: 'application/json', body: route.request().url().endsWith(fileId) ? JSON.stringify({ id: fileId, task_id: 8, name: 'Source.txt', media_type: 'text/plain', size_bytes: 12 }) : 'null' }))
  await page.route('**/api/file-share/browser/info?*', route => route.fulfill({ status: 404 }))
  await input.fill('file://00000000-0000-4000-8000-000000000076')
  await expect(page.getByText('Resource not found or inaccessible.')).toBeVisible()
  await expect(attach).toBeDisabled()
  await input.evaluate(node => {
    const data = new DataTransfer()
    data.setData('text/plain', location.origin + '/project/9')
    node.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }))
  })
  await expect(attach).toBeEnabled()
  expect(commands).toHaveLength(0)
  await attach.click()
  await expect.poll(() => commands.length).toBe(1)
  await expect(input).toBeEnabled()
  await expect(input).toHaveValue(/\/project\/9$/)
  await attach.click()
  await expect(input).toBeHidden()
  expect(commands).toHaveLength(2)
  expect(commands[0].resource_uri).toBe('galaris://task/9')
  expect(commands[1]).toEqual(commands[0])
  await page.setViewportSize({ width: 390, height: 844 })
  await page.getByRole('button', { name: 'Notes', exact: true }).click()
  const notes = page.getByRole('tabpanel')
  await notes.getByRole('button', { name: 'Add an internal attachment' }).click()
  await expect(input).toHaveValue('')
  await input.evaluate((node, uri) => {
    const data = new DataTransfer()
    data.setData('text/plain', uri)
    node.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }))
  }, uri)
  await expect(attach).toBeEnabled()
  await expect(input).toHaveValue(uri)
  await expect(page.getByRole('dialog').last().getByText('Source.txt', { exact: true })).toBeVisible()
  await attach.click()
  const preview = notes.getByRole('button', { name: 'Open preview of Source.txt' })
  await expect(preview).toBeVisible()
  await preview.press('Enter')
  await expect(page.getByText('Task content', { exact: true })).toBeVisible()
  await page.keyboard.press('Escape')
  await notes.getByRole('button', { name: 'Add an internal attachment' }).click()
  await input.evaluate(node => {
    const data = new DataTransfer()
    data.items.add(new File(['Clipboard sample'], 'example.txt', { type: 'text/plain' }))
    node.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }))
  })
  await expect(input).toBeHidden()
  await expect(notes.getByRole('button', { name: 'Remove example.txt' })).toBeVisible()
  await notes.getByRole('button', { name: 'Open preview of example.txt' }).hover({ position: { x: 8, y: 10 } })
  await notes.getByRole('button', { name: 'Remove example.txt' }).click()
  await expect(notes.getByRole('button', { name: 'Remove example.txt' })).toHaveCount(0)
  expect(commands).toHaveLength(2)

  // An unrelated hint must not cancel an authorized preview in flight.
  await page.setViewportSize({ width: 1440, height: 1000 })
  const saved = area.getByRole('button', { name: 'Open preview of Source.txt' })
  const content = '**/api/project/8/attachments/' + fileId
  let release
  const delayed = new Promise(resolve => { release = resolve })
  await page.route(content, async route => {
    await delayed
    await route.fulfill({ body: 'Task content' })
  })
  const opening = page.waitForRequest(content)
  try {
    await saved.press('Enter')
    await opening
    const refreshed = page.waitForResponse('**/api/project/get')
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')))
    await refreshed
  } finally { release() }
  await expect(page.getByText('Task content', { exact: true })).toBeVisible()

  // The task stays readable after a missed removal of its last attachment.
  task.attachments = []
  await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')))
  await expect(page.getByText('Task content', { exact: true })).toHaveCount(0)
  await expect(saved).toHaveCount(0)
  await expect(area).toBeVisible()
})
