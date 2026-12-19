import { test, expect, jsonRoute, mount, setPrivileges } from './fixtures.mjs'

const service = { id: 8, label: 'Synthetic Cloud', code: 'cloud', can_disable: true, can_edit: true,
  has_file_share: true, has_carddav: true, connection_schema: { params: {
    login: { label: 'Account login', type: 'string' }, password: { label: 'Secret phrase', type: 'password' },
    'services.work_delegation_scope': { label: 'Work delegation', type: 'string', default: 'team' },
  } } }
const row = { id: 17, service_id: 8, service_code: 'cloud', service_label: service.label,
  active: true, params: { login: 'example' }, configured_params: ['password'], user_id: 1 }
const button = (page, name) => page.getByRole('button', { name, exact: true })
async function shell(page, width, component, route, privileges) {
  await page.setViewportSize({ width, height: 900 })
  await jsonRoute(page, '**/api/connections/service-options', [service])
  await mount(page, component, { route, privileges, shell: true, dark: width < 1024 })
  if (width < 1024 && await page.locator('.q-drawer__backdrop').isVisible()) {
    await page.locator('.q-drawer__backdrop').click({ position: { x: width - 10, y: 180 } })
  }
}

for (const width of [1440, 390]) {
  test(`personal account creation, preserved secret and removal at ${width}`, async ({ page }, testInfo) => {
    let saved = null
    const changes = []
    await page.route('**/api/connections/personal?*', route => route.fulfill({ json: saved ? [saved] : [] }))
    await page.route('**/api/connections', route => {
      changes.push(route.request().postDataJSON())
      saved = structuredClone(row)
      return route.fulfill({ status: 201, json: { id: row.id } })
    })
    await page.route('**/api/connections/personal/17', route => {
      if (route.request().method() === 'DELETE') saved = null
      else {
        const payload = route.request().postDataJSON()
        changes.push(payload)
        Object.assign(saved, payload)
      }
      return route.fulfill({ status: 204 })
    })
    await jsonRoute(page, '**/api/mail/approvers', [])
    await jsonRoute(page, '**/api/connections/overview?*', [
      { id: 8, agent_id: 7, service_id: service.id, active: true, params: { login: 'agent-login' }, configured_params: [] },
    ])
    await shell(page, width, 'app/index/pages/services.vue', '/services?tab=connections', ['CONNECTION_EDIT', 'FILE_ACCESS'])
    const rows = page.locator(width < 1024 ? '.connection-mobile-card' : '.connection-table tbody tr')
    const mine = rows.filter({ hasText: /example|changed/ })
    await expect(rows.filter({ hasText: 'agent-login' })).toBeVisible()
    await button(page, 'All').click()
    await button(page, 'New Connection').click()
    const dialog = page.getByRole('dialog')
    await button(dialog, 'User').click()
    await expect(dialog.getByRole('combobox', { name: 'User', exact: true })).toBeVisible()
    await expect(dialog.getByRole('combobox', { name: 'Agent' })).toHaveCount(0)
    await dialog.getByRole('combobox', { name: 'Service', exact: true }).click()
    await page.getByRole('option', { name: service.label }).click()
    await dialog.getByRole('textbox', { name: /Account login/ }).fill('example')
    await dialog.locator('input[type=password]').fill('synthetic-only')
    await button(dialog, 'Create').click()
    await expect(mine).toContainText('Me')
    await expect(mine.getByRole('link', { name: /Browse files/ })).toHaveAttribute('href', /files\?connection_id=17$/)
    await expect(rows.filter({ hasText: 'agent-login' })).toBeVisible()
    expect(changes[0]).toEqual({ user_id: 1, service_id: 8, active: true, params: { login: 'example', password: 'synthetic-only' } })
    await expect(dialog).toHaveCount(0)
    await mine.scrollIntoViewIfNeeded()
    await page.screenshot({ animations: 'disabled', path: testInfo.outputPath('accounts.png') })
    await button(mine, 'Edit').click()
    await expect(dialog.locator('input[type=password]')).toHaveValue('')
    await dialog.getByRole('textbox', { name: /Account login/ }).fill('changed')
    await button(dialog, 'Edit').click()
    await expect(mine).toContainText('changed')
    expect(changes[1]).toEqual({ active: true, params: { login: 'changed' } })
    await page.getByRole('switch', { name: /changed/ }).click()
    await expect(page.getByRole('switch', { name: /changed/ })).not.toBeChecked()
    expect(changes[2]).toEqual({ active: false })
    await button(mine, 'Delete').click()
    await button(dialog, 'Delete').click()
    await expect(mine).toHaveCount(0)
    await expect(rows.filter({ hasText: 'agent-login' })).toBeVisible()
  })

  test(`switch file accounts, share a folder and respect a direct grant at ${width}`, async ({ page }, testInfo) => {
    await jsonRoute(page, '**/api/connections/personal?*', [row, { ...row, id: 29, active: false }])
    const grant = { connection_id: 42, locator: 'Private/report.pdf', service_code: 'other', can_write: false }
    await page.route('**/api/connections/shared?*', route => route.fulfill({
      json: new URL(route.request().url()).searchParams.get('kind') === 'file' ? [grant] : [],
    }))
    const path = 'Archives 50% #1'
    const account = 'Synthetic Cloud · example · #17'
    const paths = []
    let name = 'notes.txt'
    await page.route('**/api/connections/17/files*', route => {
      if (route.request().method() === 'PATCH') {
        const payload = route.request().postDataJSON()
        paths.push(decodeURIComponent(payload.path))
        name = payload.name
        return route.fulfill({ status: 204 })
      }
      const folder = decodeURIComponent(new URL(route.request().url()).searchParams.get('path'))
      paths.push(folder)
      const item = !folder ? { name: path, locator: path, is_collection: true, size: 0 }
        : { name, locator: path + '/' + name, size: 123, is_collection: false }
      return route.fulfill({ json: { items: [item], total: 1 } })
    })
    let policy = { lock_version: 3, can_manage: true, grants: [], level: 'private', can_write: false,
      options: [{ kind: 'team', id: 12, label: 'Project team', can_write: false }],
      owner: { kind: 'user', id: 1, label: 'Test User', can_write: true }, owner_groups: [] }
    const writes = []
    await page.route('**/api/connections/17/sharing?*', route => {
      if (route.request().method() === 'PUT') {
        const query = new URL(route.request().url()).searchParams
        const update = route.request().postDataJSON()
        writes.push({ ...Object.fromEntries(query), ...update })
        policy = { ...policy, level: update.level, lock_version: 4, grants: policy.options }
      }
      return route.fulfill({ json: policy })
    })
    await shell(page, width, 'app/file_share/pages/index.vue', '/files', ['FILE_EDIT', 'CONNECTION_ACCESS'])
    await expect(page.getByRole('main').getByRole('link', { name: 'Connections', exact: true })).toHaveAttribute('href', /services\?tab=connections$/)
    await expect(button(page, 'Browse files for ' + account)).toBeVisible()
    await expect(page.getByText(/#29/)).toHaveCount(0)
    if (width < 1024) await expect(page.locator('.q-drawer--left')).not.toBeInViewport()
    await page.screenshot({ path: testInfo.outputPath('picker.png') })
    await button(page, 'Browse files for ' + account).press('Enter')
    await button(page, 'Open ' + path).click()
    await expect(button(page, 'notes.txt')).toBeVisible()
    await page.screenshot({ path: testInfo.outputPath('folder.png') })
    await button(page, 'Share “' + path + '”').click()
    await page.getByRole('combobox', { name: 'Sharing' }).press('Enter')
    await button(page, 'Project team: Read').click()
    await expect.poll(() => writes.length).toBe(1)
    expect(writes[0]).toMatchObject({ kind: 'file_folder', locator: path, expected_lock_version: 3, level: 'groups',
      grants: [{ kind: 'team', id: 12, can_write: false }] })
    await page.keyboard.press('Escape')
    await button(page.getByRole('dialog'), 'Close').click()
    await button(page, 'Rename “notes.txt”').click()
    await page.getByLabel('New name').fill('final.txt')
    await button(page.getByRole('dialog'), 'Save').click()
    await expect(button(page, 'final.txt')).toBeVisible()
    expect(paths).toEqual(['', path, path + '/notes.txt', path])
    await button(page, 'Switch account').click()
    await button(page, 'Browse files for other · #42').click()
    await expect(button(page, grant.locator)).toBeVisible()
    await expect(button(page, 'final.txt')).toHaveCount(0)
    await expect(page.getByRole('button', { name: /^(Delete|Rename|Share) “/ })).toHaveCount(0)
    const requests = []
    await page.route('**/api/connections/42/files?*', route => {
      requests.push(Object.fromEntries(new URL(route.request().url()).searchParams))
      return route.fulfill({ contentType: 'application/pdf', body: 'Synthetic report' })
    })
    const download = page.waitForEvent('download')
    await button(page, grant.locator).click()
    expect((await download).suggestedFilename()).toBe('report.pdf')
    expect(requests).toEqual([{ path: grant.locator, download: 'true' }])
    await setPrivileges(page, [])
    await expect(button(page, grant.locator)).toHaveCount(0)
  })
}

test('a shared folder is browsable without connection administration and follows changes to file permissions', async ({ page }) => {
  const grant = { connection_id: 35, locator: 'Private/Team', service_code: 'cloud', can_write: false }
  await page.route('**/api/connections/shared?*', route => route.fulfill({
    json: new URL(route.request().url()).searchParams.get('kind') === 'file_folder' ? [grant] : [],
  }))
  const paths = []
  await page.route('**/api/connections/35/files?*', route => {
    paths.push(new URL(route.request().url()).searchParams.get('path'))
    if (paths.length === 1) return route.fulfill({ status: 503, json: {} })
    return route.fulfill({ json: { total: 1, items: [
      { name: 'agenda.txt', locator: grant.locator + '/agenda.txt', size: 13000, is_collection: false },
    ] } })
  })
  await shell(page, 1440, 'app/file_share/pages/index.vue', '/files?connection_id=35', ['FILE_ACCESS'])
  await button(page, grant.locator).click()
  await button(page, 'Retry').click()
  await expect(button(page, 'agenda.txt')).toBeVisible()
  expect(paths).toEqual([grant.locator, grant.locator])
  await expect(page.getByRole('button', { name: /^(Delete|Rename|Share) “/ })).toHaveCount(0)
  grant.can_write = true
  await setPrivileges(page, ['FILE_EDIT'])
  await expect(button(page, 'Rename “agenda.txt”')).toBeVisible()
  await expect(page.getByRole('button', { name: /^Share “/ })).toHaveCount(0)
  await setPrivileges(page, ['FILE_ACCESS'])
  await expect(button(page, 'Rename “agenda.txt”')).toHaveCount(0)
  await expect(button(page, 'agenda.txt')).toBeVisible()
})

test('connection owners stay isolated when a personal read fails or the user only has read access', async ({ page }) => {
  await jsonRoute(page, '**/api/mail/approvers', [])
  await jsonRoute(page, '**/api/connections/overview?*', [
    { id: 8, agent_id: 7, service_id: service.id, active: true, params: { login: 'agent-login' }, configured_params: [] },
  ])
  let reads = 0
  await page.route('**/api/connections/personal?*', route => ++reads === 1
    ? route.fulfill({ status: 503, json: {} })
    : route.fulfill({ json: [row, { ...row, user_id: 2, id: 18, params: { login: 'unrelated-login' } }] }))
  await shell(page, 1440, 'app/index/pages/services.vue', '/services?tab=connections', ['CONNECTION_ACCESS'])
  await expect(page.getByText('agent-login', { exact: true })).toBeVisible()
  await button(page, 'Retry').click()
  await expect(page.getByText('example', { exact: true })).toBeVisible()
  await expect(page.getByText('unrelated-login')).toHaveCount(0)
  await expect(button(page, 'New Connection')).toHaveCount(0)
  await expect(button(page, 'Edit')).toHaveCount(0)
  await expect(button(page, 'Delete')).toHaveCount(0)
  await expect(page.getByRole('switch')).toHaveCount(0)
  await page.getByText('example', { exact: true }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await page.getByRole('combobox', { name: 'Filter by agent', exact: true }).click()
  await page.getByRole('option', { name: 'Alice Example', exact: true }).click()
  await expect(page.getByText('example', { exact: true })).toHaveCount(0)
  await expect(page.getByText('agent-login', { exact: true })).toBeVisible()
})

for (const [width, scope] of [[1440, 'CONNECTION_MANAGE_ALL'], [390, 'CONNECTION_MANAGE_TEAM']]) {
  test(`manage another user's connections and switch owner filters at ${width}`, async ({ page }, testInfo) => {
    const users = [{ id: 1, label: 'Test User' }, { id: 23, label: 'Lou Example' }]
    const accounts = [row]
    const changes = []
    await jsonRoute(page, '**/api/mail/approvers', [])
    await jsonRoute(page, '**/api/connections/user-options?*', users)
    await jsonRoute(page, '**/api/connections/overview?*', [
      { id: 8, agent_id: 7, service_id: service.id, active: true, params: { login: 'agent-login' }, configured_params: [] },
    ])
    await page.route('**/api/connections/personal?*', route => {
      const managed = new URL(route.request().url()).searchParams.get('managed') === 'true'
      return route.fulfill({ json: managed ? accounts : [row] })
    })
    await page.route('**/api/connections', route => {
      const body = route.request().postDataJSON()
      changes.push(body)
      accounts.push({ ...row, id: 26, user_id: body.user_id, params: { login: body.params.login } })
      return route.fulfill({ status: 201, json: { id: 26 } })
    })
    await page.route('**/api/connections/personal/26', route => {
      const body = route.request().postDataJSON()
      changes.push(body)
      accounts[1].params = body.params
      return route.fulfill({ status: 204 })
    })
    const privileges = ['CONNECTION_EDIT', 'FILE_EDIT', scope]
    await shell(page, width, 'app/index/pages/services.vue', '/services?tab=connections', privileges)
    const choose = async (container, field, option) => {
      await container.getByRole('combobox', { name: field, exact: true }).click()
      await page.getByRole('option', { name: option, exact: true }).click()
    }
    const dialog = page.getByRole('dialog')
    await expect(page.getByText('example', { exact: true })).toBeVisible()
    await button(page, 'New Connection').click()
    await button(dialog, 'User').click()
    if (width >= 1024) {
      const field = dialog.getByRole('combobox', { name: 'User', exact: true })
      await field.fill('lou')
      await expect(page.getByRole('option', { name: 'Lou Example' })).toBeVisible()
      await expect(page.getByRole('option', { name: 'Test User' })).toHaveCount(0)
      await field.press('ArrowDown')
      await field.press('Enter')
    } else {
      await choose(dialog, 'User', 'Lou Example')
    }
    await choose(dialog, 'Service', service.label)
    await dialog.getByLabel(/Account login/).fill('remote-account')
    await dialog.locator('input[type=password]').fill('synthetic-only')
    await page.screenshot({ animations: 'disabled', path: testInfo.outputPath('new-user.png') })
    await button(dialog, 'Create').click()
    const rows = page.locator(width < 1024 ? '.connection-mobile-card' : '.connection-table tbody tr')
    const remote = rows.filter({ hasText: 'Lou Example' })
    await expect(remote).toContainText('remote-account')
    expect(changes[0]).toEqual({ user_id: 23, service_id: 8, active: true, params: { login: 'remote-account', password: 'synthetic-only' } })
    await expect(remote.getByRole('link', { name: /Browse files/ })).toHaveCount(0)
    await choose(page, 'Filter by user', 'Lou Example')
    await expect(rows).toHaveCount(1)
    await expect(remote).toBeVisible()
    await remote.scrollIntoViewIfNeeded()
    await page.screenshot({ animations: 'disabled', path: testInfo.outputPath('user-filter.png') })
    await button(remote, 'Edit').click()
    await expect(dialog.getByRole('combobox', { name: 'User', exact: true })).toBeDisabled()
    await dialog.getByLabel(/Account login/).fill('remote-change')
    await button(dialog, 'Edit').click()
    await expect(remote).toContainText('remote-change')
    expect(changes[1]).toEqual({ active: true, params: { login: 'remote-change' } })
    await button(page, 'New Connection').click()
    await expect(dialog).toContainText('Lou Example')
    await choose(dialog, 'Service', service.label)
    await dialog.locator('input[type=password]').fill('owner-specific')
    await choose(dialog, 'User', 'Test User')
    await choose(dialog, 'Service', service.label)
    await expect(dialog.locator('input[type=password]')).toHaveValue('')
    await button(dialog, 'Cancel').click()
    await choose(page, 'Filter by agent', 'Alice Example')
    await expect(rows).toHaveCount(1)
    await expect(rows).toContainText('agent-login')
    await choose(page, 'Filter by user', 'Lou Example')
    await expect(remote).toBeVisible()
    await button(remote, 'Edit').click()
    await expect(dialog).toBeVisible()
    await setPrivileges(page, ['CONNECTION_EDIT'])
    await expect(dialog).toHaveCount(0)
    await expect(remote).toHaveCount(0)
    await expect(page.getByText('example', { exact: true })).toBeVisible()
    await page.getByRole('combobox', { name: 'Filter by user' }).click()
    await expect(page.getByRole('option', { name: 'Lou Example' })).toHaveCount(0)
  })
}
