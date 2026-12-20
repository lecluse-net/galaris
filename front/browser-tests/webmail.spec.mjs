import { test, expect, mount, jsonRoute, setPageHidden } from './fixtures.mjs'

const agent = { id: 10, agent_id: 7, user_id: null, owner: 'Example assistant', service: 'Example Mail', email: 'assistant@example.test', shared: false }
const personal = { ...agent, id: 11, user_id: 1, email: 'personal@example.test', owner: 'Example owner', agent_id: null }
const folders = ['Inbox', 'Sent', 'Archive', 'Trash'].map(label => ({
  label, role: label.toLowerCase(), name: label.toUpperCase(), writable: true, selectable: true,
}))
const message = {
  ref: 'ref-synthetic', subject: 'Travel arrangements', from_name: 'Alex Example', from_address: 'alex@example.test',
  to_addresses: [agent.email, 'team@example.test'], cc_addresses: ['team@example.test'], reply_to_addresses: [],
  seen: false, flagged: false, attachments: [], has_attachments: false, date: '2026-10-01T12:00:00Z',
  body: 'Please confirm your availability on Thursday.', next_body_offset: null,
}
const button = (page, name) => page.getByRole('button', { name, exact: true })
async function setup(page, accounts = [agent], privileges = ['MAIL_EDIT', 'WORK_ACCESS', 'PROCESS_READ'], settings = {}) {
  await page.route('**/api/connections/*/mail?*', route => {
    const params = new URL(route.request().url()).searchParams
    return params.has('counts') ? route.fulfill({ json: [] }) : route.fallback()
  })
  await jsonRoute(page, '**/api/mail/accounts?*', accounts)
  await jsonRoute(page, '**/api/mail/status', { enabled: true })
  await jsonRoute(page, '**/api/connections/*/mail/preferences', { revision: 0, settings })
  await jsonRoute(page, '**/api/connections/*/mail/activity?*', [])
  await mount(page, 'app/connection/pages/mail.vue', { privileges })
}

for (const width of [390, 1440]) {
  test(`mailbox activity, reply and reopen private draft at ${width}px`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width, height: 940 })
    let draft
    let send
    const changes = []
    const activity = []
    await page.route('**/api/connections/10/mail', async route => {
      if (route.request().method() === 'PATCH') changes.push(route.request().postDataJSON())
      await route.fulfill({ json: folders })
    })
    await page.route('**/api/connections/10/mail?*', route => {
      const query = new URL(route.request().url()).searchParams
      return route.fulfill({ json: query.has('message_ref') ? message : { messages: [message], next_cursor: null } })
    })
    await page.route('**/api/mail/operations?*', route => {
      activity.push(Object.fromEntries(new URL(route.request().url()).searchParams))
      return route.fulfill({ json: [
        { id: 'synthetic-work', kind: 'work', status: 'done', label: 'Check calendar', created_at: message.date },
        { id: 'synthetic-run', kind: 'process', engine: 'galaris', status: 'running', label: 'Request approval', created_at: message.date },
      ] })
    })
    await page.route('**/api/connections/10/mail/drafts/**', async route => {
      if (route.request().method() === 'PUT') {
        const { revision, content } = route.request().postDataJSON()
        draft = { id: route.request().url().split('/').at(-1), revision: revision + 1, content }
      }
      await route.fulfill({ json: draft })
    })
    await page.route('**/api/connections/10/mail/drafts?*', route => route.fulfill({ json: draft
      ? [{ ...draft, preview: draft.content, updated_at: message.date }] : [] }))
    await page.route('**/api/connections/10/mail/send', route => {
      send = route.request().postDataJSON()
      draft = undefined
      return route.fulfill({ json: { status: 'sent', archived: true } })
    })
    await setup(page)
    await expect(page.getByText(message.subject)).toBeVisible()
    await page.screenshot({ path: testInfo.outputPath('inbox.png'), animations: 'disabled', fullPage: true })
    await page.getByText(message.subject).click()
    await expect(page.getByText(message.body)).toBeVisible()
    await button(page, 'Mark as read').click()
    await expect(button(page, 'Mark as unread')).toBeVisible()
    expect(changes).toEqual([{ action: 'flags', seen: true, message_ref: message.ref }])
    await page.getByText('Agent activity', { exact: true }).click()
    await expect(page.getByText('Check calendar')).toBeVisible()
    await expect(page.getByText('Request approval')).toBeVisible()
    expect(activity).toEqual([{ connection_id: '10', message_ref: message.ref }])
    await page.screenshot({ path: testInfo.outputPath('reader.png'), animations: 'disabled', fullPage: true })
    await button(page, 'Reply all').click()
    const dialog = page.getByRole('dialog')
    await dialog.getByRole('textbox', { name: 'Bcc', exact: true }).fill('copy@example.test')
    const body = dialog.getByLabel('Message', { exact: true })
    await body.focus()
    await page.keyboard.press('Control+Home')
    await page.keyboard.press('Control+b')
    await page.keyboard.type('Confirmed')
    await expect(body.locator('strong')).toHaveText('Confirmed')
    await dialog.locator('input[type=file]').setInputFiles({ name: 'agenda.txt', mimeType: 'text/plain', buffer: Buffer.from('Meeting') })
    await expect(dialog.getByText('agenda.txt')).toBeVisible()
    await expect(dialog.getByText('Draft saved')).toBeVisible()
    await page.screenshot({ path: testInfo.outputPath('compose.png'), animations: 'disabled', fullPage: true })
    await page.keyboard.press('Escape')
    await expect(dialog).toHaveCount(0)
    if (width < 1024) {
      await button(page, 'Back to list').click()
      await page.getByRole('combobox', { name: 'Folder' }).click()
    }
    await page.getByText('Drafts', { exact: true }).click()
    await page.getByText('Re: Travel arrangements', { exact: true }).click()
    await expect(dialog.getByRole('textbox', { name: 'Bcc', exact: true })).toHaveValue('copy@example.test')
    await expect(body.locator('strong')).toHaveText('Confirmed')
    await expect(dialog.getByText('agenda.txt')).toBeVisible()
    const { id, revision } = draft
    await button(dialog, 'Send').click()
    await expect(page.getByText('No drafts for this mailbox.')).toBeVisible()
    expect(send).toMatchObject({ to: [message.from_address], cc: ['team@example.test'], bcc: ['copy@example.test'],
      draft: [id, revision], reply_to_ref: message.ref, idempotency_key: 'draft-' + id + '-' + revision,
      attachments: [{ filename: 'agenda.txt', content_base64: 'TWVldGluZw==' }] })
    expect(send.body).toContain(message.body)
    expect(send.body).toContain('Confirmed')
    expect(send.html_body).toContain('<strong>Confirmed</strong>')
  })
}

