// Run the production Vue bundle against the isolated HTTP and Socket.IO servers.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { chromium, expect } from '@playwright/test'

const reader = JSON.parse(process.argv[2])
const { users: [owner] } = JSON.parse(readFileSync(0, 'utf8'))
const origin = 'http://localhost:8484'
const failures = []
async function request(path, data, method = 'POST', host = origin) {
  const multipart = data instanceof FormData
  const headers = { Authorization: 'Bearer ' + owner.token, 'x-editorial-profile-version': '1' }
  if (!multipart) headers['Content-Type'] = 'application/json'
  const response = await fetch(host + '/api/' + path, {
    method, headers, body: multipart ? data : JSON.stringify(data), signal: AbortSignal.timeout(15000),
  })
  const raw = await response.text()
  assert.equal(response.status, 200, method + ' ' + path + ' returned ' + response.status + ' ' + raw.slice(0, 130))
  return raw && JSON.parse(raw)
}

async function publish(rules) {
  const { registry: { revision } } = await request('dream/events', undefined, 'GET')
  await request('dream/events', { revision, rules }, 'PUT')
}

async function fixture(label) {
  const project = await request('project/save_project', { label: 'Synthetic ' + label })
  const task = await request('project/create', { project_id: project.id, title: label, event_id: crypto.randomUUID() })
  const detail = () => request('project/get', { id: task.id })
  const body = 'Synthetic preview ' + label
  const form = new FormData()
  form.set('command', JSON.stringify({
    id: task.id, expected_lock_version: (await detail()).lock_version, event_id: crypto.randomUUID(),
  }))
  form.append('file', new Blob([body], { type: 'text/plain' }), label + '.txt')
  await request('project/' + task.id + '/uploads/attach', form)
  const [file] = (await detail()).attachments
  let version = (await request('project/project', { id: project.id })).lock_version
  async function share(enabled, host) {
    await request('project/share_project', {
      id: project.id, level: 'private', expected_lock_version: version++,
      grants: enabled ? [
        { kind: 'user', id: reader.id, can_write: false },
        { kind: 'agent', id: reader.agent, can_write: false },
      ] : [],
    }, 'POST', host)
  }
  await share(true)
  return { task, file, body, share }
}

const browser = await chromium.launch()
const context = await browser.newContext({
  baseURL: origin, locale: 'en-US', serviceWorkers: 'block', viewport: { width: 1440, height: 950 },
})
context.setDefaultTimeout(10000)
context.on('page', page => {
  page.on('pageerror', error => failures.push(error.message))
  page.on('response', response => {
    const path = new URL(response.url()).pathname
    if (response.status() >= 400) console.error('HTTP', response.status(), path)
    if (response.status() >= 500 || (response.status() >= 400 && path === '/socket.io/')) failures.push(path)
  })
})

async function openFile(resource, mobile = false) {
  const page = await context.newPage()
  if (mobile) await page.setViewportSize({ width: 390, height: 844 })
  const view = page.getByText(resource.body, { exact: true })
  const path = '/files?' + new URLSearchParams({ agent_id: reader.agent, uri: 'file://' + resource.file.id })
  await page.goto(path)
  await expect(view).toBeVisible({ timeout: 10000 })
  return { page, view, path }
}

async function login(page, email) {
  await page.goto('/user/login')
  await page.locator('input[type=email]').fill(email)
  await page.locator('input[type=password]').fill('Synthetic-E23!')
  await page.locator('button[type=submit]').click()
  await expect(page.locator('.user-menu-wrapper').first()).toBeVisible()
}

