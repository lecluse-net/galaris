import { test, expect, jsonRoute, mount, setPrivileges } from './fixtures.mjs'

test('the user directory combines text, role, team and status on the server', async ({ page }) => {
  await jsonRoute(page, '**/api/authorize/role-options', [{ id: 11, code: 'SYNTHETIC_READER', display_name: 'Reader' }])
  await jsonRoute(page, '**/api/teams', [{ id: 21, name: 'Research' }])
  const requests = []
  await page.route('**/api/auth/users?*', route => {
    const filters = Object.fromEntries(new URL(route.request().url()).searchParams)
    requests.push(filters)
    const match = filters.search === 'archived' && filters.role_id === '11'
      && filters.team_id === '21' && filters.is_active === 'false'
    return route.fulfill({
      headers: { 'x-total-count': match ? '1' : '0' },
      json: match ? [{ id: 23, email: 'archived@example.invalid', display_name: 'Archived user',
        is_active: false, created_at: '2026-01-01T00:00:00Z' }] : [],
    })
  })
  await mount(page, 'core/user/pages/users.vue', {
    route: '/users', privileges: ['READ_USER', 'READ_ASSIGNMENT', 'TEAM_ACCESS'],
  })
  await expect(page.getByRole('tab', { name: 'Assignments', exact: true })).toHaveCount(0)
  await page.getByRole('textbox', { name: 'Search', exact: true }).fill('archived')
  for (const [field, value] of [['Role', 'Reader'], ['Team', 'Research'], ['Status', 'Inactive']]) {
    await page.getByRole('combobox', { name: field, exact: true }).click()
    await page.getByRole('option', { name: value, exact: true }).click()
  }
  await expect(page.getByText('archived@example.invalid', { exact: true })).toBeVisible()
  expect(requests.at(-1)).toMatchObject({ search: 'archived', role_id: '11', team_id: '21', is_active: 'false', skip: '0' })
  await page.getByRole('textbox', { name: 'Search', exact: true }).fill('')
  await expect(page.getByText('archived@example.invalid', { exact: true })).toHaveCount(0)
  expect(requests.at(-1)).not.toHaveProperty('search')
})

test('directory filters refresh on reopening after hidden changes and privilege revocation', async ({ page }) => {
  const reads = { roles: 0, teams: 0 }
  const role = { id: 11, code: 'SYNTHETIC_READER', display_name: 'Reader' }
  let team = 'Research'
  await jsonRoute(page, '**/api/auth/users?*', [])
  await page.route('**/api/authorize/role-options', route => {
    reads.roles++
    return route.fulfill({ json: [role] })
  })
  await page.route('**/api/teams', route => {
    reads.teams++
    return route.fulfill({ json: [{ id: 21, name: team }] })
  })
  await jsonRoute(page, '**/api/authorize/roles', [{ ...role, privileges: [] }])
  await jsonRoute(page, '**/api/authorize/privilege-lists', [])
  await jsonRoute(page, '**/api/authorize/privileges', [])
  await page.route('**/api/authorize/roles/11', route => {
    expect(route.request().method()).toBe('PUT')
    Object.assign(role, route.request().postDataJSON())
    return route.fulfill({ json: role })
  })
  const privileges = ['READ_USER', 'READ_ASSIGNMENT', 'TEAM_ACCESS']
  await mount(page, 'core/user/pages/users.vue', { route: '/users', privileges: [...privileges, 'MANAGE_ROLE'] })
  const filter = name => page.getByRole('combobox', { name, exact: true })
  async function checkOptions(expectedReads) {
    const expected = { roles: expectedReads, teams: expectedReads }
    await expect.poll(() => reads).toEqual(expected)
    for (const [field, label] of [['Role', role.display_name], ['Team', team]]) {
      await filter(field).click()
      await expect(page.getByRole('option', { name: label, exact: true })).toBeVisible()
      await page.keyboard.press('Escape')
    }
    expect(reads).toEqual(expected)
  }
  await checkOptions(1)
  await page.getByRole('tab', { name: 'Roles', exact: true }).click()
  await page.getByRole('button', { name: 'Edit role', exact: true }).click()
  team = 'Updated research'
  await page.evaluate(() => window.testApp.emitSocket('user_avatar.changed', { data: {} }))
  const dialog = page.getByRole('dialog')
  await dialog.getByRole('textbox', { name: 'Display name', exact: true }).fill('Updated reader')
  await dialog.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Updated reader', exact: true })).toBeVisible()
  expect(reads).toEqual({ roles: 1, teams: 1 })
  await page.getByRole('tab', { name: 'Users', exact: true }).click()
  await checkOptions(2)
  await setPrivileges(page, ['READ_USER'])
  await expect(filter('Role')).toHaveCount(0)
  await expect(filter('Team')).toHaveCount(0)
  expect(reads).toEqual({ roles: 2, teams: 2 })
  role.display_name = 'Restored reader'
  team = 'Restored research'
  await setPrivileges(page, privileges)
  await checkOptions(3)
})