test('changing mailbox isolates late results and respects read-only access', async ({ page }) => {
  let release
  const deferred = new Promise(resolve => { release = resolve })
  await jsonRoute(page, '**/api/connections/10/mail', folders)
  await jsonRoute(page, '**/api/connections/11/mail', folders)
  await page.route('**/api/connections/10/mail?*', async route => {
    await deferred
    await route.fulfill({ json: { messages: [message] } })
  })
  await jsonRoute(page, '**/api/connections/11/mail?*', { messages: [{ ...message, subject: 'Private mail' }] })
  const waiting = page.waitForRequest(request => request.url().includes('/api/connections/10/mail?') && new URL(request.url()).searchParams.has('mailbox'))
  const other = { ...personal, id: 12, user_id: 2, owner: 'Another person', email: 'other@example.test' }
  await setup(page, [other, { ...other, id: 13, shared: true }, agent, personal], ['MAIL_ACCESS', 'AGENT_MANAGE_ALL'])
  await waiting
  await page.getByRole('combobox', { name: 'Account' }).click()
  await expect(page.getByRole('option')).toHaveCount(2)
  await expect(page.getByRole('option', { name: /other@example.test|Another person/ })).toHaveCount(0)
  await page.getByText(/personal@example.test/).click()
  await expect(page.getByText('Private mail')).toBeVisible()
  release()
  await expect(page.getByText(message.subject)).toHaveCount(0)
  await expect(button(page, 'Compose')).toHaveCount(0)
  await expect(button(page, 'Star')).toHaveCount(0)
})

test('a cached list stays readable during sync and a late response never replaces another folder', async ({ page }) => {
  let release
  const pending = new Promise(resolve => { release = resolve })
  await jsonRoute(page, '**/api/connections/11/mail', folders)
  await page.route('**/api/connections/11/mail?*', async route => {
    const request = route.request()
    const query = new URL(request.url()).searchParams
    if (query.get('mailbox') === 'SENT') {
      return route.fulfill({ json: { messages: [{ ...message, ref: 'other', subject: 'Sent item' }] } })
    }
    if (query.has('refresh')) {
      await pending
      return route.fulfill({ json: { messages: [{ ...message, subject: 'Old folder update' }] } })
    }
    return route.fulfill({ json: { messages: [message], refresh: request.headers()['x-mail-cache'] === 'prefer' } })
  })
  const refreshing = page.waitForRequest(req => req.url().includes('mailbox=INBOX') && req.url().includes('refresh=true'))
  await setup(page, [personal])
  await refreshing
  await expect(page.getByText(message.subject)).toBeVisible()
  await page.getByText('Sent', { exact: true }).click()
  await expect(page.getByText('Sent item')).toBeVisible()
  release()
  await expect(page.getByText('Old folder update')).toHaveCount(0)
  await expect(page.getByText('Sent item')).toBeVisible()
})