async function administration() {
  const page = await context.newPage()
  await login(page, 'event-probe-1@example.invalid')
  const panel = page.getByRole('region', { name: 'Events', exact: true })
  const button = name => panel.getByRole('button', { name, exact: true })
  const read = () => request('dream/events', undefined, 'GET')
  const open = async () => {
    await page.goto('/dream')
    await page.getByRole('tab', { name: 'Events', exact: true }).press('Enter')
    await expect(button('Add rule')).toBeEnabled()
  }
  await open()
  const add = async (event, key, level, actions) => {
    await panel.getByRole('textbox', { name: /Search .* events/ }).fill(event)
    await button('Add rule').click()
    await panel.getByRole('textbox', { name: 'Rule key' }).fill(key)
    if (level) {
      await panel.getByRole('combobox', { name: 'Priority' }).click()
      await page.getByRole('option', { name: level, exact: true }).click()
    }
    if (event === 'mail.inbound.admitted') {
      await panel.getByRole('spinbutton', { name: 'Required connection ID' }).fill('17')
    }
    for (const action of actions) await panel.getByRole('checkbox', { name: action }).click()
    await panel.getByRole('switch', { name: 'Observe only' }).click()
    const before = (await read()).registry.revision
    await button('Simulate').click()
    for (const action of actions) await expect(panel.getByText(key + ' · ' + action, { exact: false })).toBeVisible()
    assert.equal((await read()).registry.revision, before)
    await button('Publish').click()
    await expect(button('Suspend ' + key)).toBeEnabled()
  }
  await add('file.access_gained', 'admin.pdf', 'Normal', ['Classify PDF', 'Summarize PDF'])
  await add('file.access_gained', 'admin.views', null, ['Revalidate files'])
  await add('file.access_gained', 'admin.preview', 'Low', ['Create thumbnail'])
  await page.setViewportSize({ width: 390, height: 844 })
  await page.addLocatorHandler(page.locator('.q-drawer__backdrop'), backdrop =>
    backdrop.click({ position: { x: 380, y: 150 } }))
  await add('mail.inbound.admitted', 'admin.mail', null, ['Refresh monitoring'])
  await button('Suspend admin.mail').click()
  await expect(button('Resume admin.mail')).toBeEnabled()
  await open()
  const rules = (await read()).registry.rules
  assert.deepEqual(rules.filter(r => !r.enabled).map(r => r.key), ['admin.mail'])
  assert.deepEqual(rules.find(r => r.key === 'admin.pdf').actions.sort(), ['classify_pdf', 'summarize_pdf'])
  assert.equal(rules.find(r => r.key === 'admin.mail').connection_id, 17)
  const statistics = page.getByRole('dialog', { name: 'Delivery statistics' })
  await button('Delivery statistics').press('Enter')
  const failed = statistics.getByText('admin.failed · Refresh monitoring', { exact: true })
  await expect(failed).toBeVisible()
  await expect(statistics.getByText('Expired leases · 1', { exact: true }).first()).toBeVisible()
  const trace = page.getByRole('dialog', { name: 'Related deliveries' })
  if (reader.sample) {
    await statistics.getByRole('button', { name: 'View branch deliveries admin.failed refresh_dream' }).press('Enter')
    await expect(trace.getByText(/Rule at admission/)).toBeVisible()
    await expect(trace.getByRole('button', { name: 'Retry admin.failed refresh_dream' })).toBeVisible()
    await expect(trace.getByText(/admin.sibling/)).toHaveCount(0)
    await page.keyboard.press('Escape')
    await expect(trace).toHaveCount(0)
    await expect(failed).toBeVisible()
  }
  await page.keyboard.press('Escape')
  await expect(statistics).toHaveCount(0)
  if (reader.sample) {
    const receipt = button('Open Dream receipt sample.other.32 refresh_dream')
    await receipt.press('Enter')
    const dialog = page.getByRole('dialog')
    await expect(dialog.getByText('document:synthetic-source', { exact: true }).first()).toBeVisible()
    await dialog.getByRole('button', { name: 'View receipt deliveries' }).press('Enter')
    await expect(trace.getByText(/sample.other.32/)).toBeVisible()
    await expect(trace.getByText('Original rule details unavailable.')).toBeVisible()
    await expect(trace.getByText(/admin.failed/)).toHaveCount(0)
    await page.keyboard.press('Escape')
    await expect(trace).toHaveCount(0)
    await expect(dialog.getByText('document:synthetic-source', { exact: true }).first()).toBeVisible()
    await page.keyboard.press('Escape')
    await expect(dialog).toHaveCount(0)
    await expect(receipt).toBeEnabled()
    await button('View occurrence branches admin.failed refresh_dream').click()
    for (const key of ['admin.failed', 'admin.sibling']) {
      await expect(trace.getByRole('button', { name: 'Retry ' + key + ' refresh_dream' })).toBeVisible()
    }
    await page.keyboard.press('Escape')
    await expect(trace).toHaveCount(0)
    console.log('Verified the receipt round trip, exact branch and both siblings on mobile.')
  }
  await button('Retry admin.failed refresh_dream').click()
  const confirm = page.getByRole('dialog').getByRole('button', { name: 'Retry', exact: true })
  await expect(confirm).toBeFocused()
  await confirm.press('Enter')
  await expect(button('Retry admin.failed refresh_dream')).toHaveCount(0)
  await expect(button('Retry admin.sibling refresh_dream')).toBeEnabled()
  const history = () => request('dream/events/deliveries', undefined, 'GET')
  const { items, queue, total } = await history()
  assert.equal(items.find(row => row.rule_key === 'admin.failed').status, 'pending')
  assert.equal(items.find(row => row.rule_key === 'admin.failed').lease_expirations, 1)
  assert.equal(items.find(row => row.rule_key === 'admin.sibling').status, 'error')
  assert.equal(Object.values(queue).reduce((sum, level) => sum + level.total, 0), total)
  assert.ok(queue.normal.ready >= 1)
  assert.ok(Number.isInteger(queue.normal.oldest_ready_seconds) && queue.normal.oldest_ready_seconds >= 0)
  await publish([])
  const frozen = await history()
  assert.equal(frozen.queue.normal.ready, 0)
  assert.equal(frozen.queue.normal.oldest_ready_seconds, null)
  assert.ok(frozen.queue.normal.suspended > queue.normal.suspended)
  assert.equal(frozen.total, total)
  await button('Delivery statistics').click()
  await expect(failed).toBeVisible()
  await statistics.getByRole('button', { name: 'Close', exact: true }).click()
  const report = await request('dream/events/diagnostics?page_size=500', undefined, 'GET')
  const branch = report.items.find(item => item.rule_key === 'admin.failed')
  assert.equal(branch.metrics.suspended, 1)
  assert.equal(branch.metrics.lease_expirations, 1)
  assert.equal(branch.metrics.oldest_ready_seconds, null)
  assert.deepEqual(failures, [])
  console.log('Verified Dream administration in Chromium, including PDF, Mail and single retry.')
}

