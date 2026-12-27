import { test, expect, mount, jsonRoute, setPrivileges } from './fixtures.mjs'

const entry = (uri, name, is_collection = false) => ({ uri, name, is_collection, media_type: is_collection ? '' : 'text/plain', size: 10, capabilities: is_collection ? ['list'] : ['read', 'info'] })
const listing = entries => ({ entries, next_cursor: null, truncated: false })
const audio = Buffer.alloc(46)
audio.write('RIFF'); audio.writeUInt32LE(38, 4); audio.write('WAVEfmt ', 8)
audio.writeUInt32LE(16, 16); audio.writeUInt16LE(1, 20); audio.writeUInt16LE(1, 22)
audio.writeUInt32LE(8000, 24); audio.writeUInt32LE(16000, 28)
audio.writeUInt16LE(2, 32); audio.writeUInt16LE(16, 34); audio.write('data', 36); audio.writeUInt32LE(2, 40)

for (const width of [1440, 390]) test(`internal file picker keeps multiple selections across folders and search at ${width}px`, async ({ page }, testInfo) => {
  await page.setViewportSize({ width, height: 900 })
  await jsonRoute(page, '**/api/file-share/browser/schemes?*', [{ scheme: 'file', label: 'Managed files', capabilities: ['list'], native: true }])
  await page.route('**/api/file-share/browser/thumbnail?*', route => route.fulfill({ status: 404 }))
  await page.route('**/api/file-share/browser/content?*', route => {
    const uri = new URL(route.request().url()).searchParams.get('uri')
    expect(new URL(route.request().url()).searchParams.get('management')).toBe('true')
    expect(['file://one', 'file://audio']).toContain(uri)
    return route.fulfill(uri === 'file://audio' ? { contentType: 'audio/wav', body: audio } : { contentType: 'text/plain', body: 'Synthetic preview content' })
  })
  await page.route('**/api/file-share/browser/entries?*', route => {
    const uri = new URL(route.request().url()).searchParams.get('uri')
    return route.fulfill({ json: listing(uri === 'file://' ? [entry('file://folder/', 'Synthetic folder', true), entry('file://one', 'One.txt'), { ...entry('file://audio', 'Synthetic audio.wav'), media_type: 'audio/wav' }] : [entry('file://two', 'Two.txt'), entry('file://three', 'Three.txt')]) })
  })
  await page.route('**/api/file-share/browser/search?*', route => {
    expect(new URL(route.request().url()).searchParams.get('query')).toBe('Search')
    return route.fulfill({ json: { hits: [{ resource: entry('file://search', 'Search.txt') }], truncated: false, next_cursor: null } })
  })
  await mount(page, 'core/util/composition/resources/resourcePicker.vue', { route: '/chat', browserHistory: true, props: { modelValue: true, agentId: 7 } })
  if (width < 1024) await page.getByRole('button', { name: 'Show locations', exact: true }).click()
  await page.locator('.file-scheme-label').filter({ hasText: /^Managed files$/ }).click()
  const main = page.locator('.file-main')
  await main.getByRole('button', { name: 'Select One.txt', exact: true }).click()
  await main.getByRole('button', { name: 'Preview One.txt', exact: true }).click()
  const preview = page.getByRole('dialog', { name: 'Open preview of One.txt', exact: true })
  await expect(preview).toContainText('Synthetic preview content')
  await page.screenshot({ path: testInfo.outputPath('internal-picker-preview.png'), fullPage: true })
  await page.keyboard.press('Escape')
  await expect(preview).toHaveCount(0)
  await expect(main.getByRole('checkbox', { name: 'Select One.txt', exact: true })).toBeChecked()
  await main.getByRole('button', { name: 'Preview Synthetic audio.wav', exact: true }).click()
  const audioPreview = page.getByRole('dialog', { name: 'Synthetic audio.wav', exact: true })
  await expect(audioPreview.locator('audio')).toHaveAttribute('src', /^blob:/)
  await page.keyboard.press('Escape')
  await expect(audioPreview).toHaveCount(0)
  await expect(main.getByRole('checkbox', { name: 'Select Synthetic audio.wav', exact: true })).not.toBeChecked()
  const folder = main.getByRole('checkbox', { name: 'Select Synthetic folder', exact: true })
  await folder.check()
  await expect(folder).toBeChecked()
  await folder.uncheck()
  await folder.focus()
  await page.keyboard.press('Space')
  await expect(folder).toBeChecked()
  await main.getByRole('button', { name: 'Open Synthetic folder', exact: true }).click()
  await main.getByRole('button', { name: 'Select Two.txt', exact: true }).click()
  await main.getByRole('button', { name: 'Select Three.txt', exact: true }).click({ modifiers: ['Shift'] })
  await expect(page.getByText('4 item(s) selected', { exact: true })).toBeVisible()
  await page.getByRole('textbox', { name: 'Search this location', exact: true }).fill('Search')
  await main.getByRole('button', { name: 'Select Search.txt', exact: true }).click()
  await expect(page.getByText('5 item(s) selected', { exact: true })).toBeVisible()
  await page.getByRole('textbox', { name: 'Search this location', exact: true }).fill('')
  await main.getByRole('navigation', { name: 'File navigation', exact: true }).getByRole('button', { name: 'file://', exact: true }).click()
  await expect(folder).toBeChecked()
  await page.screenshot({ path: testInfo.outputPath('internal-picker.png'), fullPage: true })
  await page.getByRole('button', { name: 'Select', exact: true }).click()
  const selected = await page.evaluate(() => window.testApp.events.filter(event => event.name === 'select').at(-1).args)
  expect(selected[0].map(value => value.uri)).toEqual(['file://one', 'file://folder/', 'file://two', 'file://three', 'file://search'])
  expect(selected[1]).toBe(7)
  await page.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page).toHaveURL(/\/chat$/)
})