test('refreshing accounts keeps the current list and selection mounted until the new page arrives', async ({ page }) => {
  let releaseAccounts, releasePage
  const accounts = new Promise(resolve => { releaseAccounts = resolve })
  const refreshed = new Promise(resolve => { releasePage = resolve })
  await jsonRoute(page, '**/api/connections/11/mail', folders)
  await page.route('**/api/connections/11/mail?*', async route => {
    const query = new URL(route.request().url()).searchParams
    if (query.has('refresh')) {
      await refreshed
      return route.fulfill({ json: { messages: [{ ...message, ref: 'new', subject: 'New arrival' }, message] } })
    }
    return route.fulfill({ json: { messages: [message] } })
  })
  await setup(page, [personal])
  const existing = page.getByText(message.subject, { exact: true })
  await expect(existing).toBeVisible()
  await page.getByRole('checkbox', { name: new RegExp(message.subject) }).click()
  await page.route('**/api/mail/accounts?*', async route => {
    await accounts
    return route.fulfill({ json: [personal] })
  })
  const started = page.waitForRequest('**/api/mail/accounts?*')
  const updating = page.waitForRequest(req => req.url().includes('mailbox=INBOX') && req.url().includes('refresh=true'))
  await button(page, 'Refresh accounts').click()
  await started
  await expect(existing).toBeVisible({ timeout: 1500 })
  releaseAccounts()
  await updating
  await expect(existing).toBeVisible()
  releasePage()
  await expect(page.getByText('New arrival')).toBeVisible()
  await expect(page.getByRole('checkbox', { name: new RegExp(message.subject) })).toBeChecked()
})

test('a quiet inbox skips recounting, pauses while hidden and catches up on return', async ({ page }) => {
  await page.clock.install()
  await jsonRoute(page, '**/api/connections/11/mail', folders)
  let checks = 0
  let counts = 0
  page.on('request', request => {
    const url = new URL(request.url())
    if (url.pathname.endsWith('/11/mail') && url.searchParams.has('counts')) counts++
  })
  await page.route('**/api/connections/11/mail?*', route => {
    const query = new URL(route.request().url()).searchParams
    expect(query.get('monitor')).toBe('true')
    if (!query.has('refresh')) return route.fulfill({ json: { messages: [message], checkpoint: 'initial' } })
    checks++
    expect(query.get('checkpoint')).toBe('initial')
    return route.fulfill({ json: checks === 1 ? { unchanged: true } :
      { messages: [{ ...message, subject: 'New arrival' }] } })
  })
  await setup(page, [personal])
  await expect(page.getByText(message.subject)).toBeVisible()
  await page.clock.fastForward(30_001)
  await expect.poll(() => checks).toBe(1)
  await expect(page.getByText(message.subject)).toBeVisible()
  expect(counts).toBe(1)
  await setPageHidden(page, true)
  await page.clock.fastForward(180_000)
  expect(checks).toBe(1)
  await setPageHidden(page, false)
  await expect(page.getByText('New arrival')).toBeVisible()
  expect(checks).toBe(2)
})

test('a rejected IMAP action rolls back the optimistic read flag', async ({ page }) => {
  let release
  const pending = new Promise(resolve => { release = resolve })
  await mailbox(page)
  await page.route('**/api/connections/11/mail', async route => {
    if (route.request().method() !== 'PATCH') return route.fallback()
    await pending
    await route.fulfill({ status: 502, json: {} })
  })
  await setup(page, [personal])
  await page.getByText(message.subject).click()
  await button(page, 'Mark as read').click()
  await expect(button(page, 'Mark as unread')).toBeDisabled()
  release()
  await expect(button(page, 'Mark as read')).toBeEnabled()
  await expect(page.getByText(message.body)).toBeVisible()
})

test('draft conflict preserves changes and prevents sending the stale revision', async ({ page }) => {
  await jsonRoute(page, '**/api/connections/11/mail', folders)
  await jsonRoute(page, '**/api/connections/11/mail?*', { messages: [] })
  await page.route('**/api/connections/11/mail/drafts/**', route => route.fulfill({ status: 409, json: {} }))
  await setup(page, [personal])
  await button(page, 'Compose').click()
  const dialog = page.getByRole('dialog')
  await dialog.getByRole('textbox', { name: /^To/ }).fill('receiver@example.test')
  await button(dialog, 'Send').click()
  await expect(dialog.getByText(/This draft changed/)).toBeVisible()
  await expect(dialog.getByRole('textbox', { name: /^To/ })).toHaveValue('receiver@example.test')
})