if (reader.admin) {
  try { await administration() }
  finally { await browser.close() }
} else try {
  const account = await context.newPage()
  await login(account, reader.email)
  const target = await fixture('Revocable')
  const stable = await fixture('Retained')
  const revalidate = event => publish([{ key: 'views.revoke', event, level: 'immediate',
    source: 'project', actions: ['revalidate_files'], enabled: true }])
  await revalidate('file.access_lost')
  const first = await openFile(target)
  const second = await openFile(target, true)
  const other = await openFile(stable)
  const project = await context.newPage()
  await project.goto('/project/' + target.task.id)
  await project.getByRole('article').getByRole('button', { name: /Revocable\.txt/ }).first().press('Enter')
  const attachment = project.getByText(target.body, { exact: true })
  for (const view of [attachment, first.view, second.view, other.view]) await expect(view).toBeVisible()
  let downloads = 0
  other.page.on('request', req => {
    if (new URL(req.url()).pathname === '/api/file-share/browser/content') downloads++
  })
  const started = Date.now()
  await target.share(false)
  for (const view of [first.view, second.view, attachment]) await expect(view).toHaveCount(0)
  await expect(other.view).toBeVisible()
  assert.equal(downloads, 0)
  const localMs = Date.now() - started

  await revalidate('share.revoked')
  await target.share(true)
  await first.page.goto(first.path)
  await expect(first.view).toBeVisible()
  await context.setOffline(true)
  // The other server never emits an immediate hint on the browser's process.
  await target.share(false, 'http://events-peer:8000')
  await expect(first.view).toBeVisible()
  const online = Date.now()
  await context.setOffline(false)
  await expect(first.view).toHaveCount(0)
  const onlineMs = Date.now() - online
  await expect(other.view).toBeVisible()

  // Measure real elapsed time with no navigation, focus or network change.
  await target.share(true)
  await first.page.goto(first.path)
  await expect(first.view).toBeVisible()
  const missed = Date.now()
  await target.share(false, 'http://events-peer:8000')
  await expect(first.view).toHaveCount(0, { timeout: 70000 })
  const peerMs = Date.now() - missed
  await expect(other.view).toBeVisible()
  assert.equal(downloads, 0)

  await account.locator('.user-menu-wrapper').first().click()
  await account.locator('.user-menu-logout').click()
  await account.getByRole('dialog').getByRole('button').last().click()
  await expect(account.locator('.user-menu-wrapper')).toHaveCount(0)
  await expect(other.view).toHaveCount(0)
  await login(account, reader.other)
  await expect(other.page.locator('.user-menu-wrapper').first()).toBeVisible()
  await expect(other.view).toHaveCount(0)
  await other.page.reload()
  await expect(other.page.locator('.user-menu-wrapper').first()).toBeVisible()
  await expect(other.view).toHaveCount(0)
  console.log(JSON.stringify({ browser: 'chromium', localMs, onlineMs, peerMs, downloads }))
  assert.deepEqual(failures, [])
  await publish([])
} catch (error) {
  for (const page of context.pages()) {
    console.error(new URL(page.url()).pathname, (await page.locator('body').innerText()).slice(-400))
  }
  console.error(failures)
  throw error
} finally {
  await browser.close()
}