test('the picker drops protected selections and locations when privileges change for the same agent', async ({ page }) => {
  let allowed = true, reads = 0
  await page.route('**/api/agents/selection?*', route => route.fulfill({ json: allowed ? [{ id: 7, label: 'Synthetic Agent' }] : [] }))
  await page.route('**/api/file-share/browser/schemes?*', route => route.fulfill({
    json: [{ scheme: 'file', label: `Locations ${++reads}`, capabilities: ['list'], native: true }],
  }))
  await page.route('**/api/file-share/browser/thumbnail?*', route => route.fulfill({ status: 404 }))
  await jsonRoute(page, '**/api/file-share/browser/entries?*', listing([entry('file://report', 'Protected report.txt')]))
  await mount(page, 'core/util/composition/resources/resourcePicker.vue', {
    props: { modelValue: true, agentId: 7 }, privileges: ['FILE_ACCESS', 'FILE_EDIT'],
  })
  const main = page.getByRole('main')
  const confirm = page.getByRole('button', { name: 'Select', exact: true })
  await main.getByRole('button', { name: 'Open Locations 1', exact: true }).click()
  await main.getByRole('button', { name: 'Select Protected report.txt', exact: true }).click()
  await expect(confirm).toBeEnabled()
  await setPrivileges(page, ['FILE_ACCESS'])
  await expect(confirm).toBeDisabled()
  await expect(page.getByText('Protected report.txt', { exact: true })).toHaveCount(0)
  await expect(main.getByRole('button', { name: 'Open Locations 2', exact: true })).toBeVisible()
  allowed = false
  await setPrivileges(page, [])
  await expect(main).toHaveCount(0)
  await expect(confirm).toBeDisabled()
  expect(reads).toBe(2)
})

test('managed file search refreshes only the visible results and reloads an invalidated list on exit', async ({ page }) => {
  await jsonRoute(page, '**/api/file-share/browser/schemes?*', [
    { scheme: 'file', label: 'Managed files', capabilities: ['list'], native: true },
  ])
  let lists = 0, searches = 0
  await page.route('**/api/file-share/browser/thumbnail?*', route => route.fulfill({ status: 404 }))
  await page.route('**/api/file-share/browser/entries?*', route => route.fulfill({
    json: listing([entry('file://report', `Report ${++lists}.txt`)]),
  }))
  await page.route('**/api/file-share/browser/search?*', route => route.fulfill({
    json: { hits: [{ resource: entry('file://sample', `Sample ${++searches}.txt`) }], truncated: false, next_cursor: null },
  }))
  await mount(page, 'core/util/composition/resources/resourcePicker.vue', { props: { modelValue: true, agentId: 7 } })
  const main = page.getByRole('main')
  const query = page.getByRole('textbox', { name: 'Search this location', exact: true })
  const file = name => main.getByRole('button', { name: `Select ${name}.txt`, exact: true })
  await main.getByRole('button', { name: 'Open Managed files', exact: true }).click()
  await expect(file('Report 1')).toBeVisible()
  await query.fill('Sample')
  await expect(file('Sample 1')).toBeVisible()
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(file('Sample 2')).toBeVisible()
  await expect(file('Sample 1')).toHaveCount(0)
  expect(lists).toBe(1)
  await query.clear()
  await expect(file('Report 2')).toBeVisible()
  await expect(file('Report 1')).toHaveCount(0)
  expect(lists).toBe(2)
})