test('folder filters and selection only apply to the displayed page', async ({ page }) => {
  const calls = []
  const searches = []
  const second = { ...message, ref: 'ref-next', subject: 'Meeting notes' }
  await page.route('**/api/connections/11/mail', route => {
    if (route.request().method() === 'PATCH') calls.push(route.request().postDataJSON())
    return route.fulfill({ json: folders })
  })
  await page.route('**/api/connections/11/mail?*', route => {
    const query = Object.fromEntries(new URL(route.request().url()).searchParams)
    searches.push(query)
    return route.fulfill({ json: { messages: query.text ? [second] : [message, second] } })
  })
  await setup(page, [personal])
  await page.getByRole('checkbox', { name: 'Select message Travel arrangements' }).click()
  await page.getByPlaceholder('Search this folder').fill('notes')
  await expect(page.getByText(message.subject)).toHaveCount(0)
  await expect(page.getByText(second.subject)).toBeVisible()
  expect(searches.at(-1)).toMatchObject({ text: 'notes', mailbox: 'INBOX', limit: '50' })
  await page.getByRole('checkbox', { name: 'Select page' }).click()
  await page.locator('button').and(button(page, 'Archive')).click()
  await expect.poll(() => calls).toEqual([{ action: 'move', mailbox: 'ARCHIVE', message_ref: second.ref }])
})

async function openSharedMessages(page) {
  await jsonRoute(page, '**/api/connections/shared?kind=mail_folder*', [])
  await setup(page, [])
  await button(page, 'Shared with me').click()
  await page.getByText('example-mail', { exact: true }).click()
  await expect(page.getByRole('combobox', { name: 'Account' })).toHaveCount(0)
}

test('an individual mail grant loads headers only and never grants sending access', async ({ page }) => {
  const replacement = { ...message, ref: 'ref-update', subject: 'Updated itinerary' }
  let grants = [{ connection_id: 11, service_code: 'example-mail', locator: message.ref, can_write: false }]
  let grantReads = 0
  let available = []
  let finish
  const pendingWrite = new Promise(resolve => { finish = resolve })
  await page.route('**/api/connections/11/mail', async route => {
    if (route.request().method() === 'PATCH') {
      await pendingWrite
      replacement.seen = true
      replacement.subject = 'Final itinerary'
      return route.fulfill({ json: {} })
    }
    return route.fulfill({ json: available })
  })
  await page.route('**/api/connections/shared?*', route => {
    grantReads++
    return route.fulfill({ json: grants })
  })
  const calls = []
  await page.route('**/api/connections/11/mail?*', route => {
    const query = Object.fromEntries(new URL(route.request().url()).searchParams)
    if (query.mailbox) return route.fulfill({ json: { messages: [] } })
    calls.push(query)
    return route.fulfill({ json: query.message_ref === message.ref ? message : replacement })
  })
  await openSharedMessages(page)
  await expect(page.getByText(message.subject)).toBeVisible()
  expect(grantReads).toBe(2)
  expect(calls).toEqual([{ message_ref: message.ref, header_only: 'true' }])
  await page.getByText(message.subject).click({ button: 'right' })
  await expect(page.getByRole('menuitem', { name: /Reply|Forward|Share message|Mark as read/ })).toHaveCount(0)
  await page.getByRole('menuitem', { name: 'Open' }).click()
  await expect(page.getByText(message.body)).toBeVisible()
  await expect(button(page, 'Compose')).toHaveCount(0)
  await expect(button(page, 'Reply')).toHaveCount(0)
  await expect(button(page, 'Mark as read')).toHaveCount(0)
  await expect(button(page, 'Share message')).toHaveCount(0)

  available = [folders[0]]
  await button(page, 'Refresh accounts').click()
  await expect(page.getByPlaceholder('Search this folder')).toBeVisible()
  grants = [{ connection_id: 11, locator: replacement.ref, can_write: true }]
  await page.getByText('Shared with me', { exact: true }).click()
  await expect(page.getByText(replacement.subject)).toBeVisible()
  expect(grantReads).toBe(4)

  const patch = page.waitForRequest(request => request.method() === 'PATCH')
  await page.getByText(replacement.subject).click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Mark as read' }).click()
  await patch
  replacement.subject = 'Revised itinerary'
  await button(page, 'Refresh').click()
  await expect(page.getByText(replacement.subject)).toBeVisible()
  finish()
  await expect(page.getByText('Final itinerary')).toBeVisible()
  await page.getByText(replacement.subject).click({ button: 'right' })
  await expect(page.getByRole('menuitem', { name: 'Mark as unread' })).toBeVisible()
  await page.keyboard.press('Escape')
  grants = []
  await button(page, 'Refresh').click()
  await expect(page.getByText('No messages in this selection.')).toBeVisible()
  expect(grantReads).toBe(6)
  expect(calls.filter(c => c.message_ref === replacement.ref)).toHaveLength(3)
})