async function stubUserModels(page, userId) {
  await jsonRoute(page, '**/api/llm/me/options?include_native_voices=false', {
    profiles: [{ id: 17, label: 'Research profile' }], current_profile_id: null, voices: [],
  })
  await jsonRoute(page, '**/api/llm/me/native-voices', { native_voices: [] })
  await jsonRoute(page, `**/api/llm/users/${userId}/preferences`, { profile_id: null, voice_llm_id: null, voice_mode: 'tts', voice_code: null })
}

test('a remote photo change updates the currently filtered directory without an avatar lookup', async ({ page }) => {
  const first = '/api/auth/avatars/synthetic-before'
  const second = '/api/auth/avatars/synthetic-after'
  let photo = first
  const filters = []
  await page.route('**/api/auth/avatars/*', route => route.fulfill({
    contentType: 'image/gif', body: Buffer.from('R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7', 'base64'),
  }))
  await page.route('**/api/auth/users?*', route => {
    filters.push(new URL(route.request().url()).searchParams.get('search'))
    return route.fulfill({ json: [{ id: 23, email: 'observed@example.invalid', display_name: 'Observed user',
      avatar_url: photo, is_active: true, created_at: '2026-01-01T00:00:00Z' }], headers: { 'x-total-count': '1' } })
  })
  await mount(page, 'core/user/pages/users.vue', { route: '/users', privileges: ['READ_USER'] })
  const search = page.getByRole('textbox', { name: 'Search', exact: true })
  await search.fill('observed')
  await expect.poll(() => filters.at(-1)).toBe('observed')
  const avatar = page.getByRole('img', { name: 'Observed user', exact: true })
  await expect(avatar).toHaveAttribute('src', first)
  const before = filters.length
  photo = second
  await page.evaluate(async () => {
    await window.testApp.emitSocket('user_avatar.changed', { data: {} })
    await window.testApp.emitSocket('user_avatar.changed', { data: {} })
  })
  await expect(avatar).toHaveAttribute('src', second)
  await expect(search).toHaveValue('observed')
  expect(filters.slice(before)).toEqual(['observed'])
  photo = null
  await page.evaluate(() => window.testApp.emitSocket('user_avatar.changed', { data: {} }))
  await expect(avatar).toHaveCount(0)
  await expect(page.getByText('observed@example.invalid', { exact: true })).toBeVisible()
})

