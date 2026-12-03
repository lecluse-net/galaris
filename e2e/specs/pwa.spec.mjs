import { readFile, writeFile } from 'node:fs/promises'
import { createHash } from 'node:crypto'
import { test, expect } from '@playwright/test'
import { nativePwaFixture } from '../native-chat/pwa-fixture.mjs'

test.use({ serviceWorkers: 'allow' })

const manifestEntry = /\{"revision":(null|"[^"]+"),"url":"([^"]+)"\}/g
const revisionOf = content => createHash('md5').update(content).digest('hex')

function trackPrecache(browserContext, paths) {
  const pending = []
  const finished = request => {
    const path = new URL(request.url()).pathname
    if (request.serviceWorker() && paths.has(path)) {
      pending.push(request.sizes().then(sizes => ({ path, bytes: sizes.responseBodySize })))
    }
  }
  browserContext.on('requestfinished', finished)
  return async () => {
    browserContext.off('requestfinished', finished)
    const rows = await Promise.all(pending)
    return { requests: rows.length, bytes: rows.reduce((total, row) => total + row.bytes, 0), paths: rows.map(row => row.path).sort() }
  }
}

async function pwaFixture(page, request) {
  if (process.env.NATIVE_CHAT_PROFILE === 'pwa') return nativePwaFixture(page, request)
  const fixture = await (await request.post('/api/__test/seed')).json()
  return {
    email: fixture.email,
    password: fixture.password,
    room: fixture.rooms[0],
    answer: 'Réponse progressive terminée.',
    async submit(composer) {
      await composer.fill('Conversation conservée pendant la mise à jour PWA')
      await composer.press('Enter')
      await expect(page.locator('.message-timeline')).toContainText('Réponse progressive', { timeout: 40_000 })
      await request.post(`/api/__test/release/${fixture.rooms[0]}`)
    },
  }
}

test('a deployed update automatically replaces the cached shell while preserving the authenticated conversation', async ({ page, request, browserName }, testInfo) => {
  test.setTimeout(120_000)
  const directory = '/pwa-site' // Unique Compose volume, never the source or live deployment.
  const originalHtml = await readFile(`${directory}/index.html`, 'utf8')
  const originalWorker = await readFile(`${directory}/sw.js`, 'utf8')
  const changedAsset = 'provider-logos/groq.svg'
  const originalAsset = await readFile(`${directory}/${changedAsset}`, 'utf8')
  const revisions = new Map([...originalWorker.matchAll(manifestEntry)].map(([, revision, url]) => [url, JSON.parse(revision)]))
  expect(revisions.get('index.html')).toBe(revisionOf(originalHtml))
  expect(revisions.get(changedAsset)).toBe(revisionOf(originalAsset))
  const paths = new Set([...revisions.keys()].map(url => new URL(url, 'http://localhost:8484/').pathname))
  for (const path of ['/sw.js', '/registerSW.js', '/index.html']) {
    const response = await request.get(path)
    expect(response.status()).toBe(200)
    expect(response.headers()['cache-control']).toBe('no-cache, no-store, must-revalidate')
  }
  async function deploy(version, legacy = false) {
    const html = originalHtml.replace('</head>', `<meta name="e2e-build" content="${version}"></head>`)
    const asset = `${originalAsset}\n<!-- e2e-build:${version} -->\n`
    const worker = originalWorker.replace(manifestEntry, (entry, previous, url) => {
      const next = url === 'index.html' ? revisionOf(html) : url === changedAsset ? revisionOf(asset) : JSON.parse(previous)
      if (!legacy && url !== 'index.html' && url !== changedAsset) return entry
      return JSON.stringify({ revision: legacy ? `legacy-${version}-${next ?? ''}` : next, url })
    })
    await writeFile(`${directory}/index.html`, html)
    await writeFile(`${directory}/${changedAsset}`, asset)
    await writeFile(`${directory}/sw.js`, worker)
  }
  let fixture
  try {
    // Capture the app's periodic update timer before any page code runs.
    // Installing after navigation leaves existing native timers outside the clock.
    await page.clock.install()
    await deploy('A')
    fixture = await pwaFixture(page, request)
    const initialRefresh = page.waitForResponse(r => r.url().endsWith('/api/auth/refresh'))
    await page.goto('/user/login')
    await initialRefresh
    await expect.poll(() => page.evaluate(() => !!navigator.serviceWorker.controller)).toBe(true)
    expect(await page.evaluate(() => new URL(navigator.serviceWorker.controller.scriptURL).pathname)).toBe('/sw.js')
    await page.locator('input[type=email]').fill(fixture.email)
    await page.locator('input[type=password]').fill(fixture.password)
    await page.locator('button[type=submit]').click()
    await expect(page.locator('input[type=password]')).toHaveCount(0)
    await page.goto(`/chat?room=${fixture.room}`)
    await expect(page.locator('meta[name="e2e-build"]')).toHaveAttribute('content', 'A')
    const composer = page.locator('.composer-fields textarea')
    await expect(composer).toBeVisible()
    const durableId = await fixture.submit(composer)
    const reply = page.locator('.message-row').filter({ hasText: fixture.answer })
    await expect(reply).toHaveAttribute('data-message-id', /.+/)
    const messageId = await reply.getAttribute('data-message-id')
    if (durableId) expect(messageId).toBe(durableId)
    const otherTab = await page.context().newPage()
    await otherTab.goto(`/chat?room=${fixture.room}`)
    await expect(otherTab.locator('meta[name="e2e-build"]')).toHaveAttribute('content', 'A')
    await expect(otherTab.locator('.composer-fields textarea')).toBeVisible()
    await page.bringToFront()
    await expect.poll(() => page.evaluate(() => document.visibilityState)).toBe('visible')
    const cacheKeys = () => page.evaluate(async () => {
      const names = (await caches.keys()).filter(name => name.startsWith('workbox-precache-'))
      const keys = await Promise.all(names.map(async name => (await (await caches.open(name)).keys()).map(request => request.url)))
      return keys.flat()
    })
    const previousKeys = await cacheKeys()
    expect(previousKeys.length).toBeGreaterThan(0)
    const localePaths = ['fr', 'zh'].map(locale => {
      const cached = previousKeys.find(url => new URL(url).pathname.match(new RegExp(`/locale-${locale}-[^/]+\\.json$`)))
      expect(cached, `precache includes the ${locale} catalog`).toBeTruthy()
      return new URL(cached).pathname
    })
    // Offline clients keep their working shell and session until connectivity returns.
    await page.context().setOffline(true)
    expect(await page.evaluate(async paths => Promise.all(paths.map(async path => {
      const response = await fetch(path)
      return response.ok && typeof (await response.json()).common === 'object'
    })), localePaths)).toEqual([true, true])
    await page.clock.fastForward(60_001)
    await expect(page.locator('meta[name="e2e-build"]')).toHaveAttribute('content', 'A')
    await page.context().setOffline(false)
    // A failed deployment must not destroy the usable cache either.
    // Chromium exposes worker network events; await the actual failed build so
    // replacing it immediately cannot accidentally skip this recovery step.
    const rejectedWorker = browserName === 'chromium' ? page.context().waitForEvent('response', {
      predicate: async response => new URL(response.url()).pathname === '/sw.js'
        && response.ok() && await response.text() === 'this is not valid JavaScript',
    }) : null
    await writeFile(`${directory}/sw.js`, 'this is not valid JavaScript')
    await page.clock.fastForward(60_001)
    await rejectedWorker
    await expect(page.locator('meta[name="e2e-build"]')).toHaveAttribute('content', 'A')
    const refreshes = []
    // Either tab can renew the shared session; the other reuses its token under
    // the session lock. Observe both before deploying, since either may update first.
    page.context().on('response', response => { if (response.url().endsWith('/api/auth/refresh')) refreshes.push(response.status()) })
    const endIncremental = browserName === 'chromium' ? trackPrecache(page.context(), paths) : null
    await deploy('B')
    // Registration and worker installation run outside the simulated page clock.
    // Trigger the next periodic check, then let those browser jobs settle.
    // Never invoke update() or reload() from the test: the app must recover itself.
    await page.clock.fastForward(60_001)
    // Locators survive the automatic reload; evaluating the old document can
    // lose its execution context precisely when the worker replaces the shell.
    await expect(page.locator('meta[name="e2e-build"]')).toHaveAttribute('content', 'B')
    await expect.poll(() => refreshes).toContain(200)
    await expect(reply).toHaveCount(1)
    await expect(reply).toHaveAttribute('data-message-id', messageId)
    await expect(composer).toBeVisible()
    await expect(otherTab.locator('meta[name="e2e-build"]')).toHaveAttribute('content', 'B')
    await expect(otherTab.locator('.composer-fields textarea')).toBeVisible()
    const currentKeys = await cacheKeys()
    const changedPaths = ['/index.html', `/${changedAsset}`].sort()
    const keyPaths = keys => keys.map(key => new URL(key).pathname).sort()
    expect(keyPaths(previousKeys.filter(key => !currentKeys.includes(key)))).toEqual(changedPaths)
    expect(keyPaths(currentKeys.filter(key => !previousKeys.includes(key)))).toEqual(changedPaths)
    const incremental = await endIncremental?.()
    if (incremental) expect(incremental.paths).toEqual(changedPaths)
    await page.context().setOffline(true)
    expect(await page.evaluate(async path => (await (await fetch(path)).text()).includes('e2e-build:B'), `/${changedAsset}`)).toBe(true)
    await page.context().setOffline(false)
    await otherTab.close()
    const reopened = await page.context().newPage()
    await reopened.goto(`/chat?room=${fixture.room}`)
    await expect(reopened.locator('meta[name="e2e-build"]')).toHaveAttribute('content', 'B')
    await expect(reopened.locator('.composer-fields textarea')).toBeVisible()
    await reopened.close()

    if (incremental) {
      // Reproduce the old policy on the same installed browser, with the same
      // two edited files and the same built bundle. Only the revisions differ.
      await page.bringToFront()
      await expect.poll(() => page.evaluate(() => document.visibilityState)).toBe('visible')
      const endLegacy = trackPrecache(page.context(), paths)
      await deploy('A', true)
      // Measure installation traffic. The automatic activation and reload
      // contract is exercised above with the production revision policy.
      await page.evaluate(async () => {
        const registration = await navigator.serviceWorker.getRegistration()
        await registration.update()
      })
      await expect.poll(async () => {
        const keys = await cacheKeys().catch(error => {
          // A worker that finishes installation may reload the document during this read.
          if (error.message.includes('Execution context was destroyed')) return []
          throw error
        })
        return keyPaths(keys.filter(key => new URL(key).searchParams.get('__WB_REVISION__')?.startsWith('legacy-A-')))
      }).toEqual([...paths].sort())
      const legacy = await endLegacy()
      expect(legacy.paths).toEqual([...paths].sort())
      expect(incremental.bytes).toBeGreaterThan(0)
      expect(incremental.bytes).toBeLessThan(legacy.bytes)
      const comparison = {
        legacy: { requests: legacy.requests, bytes: legacy.bytes },
        incremental: { requests: incremental.requests, bytes: incremental.bytes },
      }
      console.log('PWA precache update', JSON.stringify(comparison))
      await testInfo.attach('pwa-precache-transfer', { body: JSON.stringify(comparison, null, 2), contentType: 'application/json' })
    }
    await fixture.verify?.()
  } catch (error) {
    const states = await Promise.all(page.context().pages().map(tab => tab.evaluate(async () => {
      const registration = await navigator.serviceWorker.getRegistration()
      const shells = []
      for (const name of await caches.keys()) {
        const cache = await caches.open(name)
        for (const key of await cache.keys()) {
          if (new URL(key.url).pathname !== '/index.html') continue
          const text = await (await cache.match(key))?.text()
          shells.push({ key: key.url, version: text?.match(/name="e2e-build" content="([^"]+)"/)?.[1] })
        }
      }
      return {
        url: location.href,
        version: document.querySelector('meta[name="e2e-build"]')?.getAttribute('content'),
        visibility: document.visibilityState,
        active: registration?.active?.state,
        installing: registration?.installing?.state,
        waiting: registration?.waiting?.state,
        shells,
      }
    }).catch(diagnostic => ({ error: diagnostic.message }))))
    await testInfo.attach('pwa-state', {
      body: JSON.stringify(states, null, 2), contentType: 'application/json',
    })
    throw error
  } finally {
    await fixture?.close?.()
    await writeFile(`${directory}/index.html`, originalHtml)
    await writeFile(`${directory}/${changedAsset}`, originalAsset)
    await writeFile(`${directory}/sw.js`, originalWorker)
  }
})