test('a failed shared page rechecks grants on previous page and on return from a folder', async ({ page }) => {
  let grants = Array.from({ length: 11 }, (_, i) => ({ connection_id: 11, service_code: 'example-mail', locator: 'Shared ' + i, can_write: true }))
  let offline = false
  let grantReads = 0
  await jsonRoute(page, '**/api/connections/11/mail', [folders[0]])
  await page.route('**/api/connections/shared?*', route => {
    grantReads++
    return route.fulfill(offline ? { status: 503, json: {} } : { json: grants })
  })
  await page.route('**/api/connections/11/mail?*', route => {
    const ref = new URL(route.request().url()).searchParams.get('message_ref')
    if (!ref) return route.fulfill({ json: { messages: [message] } })
    if (ref === 'Shared 10') return route.fulfill({ status: 403, json: {} })
    return route.fulfill({ json: { ...message, ref, subject: ref } })
  })
  await openSharedMessages(page)
  await page.getByRole('combobox', { name: 'Messages per page' }).press('Enter')
  await page.getByRole('option', { name: '10', exact: true }).click()
  await expect(page.getByRole('combobox', { name: 'Messages per page' })).toHaveValue('10')
  const shared = page.getByText('Shared with me', { exact: true })
  await shared.click()
  await button(page, 'Next page').click()
  await expect(button(page, 'Retry')).toBeVisible()
  expect(grantReads).toBe(3)

  grants = [{ connection_id: 11, locator: 'Restored message', can_write: false }]
  await button(page, 'Previous page').click()
  await expect(page.getByText('Restored message')).toBeVisible()
  expect(grantReads).toBe(4)

  offline = true
  await button(page, 'Refresh').click()
  await expect(button(page, 'Retry')).toBeVisible()
  await page.getByText('Inbox', { exact: true }).click()
  await expect(page.getByText(message.subject)).toBeVisible()
  offline = false
  await shared.click()
  await expect(page.getByText('Restored message')).toBeVisible()
  expect(grantReads).toBe(6)
})

test('scheduled drafts refresh once on return while snoozed mail becomes readable again', async ({ page }) => {
  const start = new Date('2026-10-10T10:00:00Z')
  const due = new Date(start.getTime() + 30_000).toISOString()
  await page.clock.install({ time: start })
  await mailbox(page)
  let reads = 0
  await page.route('**/api/connections/11/mail/drafts?*', route => route.fulfill({
    json: ++reads === 1 ? [{
      id: 'later', revision: 1, updated_at: start.toISOString(), send_at: due, send_state: 'scheduled',
      preview: { to: 'recipient@example.test', subject: 'Scheduled note', body: 'Draft', has_attachments: false },
    }] : [],
  }))
  await setup(page, [personal], ['MAIL_EDIT'], { snoozed: { [message.ref]: due } })
  await expect(page.getByText('Snoozed', { exact: true })).toBeVisible()
  await expect(page.getByText(message.subject)).toHaveCount(0)
  await page.getByText('Drafts', { exact: true }).click()
  await expect(page.getByText('Scheduled note')).toBeVisible()
  await setPageHidden(page, true)
  await page.clock.runFor(60_000)
  await expect(page.getByText('Scheduled note')).toBeAttached()
  expect(reads).toBe(1)
  await setPageHidden(page, false)
  await expect(page.getByText('No drafts for this mailbox.')).toBeVisible()
  await page.clock.fastForward(60_000)
  expect(reads).toBe(2)
  await page.getByText('Inbox', { exact: true }).click()
  await expect(page.getByText(message.subject)).toBeVisible()
})

test('private drafts remain available when the IMAP provider is offline', async ({ page }) => {
  await page.route('**/api/connections/11/mail', route => route.fulfill({ status: 502, json: {} }))
  await jsonRoute(page, '**/api/connections/11/mail/drafts?*', [])
  await setup(page, [personal])
  await expect(page.getByText('Could not load folders. Check the connection.')).toBeVisible()
  await page.getByText('Drafts', { exact: true }).click()
  await expect(page.getByText('No drafts for this mailbox.')).toBeVisible()
  await button(page, 'Compose').click()
  await expect(page.getByRole('dialog')).toBeVisible()
})