for (const width of [1440, 390]) {
  test(`user row editing respects privileges and keeps deletion separate (${width}px)`, async ({ page }, testInfo) => {
    const email = 'synthetic.user@example.invalid'
    const portrait = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7'
    await page.setViewportSize({ width, height: 900 })
    await stubUserModels(page, 23)
    await jsonRoute(page, '**/api/authorize/role-options', [])
    await jsonRoute(page, '**/api/teams', [])
    await jsonRoute(page, '**/api/teams?user_id=23', [])
    await page.route('**/api/auth/users?*', route => {
      const memberships = new URL(route.request().url()).searchParams.get('include_access') === 'true'
        ? { assignments: [{ id: 11, code: 'synthetic-reader', display_name: 'Reader' }], teams: [] }
        : {}
      return route.fulfill({
        headers: { 'x-total-count': '1' },
        json: [{ id: 23, email, display_name: 'Synthetic User', avatar_url: portrait, is_active: true, created_at: '2026-01-01T00:00:00Z',
          ...memberships }],
      })
    })
    await mount(page, 'core/user/pages/users.vue', {
      route: '/users', shell: true, dark: width < 1024,
      privileges: ['READ_USER', 'UPDATE_USER', 'DELETE_USER', 'READ_ASSIGNMENT', 'TEAM_ACCESS'],
    })
    if (width < 1024) {
      await page.locator('.q-drawer__backdrop').click({ position: { x: width - 10, y: 200 } })
    }

    const user = page.getByText(email, { exact: true })
    await expect(page.getByRole('img', { name: 'Synthetic User', exact: true })).toHaveJSProperty('naturalWidth', 1)
    const dialog = page.getByRole('dialog')
    await expect(page.getByText('Reader', { exact: true })).toBeVisible()
    await expect(page.getByText('No teams', { exact: true })).toBeVisible()
    await page.screenshot({ animations: 'disabled', path: testInfo.outputPath('users-list.png') })
    await user.click()
    await expect(dialog.getByLabel('Email', { exact: true })).toHaveValue(email)
    await expect(dialog.getByLabel('LLM profile', { exact: true })).toBeEnabled()
    await page.keyboard.press('Escape')
    await expect(dialog).toHaveCount(0)

    await setPrivileges(page, ['READ_USER', 'DELETE_USER'])
    await expect(page.getByText('Reader', { exact: true })).toHaveCount(0)
    await expect(page.getByText('No teams', { exact: true })).toHaveCount(0)
    await user.click()
    await expect(dialog).toHaveCount(0)
    await setPrivileges(page, ['READ_USER', 'UPDATE_USER', 'DELETE_USER'])

    await page.getByRole('button', { name: 'Delete', exact: true }).click()
    await expect(dialog.getByText('Confirm deletion', { exact: true })).toBeVisible()
    await expect(dialog).toHaveCount(1)
    await page.keyboard.press('Escape')
    await expect(dialog).toHaveCount(0)

    await page.getByRole('button', { name: 'Edit', exact: true }).press('Enter')
    await expect(dialog.getByLabel('Email', { exact: true })).toHaveValue(email)
    await expect(dialog.getByLabel('LLM profile', { exact: true })).toBeEnabled()
  })
}

test('editing my own assignments updates the account menu and revokes active privileges', async ({ page }) => {
  const editor = { id: 11, code: 'synthetic-editor', display_name: 'Editor' }
  const reader = { id: 12, code: 'synthetic-reader', display_name: 'Reader' }
  let assignments = [{ id: 111, user_id: 1, role_id: editor.id, role: editor, is_default: true }]
  await jsonRoute(page, '**/api/authorize/role-options', [editor, reader])
  await page.route('**/api/authorize/users/1/assignments', route => route.fulfill({ json: assignments }))
  await page.route('**/api/authorize/assignments', route => {
    expect(route.request().postDataJSON()).toEqual({ user_id: 1, role_id: reader.id })
    const assignment = { id: 112, user_id: 1, role_id: reader.id, is_default: false }
    assignments.push({ ...assignment, role: reader })
    return route.fulfill({ status: 201, json: assignment })
  })
  await page.route('**/api/authorize/assignments/111', route => {
    expect(route.request().method()).toBe('DELETE')
    assignments = assignments.filter(item => item.id !== 111)
    return route.fulfill({ status: 204 })
  })
  await mount(page, 'core/user/components/UserAdminAccess.vue', {
    shell: true, role: editor, privileges: ['MANAGE_ASSIGNMENT'],
    props: { userId: 1, disabled: false, eligibleManager: true,
      modelValue: { role_ids: [], team_ids: [], managed_team_ids: [], default_role_id: null } },
  })
  const account = page.getByRole('button', { name: 'My account', exact: true })
  const menu = page.locator('.user-menu-popup')
  const add = page.getByRole('button', { name: 'Add assignment', exact: true })
  await add.click()
  await page.getByRole('menuitem', { name: 'Reader (synthetic-reader)', exact: true }).click()
  await account.click()
  await expect(menu.getByText('Reader', { exact: true })).toBeVisible()
  await expect(menu.getByText('Editor', { exact: true })).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(menu).toBeHidden()

  await jsonRoute(page, '**/api/authorize/my-privileges', [])
  await page.getByRole('button', { name: 'Remove assignment Editor (synthetic-editor)' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'OK', exact: true }).click()
  await expect(add).toHaveCount(0)
  await account.click()
  await expect(menu.getByText('Reader', { exact: true })).toBeVisible()
  await expect(menu.getByText('Editor', { exact: true })).toHaveCount(0)
})