test('a search pauses managed file pagination and resumes from the last successful page', async ({ page }) => {
  await jsonRoute(page, '**/api/file-share/browser/schemes?*', [
    { scheme: 'file', label: 'Managed files', capabilities: ['list'], native: true },
  ])
  await jsonRoute(page, '**/api/file-share/browser/search?*', {
    hits: [{ resource: entry('file://result', 'Result.txt') }], truncated: false, next_cursor: null,
  })
  await page.route('**/api/file-share/browser/thumbnail?*', route => route.fulfill({ status: 404 }))
  const cursors = []
  const pending = Promise.withResolvers()
  await page.route('**/api/file-share/browser/entries?*', async route => {
    const cursor = new URL(route.request().url()).searchParams.get('cursor')
    cursors.push(cursor)
    if (!cursor) return route.fulfill({ json: {
      entries: [entry('file://first', 'First.txt')], truncated: true, next_cursor: 'more',
    } })
    const delayed = cursors.length === 2
    if (delayed) await pending.promise
    return route.fulfill({ json: listing([entry('file://last', delayed ? 'Stale.txt' : 'Last.txt')]) })
  })
  await mount(page, 'core/util/composition/resources/resourcePicker.vue', { props: { modelValue: true, agentId: 7 } })
  const main = page.getByRole('main')
  const query = page.getByRole('textbox', { name: 'Search this location', exact: true })
  await main.getByRole('button', { name: 'Open Managed files', exact: true }).click()
  await expect.poll(() => cursors).toEqual([null, 'more'])
  const cancelled = page.waitForEvent('requestfailed', request => new URL(request.url()).searchParams.get('cursor') === 'more')
  try {
    await query.fill('Result')
    await expect(main.getByRole('button', { name: 'Select Result.txt', exact: true })).toBeVisible()
    await cancelled
  } finally { pending.resolve() }
  await query.clear()
  await expect(main.getByRole('button', { name: 'Select First.txt', exact: true })).toBeVisible()
  await expect(main.getByRole('button', { name: 'Select Last.txt', exact: true })).toBeVisible()
  await expect(main.getByRole('button', { name: 'Select Stale.txt', exact: true })).toHaveCount(0)
  expect(cursors).toEqual([null, 'more', 'more'])
})

test('a Document still selects normally and only its granted collection offers attachment browsing', async ({ page }) => {
  const root = 'document://'
  const document = `${root}22222222-2222-4222-8222-222222222222`
  const collection = `${document}/attachments/`
  const image = `${collection}33333333-3333-4333-8333-333333333333`
  const opened = []
  await jsonRoute(page, '**/api/file-share/browser/schemes?*', [
    { scheme: 'document', label: 'Documents', capabilities: ['list'], native: true },
  ])
  await page.route('**/api/file-share/browser/thumbnail?*', route => route.fulfill({ status: 404 }))
  await page.route('**/api/file-share/browser/entries?*', route => {
    const query = new URL(route.request().url()).searchParams
    const uri = query.get('uri')
    opened.push({ uri, management: query.get('management') })
    if (uri === root) return route.fulfill({ json: listing([
      { ...entry(document, 'Synthetic observatory'), attachment_collection_uri: collection },
      { ...entry(`${root}44444444-4444-4444-8444-444444444444`, 'No collection'), metadata: { has_attachments: true } },
      { ...entry(`${root}55555555-5555-4555-8555-555555555555`, 'Different Document'), attachment_collection_uri: collection },
      { ...entry(`${root}66666666-6666-4666-8666-666666666666`, 'Not canonical'),
        attachment_collection_uri: `${root}66666666-6666-4666-8666-666666666666/attachments/?extra=1` },
    ]) })
    if (uri === collection) return route.fulfill({ json: listing([
      { ...entry(image, 'Synthetic sensor.png'), media_type: 'image/png' },
    ]) })
    return route.fulfill({ status: 404 })
  })

  await mount(page, 'core/util/composition/resources/resourcePicker.vue', { props: { modelValue: true, agentId: 7 } })
  const picker = page.getByRole('dialog')
  const main = picker.getByRole('main')
  await main.getByRole('button', { name: 'Open Documents', exact: true }).click()
  const tile = main.getByRole('button', { name: 'Select Synthetic observatory', exact: true })
  const check = main.getByRole('checkbox', { name: 'Select Synthetic observatory', exact: true })
  await tile.click()
  await expect(check).toBeChecked()
  await tile.click()
  await expect(check).not.toBeChecked()

  const attachments = main.getByRole('button', { name: /^Attachments for / })
  await expect(attachments).toHaveCount(1)
  await attachments.press('Enter')
  const navigation = main.getByRole('navigation', { name: 'File navigation' })
  await expect(navigation.getByRole('button', { name: 'Attachments', exact: true })).toHaveAttribute('aria-current', 'location')
  await expect(navigation.getByRole('button')).toHaveCount(2)
  const png = main.getByRole('button', { name: 'Select Synthetic sensor.png', exact: true })
  await png.click()
  await picker.getByRole('button', { name: 'Select', exact: true }).click()
  const selected = await page.evaluate(() => window.testApp.events.filter(event => event.name === 'select').at(-1).args)
  expect(selected[0].map(value => value.uri)).toEqual([image])
  expect(opened).toContainEqual({ uri: collection, management: 'true' })
  expect(opened.every(value => value.uri === root || value.uri === collection)).toBe(true)

  await mount(page, 'app/file_share/components/AgentFileBrowser.vue', {
    props: { agentId: 7 }, containerStyle: { height: '100vh', display: 'flex' },
  })
  const browser = page.getByRole('main')
  await browser.getByRole('button', { name: 'Open Documents', exact: true }).click()
  await expect(browser.getByRole('button', { name: 'Open Synthetic observatory', exact: true })).toBeVisible()
  await expect(browser.getByRole('button', { name: /^Attachments for / })).toHaveCount(0)
})