test('folder actions address the selected IMAP path and follow it after a rename', async ({ page }) => {
  const commands = [], policies = [], visited = []
  let leaf = 'Notes'
  await page.route('**/api/connections/11/mail', route => route.fulfill({ json: [
    ...folders, { name: 'Projects', label: 'Projects', selectable: false, shared: true },
    { name: 'Projects.' + leaf, label: 'Projects.' + leaf, leaf, inherited_from: 'Projects', selectable: true, writable: true },
  ].map(item => ({ ...item, delimiter: '.', manageable: true })) }))
  await page.route('**/api/connections/11/mail?*', route => {
    visited.push(new URL(route.request().url()).searchParams.get('mailbox'))
    return route.fulfill({ json: { messages: [message] } })
  })
  await page.route('**/api/connections/11/mail/folders', route => {
    const data = route.request().postDataJSON()
    commands.push(data)
    leaf = data.name
    return route.fulfill({ json: { name: 'Projects.' + leaf } })
  })
  await page.route('**/api/connections/11/sharing?*', route => {
    policies.push(Object.fromEntries(new URL(route.request().url()).searchParams))
    return route.fulfill({ json: { lock_version: 1, can_manage: true, grants: [], options: [], level: 'private',
      owner: { kind: 'user', id: 1, label: 'Example owner', can_write: true }, owner_groups: [] } })
  })
  await setup(page, [personal])
  await page.getByText('Notes', { exact: true }).click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Rename', exact: true }).click()
  await page.getByRole('textbox', { name: 'Folder name' }).fill('Reports')
  await button(page, 'Save').click()
  await expect(page.getByText('Reports', { exact: true })).toBeVisible()
  expect(commands).toEqual([{ action: 'rename', source: 'Projects.Notes', parent: 'Projects', name: 'Reports' }])
  await expect.poll(() => visited.at(-1)).toBe('Projects.Reports')
  await page.getByText('Reports', { exact: true }).hover()
  await button(page, 'Actions · Projects.Reports').click()
  await page.getByRole('menuitem', { name: 'Sharing rules' }).click()
  await expect(page.getByText(/Access inherited from/)).toContainText('Projects')
  await expect.poll(() => policies).toEqual([{ kind: 'mail_folder', locator: 'Projects.Reports' }])
  await page.getByRole('button', { name: /View sharing rules for.*Projects/ }).click()
  await expect.poll(() => policies.at(-1)).toEqual({ kind: 'mail_folder', locator: 'Projects' })
  await page.keyboard.press('Escape')
  await expect(page.getByText(/Access inherited from/)).toBeVisible()
})

test('emptying a special folder needs confirmation and only refreshes the affected mailbox view', async ({ page }) => {
  const writes = []
  const junk = { name: 'Mail.Unwanted', label: 'Unwanted', selectable: true, writable: true, role: 'junk' }
  await jsonRoute(page, '**/api/connections/11/mail', [...folders, junk])
  await page.route('**/api/connections/11/mail?*', route => {
    const source = new URL(route.request().url()).searchParams.get('mailbox')
    return route.fulfill({ json: { messages: writes.some(w => w.source === source) ? [] : [message] } })
  })
  await page.route('**/api/connections/11/mail/folders', route => {
    const command = route.request().postDataJSON()
    writes.push(command)
    return route.fulfill({ json: { name: command.source } })
  })
  await setup(page, [personal])
  const menu = name => page.getByRole('menuitem', { name, exact: true })
  await page.getByText('Trash', { exact: true }).click({ button: 'right' })
  await menu('Empty trash').click()
  await expect(page.getByRole('dialog')).toContainText(personal.email)
  await page.keyboard.press('Escape')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  expect(writes).toEqual([])
  await page.getByText('Trash', { exact: true }).hover()
  await button(page, 'Actions · Trash').click()
  await menu('Empty trash').click()
  await button(page, 'Empty trash').click()
  await expect.poll(() => writes).toEqual([{ action: 'empty', role: 'trash', source: 'TRASH' }])
  await expect(page.getByText(message.subject)).toBeVisible()
  await page.getByText('Unwanted', { exact: true }).click()
  await expect(page.getByText(message.subject)).toBeVisible()
  await button(page, 'Actions · Unwanted').click()
  await menu('Empty spam').click()
  await button(page, 'Empty spam').click()
  await expect(page.getByText('No messages in this selection.')).toBeVisible()
  expect(writes[1]).toEqual({ action: 'empty', role: 'junk', source: junk.name })
})

test('a writable folder grant exposes effective access without permitting purge or sharing administration', async ({ page }) => {
  await jsonRoute(page, '**/api/connections/11/mail', [{ ...folders.at(-1), shared: true }])
  await jsonRoute(page, '**/api/connections/11/mail?*', { messages: [] })
  await jsonRoute(page, '**/api/connections/shared?*', [])
  await jsonRoute(page, '**/api/connections/shared?kind=mail_folder*', [
    { connection_id: 11, service_code: 'example-mail', locator: 'TRASH', can_write: true },
  ])
  await jsonRoute(page, '**/api/connections/10/mail', [folders[0]])
  await jsonRoute(page, '**/api/connections/10/mail?*', { messages: [message] })
  await setup(page)
  await expect(page.getByText(message.subject)).toBeVisible()
  await button(page, 'Shared with me').click()
  await page.getByText('example-mail', { exact: true }).click()
  await page.getByText('Trash', { exact: true }).hover()
  await button(page, 'Actions · Trash').click()
  await expect(page.getByRole('menuitem', { name: 'Empty trash' })).toHaveCount(0)
  await page.getByRole('menuitem', { name: 'Sharing rules' }).click()
  await expect(page.getByRole('dialog')).toContainText('Read and edit')
  await expect(page.getByRole('dialog')).toContainText('Only the mailbox owner')
  await page.keyboard.press('Escape')
  await page.getByRole('combobox', { name: 'Account' }).click()
  await expect(page.getByRole('option')).toHaveCount(1)
  await page.getByRole('option', { name: /assistant@example.test/ }).click()
  await expect(page.getByText(message.subject)).toBeVisible()
})

