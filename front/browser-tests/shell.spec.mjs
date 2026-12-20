import { test, expect, mount, jsonRoute, setPageHidden, setPrivileges } from './fixtures.mjs'

for (const state of ['visible', 'hidden', 'offline', 'save-data']) {
  test(`idle downloads respect the current browser state before loading another page (${state})`, async ({ page }) => {
    await page.addInitScript(() => {
      window.idleWork = []
      window.requestIdleCallback = callback => window.idleWork.push(callback)
      window.cancelIdleCallback = id => { window.idleWork[id - 1] = null }
    })
    await mount(page, 'core/util/components/FolderIcon.vue', {
      shell: true, route: '/about', privileges: ['CHAT_ACCESS', 'DOCUMENT_ACCESS'],
    })
    await page.evaluate(() => {
      window.downloads = []
      for (const path of ['/chat', '/documents']) {
        window.testApp.router.addRoute({ path, component: async () => {
          window.downloads.push(path)
          return { render: () => path }
        } })
      }
      window.idleWork.shift()()
    })
    await page.waitForFunction(() => window.idleWork.length > 0)
    expect(await page.evaluate(() => window.downloads)).toEqual(['/chat'])
    if (state === 'hidden') await setPageHidden(page, true)
    if (state === 'offline') await page.context().setOffline(true)
    if (state === 'save-data') await page.evaluate(() => {
      Object.defineProperty(navigator, 'connection', { configurable: true, value: { saveData: true } })
    })
    await page.evaluate(() => window.idleWork.shift()())
    expect(await page.evaluate(() => window.downloads)).toEqual(state === 'visible' ? ['/chat', '/documents'] : ['/chat'])
    if (state === 'offline') await page.context().setOffline(false)
    if (state === 'hidden') await setPageHidden(page, false)
    await page.getByRole('link', { name: 'Documents', exact: true }).click()
    await expect(page.locator('#app')).toContainText('/documents')
    expect(await page.evaluate(() => window.downloads)).toEqual(['/chat', '/documents'])
  })
}

test('home cards and links follow granted privileges, including revocation', async ({ page }) => {
  await mount(page, 'app/index/components/HomeActionCenter.vue')
  await expect(page.locator('.attention-card')).toHaveCount(0)
  await expect(page.locator('.quick-card')).toHaveCount(0)
  await expect(page.locator('.home-metrics')).toHaveCount(0)
  await jsonRoute(page, '**/api/chat/rooms*', { items: [], total: 0, page: 1, page_size: 50 })
  await setPrivileges(page, ['CHAT_ACCESS'])
  await expect(page.locator('.attention-card')).toBeVisible()
  await expect(page.locator('.quick-card a[href="/chat"]')).toBeVisible()
  await expect(page.locator('.quick-card a[href="/agent"]')).toHaveCount(0)
  // Retain another quick action so removing the card's own v-if is observable.
  await setPrivileges(page, ['AGENT_ACCESS'])
  await expect(page.locator('.attention-card')).toHaveCount(0)
  await expect(page.locator('.quick-card a[href="/agent"]')).toBeVisible()
})

for (const width of [390, 1440]) {
  for (const registrationOpen of [true, false]) {
    test(`public home opens ${registrationOpen ? 'registration' : 'login'} with the keyboard at ${width}px`, async ({ page }) => {
      await jsonRoute(page, '**/api/auth/registration-status', { registration_open: registrationOpen, initial_admin_required: registrationOpen })
      await page.setViewportSize({ width, height: 950 })
      await mount(page, 'app/index/components/HomePublic.vue', { authenticated: false })
      const destination = registrationOpen ? '/user/register' : '/user/login'
      const login = page.locator(`a[href="${destination}"]`)
      await expect(login).toBeVisible()
      await login.press('Enter')
      await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.path)).toBe(destination)
      await page.evaluate(() => window.testApp.dark(true))
      await expect(login).toBeVisible()
    })
  }
}

for (const registrationOpen of [true, false]) {
  test(`guest menu opens ${registrationOpen ? 'registration' : 'login'}`, async ({ page }) => {
    await jsonRoute(page, '**/api/auth/registration-status', { registration_open: registrationOpen, initial_admin_required: registrationOpen })
    await mount(page, 'core/user/components/UserMenu.vue', { authenticated: false })
    const destination = registrationOpen ? '/user/register' : '/user/login'
    const login = page.locator(`a[href="${destination}"]`)
    await expect(login).toBeVisible()
    await login.click()
    await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.path)).toBe(destination)
  })
}

test('the menu skips registration checks while restoring a profile and recovers when identity fails', async ({ page }) => {
  let probes = 0
  await page.route('**/api/auth/registration-status', route => {
    probes++
    return route.fulfill({ json: { registration_open: false, initial_admin_required: false } })
  })
  await mount(page, 'core/user/components/UserMenu.vue')
  for (const available of [true, false]) {
    let resume
    const pending = new Promise(resolve => { resume = resolve })
    await page.route('**/api/auth/me', async route => {
      await pending
      await route.fulfill(available
        ? { json: { id: 1, display_name: 'Restored user', language: 'en' } }
        : { status: 503, json: { detail: 'Temporary interruption' } })
    }, { times: 1 })
    await page.evaluate(() => {
      const { auth } = window.testApp
      auth.user = null
      window.identityReady = auth.fetchCurrentUser()
    })
    try {
      await expect(page.locator('.user-menu-container')).toBeVisible()
      expect(probes).toBe(0)
    } finally { resume() }
    await page.evaluate(() => window.identityReady)
    if (available) {
      await expect(page.getByText('Restored user')).toBeVisible()
      expect(probes).toBe(0)
    } else {
      await expect(page.locator('a[href="/user/login"]')).toBeVisible()
      expect(probes).toBe(1)
    }
  }
})

test('login rechecks when another visitor has created the first account', async ({ page }) => {
  await jsonRoute(page, '**/api/auth/registration-status', { registration_open: true, initial_admin_required: true })
  await mount(page, 'app/index/components/HomePublic.vue', { authenticated: false })
  const login = page.locator('a[href="/user/register"]')
  await expect(login).toBeVisible()
  await jsonRoute(page, '**/api/auth/registration-status', { registration_open: false, initial_admin_required: false })
  await login.click()
  await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.path)).toBe('/user/login')
})

test('login still opens login for existing users when ordinary signup is enabled', async ({ page }) => {
  await jsonRoute(page, '**/api/auth/registration-status', { registration_open: true, initial_admin_required: false })
  await mount(page, 'app/index/components/HomePublic.vue', { authenticated: false })
  await page.locator('a[href="/user/login"]').click()
  await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.path)).toBe('/user/login')
})

test('a failed account check remains retryable without guessing a destination', async ({ page }) => {
  await page.route('**/api/auth/registration-status', route => route.fulfill({ status: 503, json: { detail: 'Unavailable' } }))
  await mount(page, 'app/index/components/HomePublic.vue', { authenticated: false })
  await expect(page.getByText('Unable to check whether registration is open. Please try again.')).toBeVisible()
  expect(await page.evaluate(() => window.testApp.router.currentRoute.value.path)).toBe('/')
  await jsonRoute(page, '**/api/auth/registration-status', { registration_open: true, initial_admin_required: true })
  await page.locator('.public-actions__primary').click()
  await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.path)).toBe('/user/register')
})