test('creates a user with assignments and teams, then manages their saved access', async ({ page }, testInfo) => {
  const roles = [
    { id: 11, code: 'synthetic-reader', display_name: 'Reader' },
    { id: 12, code: 'synthetic-editor', display_name: 'Editor' },
  ]
  const teams = [{ id: 21, name: 'Research', manager_user_id: null },
    { id: 22, name: 'Support', manager_user_id: null }, { id: 24, name: 'Design', manager_user_id: null }]
  const user = { id: 23, email: 'synthetic.member@example.invalid', is_active: true, created_at: '2026-01-01T00:00:00Z' }
  await stubUserModels(page, user.id)
  let created = false
  let createAttempts = 0
  let assignments = []
  let teamIds = []
  let teamCatalogueReads = 0
  const member = { id: user.id, label: user.email, active: true, avatar_url: null }
  await jsonRoute(page, '**/api/authorize/role-options', roles)
  await page.route('**/api/teams', route => {
    teamCatalogueReads++
    return route.fulfill({ json: teams.map((team, order) => ({
      ...team, order, description: '',
      human_count: Number(teamIds.includes(team.id)),
      human_members: teamIds.includes(team.id) ? [member] : [],
      manager: team.manager_user_id === user.id ? member : null,
    })) })
  })
  await jsonRoute(page, '**/api/agents/teams/agents', [])
  await page.route('**/api/teams?user_id=23', route => route.fulfill({ json: teams.filter(team => teamIds.includes(team.id)) }))
  await page.route('**/api/teams/22/manager', route => {
    expect(route.request().postDataJSON()).toEqual({ user_id: user.id })
    teams[1].manager_user_id = user.id
    return route.fulfill({ status: 204 })
  })
  await page.route('**/api/teams/*/humans/23', route => {
    const teamId = Number(new URL(route.request().url()).pathname.split('/')[3])
    const { present } = route.request().postDataJSON()
    teamIds = present ? [...teamIds, teamId] : teamIds.filter(id => id !== teamId)
    return route.fulfill({ status: 204 })
  })
  await page.route('**/api/authorize/users/23/assignments', route => route.fulfill({ json: assignments }))
  await page.route('**/api/authorize/assignments/111/default', route => {
    assignments = assignments.map(entry => ({ ...entry, is_default: entry.id === 111 }))
    return route.fulfill({ json: assignments[0] })
  })
  await page.route('**/api/auth/users?*', route => route.fulfill({
    headers: { 'x-total-count': created ? '1' : '0' },
    json: created ? [{
      ...user, assignments: assignments.map(entry => entry.role), teams: teams.filter(team => teamIds.includes(team.id)),
    }] : [],
  }))
  await page.route('**/api/auth/users', route => {
    const data = route.request().postDataJSON()
    expect(data).toMatchObject({ email: user.email, role_ids: [11, 12], default_role_id: 12, team_ids: [21, 24], managed_team_ids: [24],
      settings: { models: { profile_id: 17 } } })
    if (++createAttempts === 1) return route.fulfill({ status: 400, json: { detail: 'Creation refused. Try again.' } })
    assignments = data.role_ids.map(roleId => ({
      id: 100 + roleId, user_id: user.id, role_id: roleId, role: roles.find(role => role.id === roleId),
      is_default: roleId === data.default_role_id, user,
    }))
    teamIds = data.team_ids
    for (const team of teams) if (data.managed_team_ids.includes(team.id)) team.manager_user_id = user.id
    created = true
    return route.fulfill({ status: 201, json: user })
  })

  await mount(page, 'core/user/pages/users.vue', {
    route: '/users', shell: true,
    privileges: ['READ_USER', 'CREATE_USER', 'UPDATE_USER', 'MANAGE_ASSIGNMENT', 'TEAM_ACCESS', 'TEAM_EDIT', 'TEAM_MEMBERS_EDIT'],
  })
  const dialog = page.getByRole('dialog')
  const addOption = async (option, action) => {
    await dialog.getByRole('button', { name: action, exact: true }).click()
    await page.getByRole('menuitem', { name: option, exact: true }).click()
  }
  const teamRow = name => page.getByRole('row').filter({ has: page.getByRole('cell', { name, exact: true }) })
  const openTeams = () => page.getByRole('tab', { name: 'Teams', exact: true }).click()
  const openUsers = () => page.getByRole('tab', { name: 'Users', exact: true }).click()
  await openTeams()
  await expect(teamRow('Research')).toBeVisible()
  expect(teamCatalogueReads).toBe(1)
  await openUsers()
  await page.getByRole('button', { name: 'New User', exact: true }).click()
  await dialog.getByLabel('Email', { exact: true }).fill(user.email)
  const password = dialog.getByLabel('Password', { exact: true })
  const confirmation = dialog.getByLabel('Confirm password', { exact: true })
  const create = dialog.getByRole('button', { name: 'Create', exact: true })
  await password.fill('password-123')
  await confirmation.fill('password-123')
  await create.click()
  await expect(password).toHaveAttribute('aria-invalid', 'true')
  await password.fill('synthetic-password-123')
  await create.click()
  await expect(confirmation).toHaveAttribute('aria-invalid', 'true')
  expect(createAttempts).toBe(0)
  await confirmation.fill('synthetic-password-123')
  await dialog.getByLabel('LLM profile', { exact: true }).click()
  await page.getByRole('option', { name: 'Research profile', exact: true }).click()
  const addAssignment = dialog.getByRole('button', { name: 'Add assignment', exact: true })
  const assignmentMenu = page.getByRole('menu', { name: 'Add assignment', exact: true })
  await addAssignment.press('Enter')
  await expect(assignmentMenu).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(assignmentMenu).toHaveCount(0)
  await expect(addAssignment).toBeFocused()
  await addOption('Reader (synthetic-reader)', 'Add assignment')
  await addOption('Editor (synthetic-editor)', 'Add assignment')
  const editorDefault = dialog.getByRole('radio', { name: 'Set Editor (synthetic-editor) as default' })
  await editorDefault.press('Space')
  await expect(editorDefault).toBeChecked()
  await addOption('Research', 'Add team')
  await addOption('Design', 'Add team')
  await dialog.getByRole('checkbox', { name: 'Team lead for Design' }).click()
  await expect(dialog.getByRole('checkbox', { name: 'Team lead for Design' })).toBeChecked()
  await expect(dialog.getByRole('cell', { name: 'Research', exact: true })).toBeVisible()
  await dialog.screenshot({ path: testInfo.outputPath('user-create-light.png') })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.evaluate(() => window.testApp.dark(true))
  await dialog.getByRole('cell', { name: 'Research', exact: true }).scrollIntoViewIfNeeded()
  await dialog.screenshot({ path: testInfo.outputPath('user-create-mobile-dark.png') })
  await page.setViewportSize({ width: 1440, height: 1000 })
  await page.evaluate(() => window.testApp.dark(false))
  await dialog.getByRole('button', { name: 'Create', exact: true }).click()
  await expect(page.getByText('Creation refused. Try again.')).toBeVisible()
  await expect(editorDefault).toBeChecked()
  await expect(dialog.getByRole('cell', { name: 'Research', exact: true })).toBeVisible()
  await dialog.getByRole('button', { name: 'Create', exact: true }).click()
  await expect(dialog).toHaveCount(0)
  await expect(page.getByText('Reader', { exact: true })).toBeVisible()
  await expect(page.getByText('Editor', { exact: true })).toBeVisible()
  await expect(page.getByText('Research', { exact: true })).toBeVisible()
  await openTeams()
  await expect(teamRow('Research').getByText(user.email, { exact: true })).toBeVisible()
  await expect(teamRow('Design').getByText(user.email, { exact: true })).toBeVisible()
  await openUsers()

  const reopen = async () => {
    const userRow = page.getByRole('row').filter({ has: page.getByRole('cell', { name: user.email, exact: true }) })
    await userRow.getByRole('button', { name: 'Edit', exact: true }).click()
    await expect(dialog.getByLabel('Email', { exact: true })).toHaveValue(user.email)
  }
  await reopen()
  await expect(editorDefault).toBeChecked()
  await expect(dialog.getByRole('checkbox', { name: 'Team lead for Design' })).toBeChecked()
  await expect(dialog.getByLabel('LLM profile', { exact: true })).toBeEnabled()
  await dialog.screenshot({ animations: 'disabled', path: testInfo.outputPath('user-edit-light.png') })
  const readerDefault = dialog.getByRole('radio', { name: 'Set Reader (synthetic-reader) as default' })
  await readerDefault.click()
  await expect(readerDefault).toBeChecked()
  await expect(editorDefault).not.toBeChecked()
  await dialog.getByRole('button', { name: 'Remove from team Research' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'OK', exact: true }).click()
  await expect(dialog.getByRole('cell', { name: 'Research', exact: true })).toHaveCount(0)
  await addOption('Support', 'Add team')
  await dialog.getByRole('checkbox', { name: 'Team lead for Support' }).click()
  await expect(dialog.getByRole('checkbox', { name: 'Team lead for Support' })).toBeChecked()
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click()
  await expect(dialog).toHaveCount(0)
  await expect(page.getByText('Support', { exact: true })).toBeVisible()
  await expect(page.getByText('Research', { exact: true })).toHaveCount(0)
  const readsAfterMutations = teamCatalogueReads
  await openTeams()
  await expect(teamRow('Support').getByText(user.email, { exact: true })).toBeVisible()
  await expect(teamRow('Research').getByText(user.email, { exact: true })).toHaveCount(0)
  await openUsers()
  await reopen()
  await expect(readerDefault).toBeChecked()
  await expect(dialog.getByRole('cell', { name: 'Support', exact: true })).toBeVisible()
  await expect(dialog.getByRole('checkbox', { name: 'Team lead for Support' })).toBeChecked()
  await expect(dialog.getByRole('cell', { name: 'Research', exact: true })).toHaveCount(0)
  expect(teamCatalogueReads).toBe(readsAfterMutations)
})