async function mailbox(page, item = message) {
  await jsonRoute(page, '**/api/connections/11/mail', folders)
  await page.route('**/api/connections/11/mail?*', route => {
    const params = new URL(route.request().url()).searchParams
    return route.fulfill({ json: params.has('message_ref') ? item : { messages: [item] } })
  })
}

test('HTML isolates scripts and remote pixels while the calendar receives only reviewed text', async ({ page }) => {
  const calls = []
  await page.route('https://pixel.example.test/**', route => {
    calls.push(route.request().url())
    return route.fulfill({ status: 204 })
  })
  await mailbox(page, { ...message,
    html_body: '<script>fetch("https://pixel.example.test/script")</script><img src="https://pixel.example.test/pixel" onload="alert(1)"><p>Details</p><blockquote>Prior reply</blockquote>',
  })
  await jsonRoute(page, '**/api/calendars/personal', [
    { id: 8, label: 'Private calendar', source_kind: 'internal', active: true, is_default: true, writable: true, timezone: 'UTC' },
  ])
  const saved = []
  await page.route('**/api/calendars/8/events', route => {
    saved.push(route.request().postDataJSON())
    return route.fulfill({ json: { event_id: 'sample', revision: 1 } })
  })
  await setup(page, [personal], ['MAIL_EDIT', 'CALENDAR_EDIT'])
  await page.getByText(message.subject).click()
  const frame = page.frameLocator('article iframe')
  await expect(frame.getByText('Details')).toBeVisible()
  await expect(frame.locator('script,[onload],img[src]')).toHaveCount(0)
  await expect(frame.getByText('Prior reply')).toBeHidden()
  await button(page, 'Toggle quoted text').click()
  await expect(frame.getByText('Prior reply')).toBeVisible()
  expect(calls).toEqual([])
  await button(page, 'Show remote images').click()
  await expect.poll(() => calls).toEqual(['https://pixel.example.test/pixel'])
  await button(page, 'Expand reader').click()
  await button(page, 'Collapse reader').click()
  await button(page.getByRole('article'), 'Actions').click()
  await page.getByRole('menuitem', { name: 'Add to calendar' }).click()
  const editor = page.getByRole('dialog')
  await expect(editor.locator('input').first()).toHaveValue(message.subject)
  expect(saved).toHaveLength(0)
  await editor.locator('textarea').first().fill('Selected information')
  await button(editor, 'Save').click()
  await expect(editor).toHaveCount(0)
  expect(saved).toMatchObject([{ summary: message.subject, description: 'Selected information' }])
  await expect(frame.getByText('Details')).toBeVisible()
})

test('quick reply schedules the saved revision and undo cancels that same send', async ({ page }) => {
  await mailbox(page)
  let scheduled, cancellation, draft
  await page.route('**/api/connections/11/mail/drafts/**', route => {
    const request = route.request()
    const url = new URL(request.url())
    if (request.method() === 'PATCH') {
      cancellation = [url.pathname.split('/').at(-1), Number(url.searchParams.get('revision'))]
      return route.fulfill({ status: 204 })
    }
    const { content, revision } = request.postDataJSON()
    draft = { id: url.pathname.split('/').at(-1), revision: revision + 1, content }
    return route.fulfill({ json: draft })
  })
  await page.route('**/api/connections/11/mail/send', route => {
    scheduled = route.request().postDataJSON()
    return route.fulfill({ json: { status: 'scheduled' } })
  })
  await setup(page, [personal], ['MAIL_EDIT'], { undoSeconds: 30 })
  await page.getByText(message.subject).click()
  await button(page, 'Quick reply').click()
  await page.getByRole('article').getByLabel('Message', { exact: true }).fill('See you Thursday')
  await button(page, 'Send').click()
  await button(page, 'Undo').click()
  await expect.poll(() => cancellation).toEqual([draft.id, draft.revision])
  expect(scheduled.draft).toEqual(cancellation)
  expect(scheduled.to).toEqual([message.from_address])
  expect(scheduled.body).toContain('See you Thursday')
  expect(Date.parse(scheduled.send_at)).toBeGreaterThan(Date.now())
})

test('delegating personal mail requires an agent and records the reviewed Work on this message', async ({ page }) => {
  await mailbox(page, { ...message, body: 'Extract <img src="https://pixel.example.test/untrusted"> as text.' })
  await jsonRoute(page, '**/api/agents/selection?scope=management', [{ id: 7, label: 'Assigned helper', has_avatar: false }])
  const creations = [], links = []
  await page.route('**/api/work', route => {
    creations.push(route.request().postDataJSON())
    return route.fulfill({ json: { id: 'sample-work' } })
  })
  await setup(page, [personal], ['MAIL_EDIT', 'WORK_EDIT'])
  await page.route('**/api/connections/11/mail/activity*', route => {
    if (route.request().method() === 'POST') {
      links.push(route.request().postDataJSON())
      return route.fulfill({ status: 204 })
    }
    return route.fulfill({ json: links.length
      ? [{ id: 'sample-work', kind: 'work', label: 'Review pending', status: 'paused', created_at: message.date }] : [] })
  })
  await page.getByText(message.subject).click()
  await button(page.getByRole('article'), 'Actions').click()
  await page.getByRole('menuitem', { name: 'Delegate to an agent' }).click()
  const editor = page.getByRole('dialog')
  await expect(button(editor, 'Create')).toBeDisabled()
  await expect(editor.locator('img[src*="pixel.example.test"]')).toHaveCount(0)
  await editor.getByRole('combobox', { name: 'Assigned agent' }).click()
  await page.getByRole('option', { name: 'Assigned helper' }).click()
  expect(creations).toHaveLength(0)
  await button(editor, 'Create').click()
  await expect(page.getByText('Review pending')).toBeVisible()
  expect(creations).toMatchObject([{ agent_id: 7, paused: true }])
  expect(creations[0].objective).toContain('Extract')
  expect(creations[0].objective).not.toContain('<img')
  expect(links).toEqual([{ work_id: 'sample-work', message_ref: message.ref }])
})

test('searching all folders retains the matching source and undo uses the provider’s new reference', async ({ page }) => {
  const commands = []
  const searches = []
  await page.route('**/api/connections/11/mail', route => {
    if (route.request().method() === 'GET') return route.fulfill({ json: folders })
    commands.push(route.request().postDataJSON())
    return route.fulfill({ json: { new_ref: commands.length === 1 ? 'moved-ref' : 'restored-ref' } })
  })
  await page.route('**/api/connections/11/mail?*', route => {
    const query = Object.fromEntries(new URL(route.request().url()).searchParams)
    if (query.message_ref) return route.fulfill({ json: message })
    searches.push(query)
    return route.fulfill({ json: { messages: query.mailbox === 'SENT' && query.from_address === 'alex' ? [message] : [] } })
  })
  await setup(page, [personal], ['MAIL_EDIT'])
  await page.getByPlaceholder('Search this folder').fill('from:alex has:attachment')
  await expect.poll(() => searches.at(-1)?.from_address).toBe('alex')
  await button(page, 'Search filters').click()
  await page.getByText('All folders in this mailbox', { exact: true }).click()
  await page.getByText(message.subject).click()
  await button(page.getByRole('article'), 'Archive').click()
  await button(page, 'Undo').click()
  await expect.poll(() => commands).toEqual([
    { action: 'move', mailbox: 'ARCHIVE', message_ref: message.ref },
    { action: 'move', mailbox: 'SENT', message_ref: 'moved-ref' },
  ])
  expect(searches.some(query => query.mailbox === 'SENT' && query.has_attachments === 'true')).toBe(true)
})

test('personal mail sends only the edited input to a chosen native process and records the run', async ({ page }) => {
  await mailbox(page)
  await jsonRoute(page, '**/api/agents/selection?scope=management', [{ id: 8, label: 'Selected agent', has_avatar: false }])
  await jsonRoute(page, '**/api/processes/catalogue?*', { total: 1, items: [{ code: 'booking', label: 'Review booking' }] })
  await jsonRoute(page, '**/api/processes/definitions?*', [])
  const runs = [], links = []
  await page.route('**/api/processes/internal/definitions/booking/runs', route => {
    runs.push(route.request().postDataJSON())
    return route.fulfill({ json: { run_id: 'sample-run' } })
  })
  await setup(page, [personal], ['MAIL_EDIT', 'PROCESS_READ', 'PROCESS_LAUNCH'])
  await page.route('**/api/connections/11/mail/activity', route => {
    links.push(route.request().postDataJSON())
    return route.fulfill({ status: 204 })
  })
  await page.getByText(message.subject).click()
  await button(page.getByRole('article'), 'Actions').click()
  await page.getByRole('menuitem', { name: 'Run a process' }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByRole('combobox', { name: 'Assigned agent' }).click()
  await page.getByRole('option', { name: 'Selected agent' }).click()
  await dialog.getByRole('combobox', { name: 'Process' }).click()
  await page.getByRole('option', { name: 'Review booking' }).click()
  const input = dialog.getByRole('textbox', { name: 'Data to send (JSON)' })
  await input.fill('bad payload')
  await expect(button(dialog, 'Run a process')).toBeDisabled()
  await input.fill('{"booking":"sample"}')
  expect(runs).toHaveLength(0)
  await button(dialog, 'Run a process').click()
  await expect(dialog).toHaveCount(0)
  expect(runs).toHaveLength(1)
  expect(runs[0].agent_id).toBe(8)
  expect(runs[0].input).toEqual({ booking: 'sample' })
  expect(links).toEqual([{ run_id: 'sample-run', message_ref: message.ref }])
})