test('retries invitation delivery from the pending account after creation', async ({ page }) => {
  const user = {
    id: 23, email: 'invited@example.invalid', is_active: false, invitation_pending: true,
    created_at: '2026-01-01T00:00:00Z',
  }
  let created = false
  await jsonRoute(page, '**/api/authorize/role-options', [])
  await stubUserModels(page, user.id)
  await page.route('**/api/auth/users?*', route => route.fulfill({
    headers: { 'x-total-count': created ? '1' : '0' },
    json: created ? [user] : [],
  }))
  await page.route('**/api/auth/users', route => {
    const draft = route.request().postDataJSON()
    expect(draft).toMatchObject({ email: user.email, invite: true })
    expect(draft).not.toHaveProperty('password')
    created = true
    return route.fulfill({ status: 201, json: { ...user, invitation_sent: false } })
  })
  await page.route('**/api/auth/users/23/invitation', route => route.fulfill({ status: 204 }))
  await mount(page, 'core/user/pages/users.vue', {
    route: '/users', shell: true, privileges: ['READ_USER', 'CREATE_USER', 'UPDATE_USER'],
  })
  await page.getByRole('button', { name: 'New User', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByLabel('Email', { exact: true }).fill(user.email)
  await dialog.getByRole('switch', { name: 'Send an invitation by email' }).press('Space')
  await dialog.getByRole('button', { name: 'Create', exact: true }).click()
  await expect(page.getByText(/Account created\. Email delivery failed/)).toBeVisible()
  const resend = dialog.getByRole('button', { name: 'Resend invitation' })
  await expect(resend).toBeEnabled()
  await resend.click()
  await expect(page.getByText('Invitation sent.', { exact: true })).toBeVisible()
})

test('a guest can complete account activation after a temporary error', async ({ page }, testInfo) => {
  const token = 'a'.repeat(43)
  const password = 'Copper roofs above the valley'
  let attempts = 0
  await page.setViewportSize({ width: 390, height: 844 })
  await page.route('**/api/auth/invitations/accept', route => {
    expect(route.request().postDataJSON()).toEqual({ token, password, password_confirmation: password })
    if (++attempts === 1) return route.fulfill({ status: 503, json: { detail: 'Temporary error. Try again.' } })
    return route.fulfill({ status: 204 })
  })
  await mount(page, 'core/user/pages/invitation.vue', {
    route: `/user/invitation#${token}`, authenticated: false, dark: true,
  })
  const passwordInput = page.getByLabel('New password', { exact: true })
  const confirmInput = page.getByLabel('Confirm password', { exact: true })
  await passwordInput.fill(password)
  await confirmInput.fill(password)
  await confirmInput.press('Enter')
  await expect(page.getByRole('alert')).toContainText('Temporary error. Try again.')
  await expect(passwordInput).toHaveValue(password)
  await page.screenshot({ path: testInfo.outputPath('invitation-mobile-dark.png') })
  await confirmInput.press('Enter')
  await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.fullPath)).toBe('/user/login')
})
