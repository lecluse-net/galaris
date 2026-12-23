import { test, expect, mount, jsonRoute } from './fixtures.mjs'

for (const [browserLocale, language, loginLabel] of [
  ['en-US', 'en', 'Log in'],
  ['fr-FR', 'fr', 'Se connecter'],
  ['fr-CA', 'fr', 'Se connecter'],
  ['zh-CN', 'zh', '登录'],
  ['de-DE', 'en', 'Log in'],
]) {
  test.describe(`browser language ${browserLocale}`, () => {
    test.use({ locale: browserLocale })

    test('login follows the browser with English fallback and preserves explicit profile choices', async ({ page }) => {
      await jsonRoute(page, '**/api/auth/registration-status', { registration_open: false })
      await jsonRoute(page, '**/api/authorize/my-privileges', [])
      for (let visit = 0; visit < 2; visit++) {
        await page.goto('/test-support/browser/index.html')
        await page.waitForFunction(() => window.testApp?.mount)
        await expect(page.locator('html')).toHaveAttribute('lang', new RegExp(`^${language}(?:-|$)`))
        await page.evaluate(async () => {
          const { getLocale } = await import('/core/i18n/index.ts')
          await window.testApp.mount({ component: 'core/user/pages/login.vue', authenticated: false, locale: getLocale() })
        })
        await expect(page.getByRole('button', { name: loginLabel, exact: true })).toBeVisible()
      }

      await page.evaluate(async () => {
        const { applyUserLocale } = await import('/core/i18n/index.ts')
        applyUserLocale('fr')
      })
      await expect(page.getByRole('button', { name: 'Se connecter', exact: true })).toBeVisible()
      for (const preference of [null, 'unsupported']) {
        await page.evaluate(async preferred => {
          const { applyUserLocale } = await import('/core/i18n/index.ts')
          applyUserLocale(preferred)
        }, preference)
        await expect(page.locator('html')).toHaveAttribute('lang', new RegExp(`^${language}(?:-|$)`))
        await expect(page.getByRole('button', { name: loginLabel, exact: true })).toBeVisible()
      }
    })
  })
}

test('status badges expose the current state even without an icon', async ({ page }) => {
  await mount(page, 'core/util/components/StatusBadge.vue', { props: { label: 'Running', tone: 'active', icon: 'play_arrow' } })
  const badge = page.locator('.q-badge')
  await expect(badge).toContainText('Running')
  await page.evaluate(() => window.testApp.setProps({ tone: 'success', label: 'Completed', icon: undefined }))
  await expect(badge).toContainText('Completed')
  await expect(badge).not.toContainText('Running')
  await expect(badge.locator('.q-icon')).toHaveCount(0)
})

test('login rejects an invalid email before making an authentication request', async ({ page }) => {
  await jsonRoute(page, '**/api/auth/registration-status', { registration_open: false })
  await mount(page, 'core/user/pages/login.vue', { authenticated: false })
  await page.evaluate(() => window.testApp.dark(true))
  await expect(page.locator('.auth-card__title')).toBeVisible()
  await page.getByLabel('Email', { exact: true }).fill('invalid')
  await page.getByLabel('Password', { exact: true }).fill('example')
  await page.getByRole('button', { name: /sign in|log in/i }).click()
  await expect(page.locator('.q-field--error')).toHaveCount(1)
})

async function expectBrowserTheme(page, dark) {
  await expect(page.locator('html')).toHaveCSS('color-scheme', dark ? 'dark' : 'light')
  const background = await page.locator('body').evaluate(body => getComputedStyle(body).backgroundColor)
  await expect(page.locator('html')).toHaveCSS('background-color', background)
  const themeColor = page.locator('meta[name="theme-color"]')
  await expect(themeColor).toHaveCount(1)
  await expect(themeColor).toHaveAttribute('content', background)
}

test('user preferences persist each theme and save a selected profile language', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.emulateMedia({ colorScheme: 'light' })
  const updates = []
  await page.route('**/api/auth/me', async route => {
    expect(route.request().method()).toBe('PUT')
    updates.push(route.request().postDataJSON())
    await route.fulfill({ json: { id: 1, email: 'test@example.invalid', display_name: 'Test User', language: updates.at(-1).language } })
  })
  await mount(page, 'core/user/components/UserMenu.vue')
  await page.getByRole('button', { name: 'My account', exact: true }).click()
  const buttons = page.locator('.q-btn-toggle button')
  for (const [index, mode, dark] of [[2, 'dark', true], [1, 'light', false], [0, 'auto', false]]) {
    await buttons.nth(index).click()
    await expect.poll(() => page.evaluate(() => localStorage.getItem('theme_mode'))).toBe(mode)
    await expect(page.locator('body')).toHaveClass(dark ? /body--dark/ : /body--light/)
    await expectBrowserTheme(page, dark)
  }
  await page.emulateMedia({ colorScheme: 'dark' })
  await expectBrowserTheme(page, true)
  await page.emulateMedia({ colorScheme: 'light' })
  await expectBrowserTheme(page, false)
  await buttons.nth(2).click()
  await expectBrowserTheme(page, true)
  await mount(page, 'core/user/components/UserMenu.vue')
  await expectBrowserTheme(page, true)
  await page.emulateMedia({ colorScheme: 'dark' })
  await expectBrowserTheme(page, true)
  await page.emulateMedia({ colorScheme: 'light' })
  await expectBrowserTheme(page, true)
  for (const event of ['pageshow', 'visibilitychange']) {
    await page.evaluate(name => {
      document.querySelector('meta[name="theme-color"]').remove()
      const target = name === 'pageshow' ? window : document
      target.dispatchEvent(new Event(name))
    }, event)
    await expectBrowserTheme(page, true)
  }
  await page.getByRole('button', { name: 'My account', exact: true }).click()
  await page.locator('.q-item').filter({ hasText: 'Language' }).click()
  await expect(page.locator('.language-menu-list .q-item')).toHaveCount(3)
  await page.locator('.language-menu-list .q-item').filter({ hasText: 'Français' }).click()
  await expect.poll(() => updates).toEqual([{ language: 'fr' }])
  // The language item dismisses its menu; verify the translated preferences on reopening.
  await page.getByRole('button', { name: 'Mon compte', exact: true }).click()
  await expect(page.getByText('Langue', { exact: true })).toBeVisible()
  await expect.poll(() => page.evaluate(() => JSON.parse(localStorage.getItem('user'))?.language)).toBe('fr')
})

test('a failed language download preserves the interface and profile and can be retried', async ({ page }) => {
  let fail = true
  const updates = []
  await page.route('**/locale-fr*.json', route => fail ? route.abort('failed') : route.continue())
  await page.route('**/api/auth/me', route => {
    updates.push(route.request().postDataJSON())
    return route.fulfill({ json: { id: 1, language: updates.at(-1).language } })
  })
  await mount(page, 'core/user/components/UserMenu.vue')
  const selectFrench = async () => {
    await page.getByRole('button', { name: 'My account', exact: true }).click()
    await page.locator('.q-item').filter({ hasText: 'Language' }).click()
    await page.locator('.language-menu-list .q-item').filter({ hasText: 'Français' }).click()
  }
  await selectFrench()
  await expect(page.getByText('Error while updating', { exact: true })).toBeVisible()
  await expect(page.locator('html')).toHaveAttribute('lang', /^en(?:-|$)/)
  expect(updates).toEqual([])
  fail = false
  // Selecting again retries the actual module download, without reloading the page.
  await selectFrench()
  await expect(page.locator('html')).toHaveAttribute('lang', 'fr')
  await expect.poll(() => updates).toEqual([{ language: 'fr' }])
})

test('navigation translates tooltips, retains literal descriptions and follows links', async ({ page }) => {
  await mount(page, 'core/navigation/components/LeftMenuItems.vue', {
    props: { parentPath: '', depth: 0, tree: {
      translated: { label: 'nav.skills', description: 'nav.skills_desc', to: '/skill', icon: 'psychology' },
      literal: { label: 'Example', description: 'Literal description', to: '/example', icon: 'home' },
    } },
  })
  const translated = page.locator('a[href="/skill"]')
  await expect(translated).toHaveAttribute('title', /.+/)
  expect(await translated.getAttribute('title')).not.toBe('nav.skills_desc')
  await expect(page.locator('a[href="/example"]')).toHaveAttribute('title', 'Literal description')
  await expect(page.getByText('Literal description', { exact: true })).toHaveCount(0)
  await translated.click()
  await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.path)).toBe('/skill')
})

test('Markdown compact frontmatter renders metadata and keeps the body and tables', async ({ page }) => {
  await mount(page, 'core/util/components/Markdown.vue', { props: {
    compactFrontmatter: true,
    content: '---\nname: sample-skill\ndescription: An example\n---\n\n# Procedure\n\n| A | B |\n|---|---|\n| one | two |',
  } })
  await expect(page.locator('table.markdown-frontmatter')).toContainText('sample-skill')
  await expect(page.getByRole('heading', { name: 'Procedure' })).toBeVisible()
  await expect(page.locator('table').last()).toContainText('one')
  await page.evaluate(() => window.testApp.setProps({ content: '# No metadata' }))
  await expect(page.locator('table.markdown-frontmatter')).toHaveCount(0)
  await expect(page.getByRole('heading', { name: 'No metadata' })).toBeVisible()
})

test('streaming chat reuses date formatters across existing messages', async ({ page }, testInfo) => {
  await page.addInitScript(() => {
    window.chatDateFormatters = 0
    Intl.DateTimeFormat = new Proxy(Intl.DateTimeFormat, {
      construct(target, args) { window.chatDateFormatters++; return Reflect.construct(target, args) },
    })
  })
  await page.route('**/api/chat/rooms/performance-room/speech/status*', route => route.fulfill({ json: { available_agent_ids: [] } }))
  const messages = Array.from({ length: 100 }, (_, index) => ({
    id: `message-${index}`, external_id: `message-${index}`, text: `Synthetic message ${index}`, files: [],
    sender: { display_name: 'Test', is_ai: false }, created_at: '2026-01-01T12:00:00Z', is_mine: true,
  }))
  await mount(page, 'app/chat/components/MessageTimeline.vue', { props: {
    roomId: 'performance-room', messages, activity: [], liveRound: null, agentId: 7, agentName: 'Test', showAgentAvatars: false,
  } })
  await expect(page.locator('.message-meta time')).toHaveCount(100)
  const initialFormatters = await page.evaluate(() => window.chatDateFormatters)
  for (const text of ['First fragment', 'Second fragment', 'Final fragment']) {
    await page.evaluate(result => window.testApp.setProps({ liveRound: {
      room_id: 'performance-room', round_id: 'synthetic-round', topic_id: null, active: true, success: true,
      last_sequence: 1, ai_result: { prompt: '', system_prompt: '', result, messages: [{ type: 'text', content: result }], tools_used: [], cost: 0, execution_time: 0, success: true },
    } }), text)
    await expect(page.locator('.message-bubble--live')).toContainText(text)
  }
  const streamedFormatters = await page.evaluate(() => window.chatDateFormatters)
  const englishDate = await page.locator('.message-meta time').first().textContent()
  await page.evaluate(async () => { const { setLocale } = await import('/core/i18n/index.ts'); setLocale('fr') })
  await expect(page.locator('.message-meta time').first()).not.toHaveText(englishDate)
  await testInfo.attach('chat-date-format-cost', { body: JSON.stringify({ initialFormatters, streamedFormatters, messages: 100 }), contentType: 'application/json' })
  expect(initialFormatters).toBeLessThan(10)
  expect(streamedFormatters).toBeLessThan(10)
})

test('Chat hides CDN cards while keeping shared web pages', async ({ page }) => {
  const links = ['cdn.jsdelivr.net', 'unpkg.com', 'cdn2.example.invalid', 'docs.example.invalid']
  await jsonRoute(page, '**/api/chat/rooms/room/messages/message/previews', links.map(host => ({
    uri: `https://${host}/`, kind: 'web', title: host, metadata: {}, open_mode: 'external',
    external_url: `https://${host}/`, image_available: false,
  })))
  await mount(page, 'app/chat/components/MessageResourcePreviews.vue', {
    props: { roomId: 'room', messageId: 'message' },
  })
  await expect(page.getByText('docs.example.invalid', { exact: true })).toBeVisible()
  await expect(page.locator('.resource-preview-main')).toHaveCount(1)
})

test('Deep history retries a failed capture and keeps static HTML in its frame', async ({ page }, testInfo) => {
  const text = ['```html', '<h1>Static</h1>', '```', '', '```html', '<script>document.body.remove()</script>', '```'].join('\n')
  const messages = [{
    id: 'answer', external_id: 'answer', text, files: [], deep_submission_id: 'submission',
    sender: { display_name: 'Test', is_ai: true, agent_id: 7 }, created_at: '2026-01-01T12:00:00Z', is_mine: false,
  }]
  const bytes = await page.evaluate(() => {
    const canvas = document.createElement('canvas')
    canvas.width = 320
    canvas.height = 200
    const ctx = canvas.getContext('2d')
    ctx.fillStyle = '#e2eff7'
    ctx.fillRect(0, 0, 320, 200)
    ctx.fillStyle = '#227693'
    ctx.fillRect(120, 60, 80, 80)
    return canvas.toDataURL('image/webp').split(',')[1]
  })
  let requests = 0
  await jsonRoute(page, '**/api/chat/rooms/room/speech/status*', { available_agent_ids: [] })
  await page.route('**/api/chat/rooms/room/messages/answer/previews/html/1', route => {
    if (++requests === 1) return route.fulfill({ status: 503 })
    return route.fulfill({ contentType: 'image/webp', body: Buffer.from(bytes, 'base64') })
  })
  await mount(page, 'app/chat/components/MessageTimeline.vue', { locale: 'fr', props: {
    roomId: 'room', messages, activity: [], liveRound: null, agentId: 7, agentName: 'Test', showAgentAvatars: false,
  } })
  await expect(page.frameLocator('iframe').getByText('Static')).toBeVisible()
  await page.getByRole('article').filter({ hasText: 'index.html' }).hover()
  await page.getByRole('button', { name: 'Réessayer' }).click()
  const image = page.getByRole('img', { name: 'index.html' })
  await expect(image).toBeVisible()
  await expect.poll(() => image.evaluate(node => node.naturalWidth)).toBe(320)
  expect(requests).toBe(2)
  await page.screenshot({ path: testInfo.outputPath('html-history.png') })
})

test('Deep keeps JavaScript snippets folded and available without running them', async ({ page }) => {
  const content = 'Sample\n\n```javascript\ndocument.title = "unexpected execution"\n```'
  await mount(page, 'app/chat/components/SafeMessageContent.vue', { props: { content, foldJavascript: true, streaming: true } })
  const summary = page.locator('summary').filter({ hasText: 'JavaScript' })
  const source = page.locator('.source-code').getByText(/unexpected execution/).last()
  await expect(summary).toBeVisible()
  await expect(source).not.toBeVisible()
  await page.evaluate(() => window.testApp.setProps({ streaming: false }))
  await summary.click()
  await expect(source).toBeVisible()
  await expect(page).not.toHaveTitle('unexpected execution')
})

test('Deep renders local Three.js graphics only after completion and keeps external HTML attached', async ({ page }, testInfo) => {
  const source = '<div data-scene style="background:#def"><button type="button">Rotate</button><span data-status></span></div>\n'
    + '<script>const T = globalThis.THREE; const scene = new T.Scene(); const statusEl = document.querySelector("[data-status]");'
    + 'const renderer = new T.WebGLRenderer(); renderer.setSize(240,420); document.querySelector("[data-scene]").append(renderer.domElement);'
    + 'const camera = new T.PerspectiveCamera(45,240/420,0.1,10); camera.position.z = 4;'
    + 'scene.add(new T.Mesh(new T.BoxGeometry(), new T.MeshNormalMaterial())); scene.rotation.x = 0.4;'
    + 'renderer.render(scene,camera); statusEl.textContent = scene.type;'
    + 'function rotate() {scene.rotation.y++; renderer.render(scene,camera); statusEl.textContent = "Rotated"}'
    + 'document.querySelector("button").addEventListener("click", rotate)</script>'
  const content = 'Interactive illustration\n\n' + source
  await mount(page, 'app/chat/components/SafeMessageContent.vue', { props: { content, streaming: true } })
  await expect(page.locator('iframe')).toHaveCount(0)
  await page.evaluate(() => window.testApp.setProps({ streaming: false }))
  const viewer = page.frameLocator('iframe').frameLocator('iframe')
  await expect(viewer.getByText('Scene', { exact: true })).toBeVisible()
  await expect(viewer.locator('canvas')).toBeVisible()
  await expect.poll(() => viewer.locator('body').evaluate(() => document.documentElement.scrollHeight - innerHeight)).toBe(0)
  await viewer.getByRole('button', { name: 'Rotate' }).click()
  await expect(viewer.getByText('Rotated')).toBeVisible()
  const handle = page.getByRole('separator', { name: /Resize HTML preview/ })
  const height = () => page.locator('.html-frame').evaluate(frame => frame.offsetHeight)
  const initial = await height()
  await handle.scrollIntoViewIfNeeded()
  await handle.hover()
  const grip = await handle.boundingBox()
  await page.mouse.down()
  await page.mouse.move(grip.x + grip.width / 2, grip.y + grip.height / 2 + 60, { steps: 5 })
  await page.mouse.up()
  await expect.poll(height).toBeGreaterThan(initial + 50)
  const resized = await height()
  await handle.press('ArrowUp')
  await expect.poll(height).toBeLessThan(resized)
  await handle.dblclick()
  await expect.poll(height).toBe(initial)
  await expect(viewer.getByText('Rotated')).toBeVisible()
  expect(await viewer.locator('body').evaluate(() => window.origin)).toBe('null')
  await page.locator('.safe-message-content').screenshot({ path: testInfo.outputPath('chat-graphic.png') })
  const cdn = 'https://cdn.jsdelivr.net/npm/three@0.160.1/build/three.min.js'
  const requests = []
  await page.route('https://cdn.jsdelivr.net/**', route => {
    requests.push(route.request().url())
    return route.abort()
  })
  const original = '<script src="' + cdn + '"></script>\n' + source
  await page.evaluate(content => window.testApp.setProps({ content }), original)
  await expect(viewer.getByText('Scene', { exact: true })).toBeVisible()
  await expect(viewer.locator('script[src]')).toHaveCount(0)
  const pending = page.waitForEvent('download')
  await page.getByRole('button', { name: /Download index.html/ }).click()
  const download = await pending
  const chunks = []
  for await (const chunk of await download.createReadStream()) chunks.push(chunk)
  expect(Buffer.concat(chunks).toString('utf8')).toBe(original)
  await page.evaluate(content => window.testApp.setProps({ content }), original.replace('three@', 'other@'))
  await expect(page.locator('iframe')).toHaveCount(0)
  const moduleUrl = cdn.replace('three.min.js', 'three.module.js')
  const mapped = '<script type="importmap">' + JSON.stringify({ imports: { three: moduleUrl } }) + '</script>'
    + source.replace('<script>const T = globalThis.THREE;', '<script type="module">import * as T from "three";')
  await page.evaluate(content => window.testApp.setProps({ content }), mapped)
  await expect(viewer.getByText('Scene', { exact: true })).toBeVisible()
  await expect(viewer.locator('script[type="importmap"]')).toHaveCount(0)
  expect(requests).toEqual([])
  const remote = source.replace('const T', 'fetch("https://example.invalid/data"); const T')
  await page.evaluate(content => window.testApp.setProps({ content }), remote)
  await expect(page.locator('iframe')).toHaveCount(0)
  await expect(page.getByRole('button', { name: /Download index.html/ })).toBeVisible()
})

test('Deep renders a complete Three.js document with local geometry, font, lighting and bloom', async ({ page }, testInfo) => {
  const requests = []
  await page.route('https://cdn.jsdelivr.net/**', route => {
    requests.push(route.request().url())
    return route.abort()
  })
  const html = `<!doctype html><html lang="en"><head><meta charset="utf-8">
    <meta name="viewport" content="width=device-width"><title>Local graphics</title>
    <script type="importmap">{"imports":{
      "three":"https://cdn.jsdelivr.net/npm/three@0.170.0/build/three.module.js",
      "three/addons/":"https://cdn.jsdelivr.net/npm/three@0.170.0/examples/jsm/"
    }}</script></head><body><header><h1>Local graphics</h1></header><footer><p id="status">Loading</p></footer>
    <script type="module">
    import * as THREE from 'three';
    import { OrbitControls } from 'three/addons/controls/OrbitControls.js';
    import { RoundedBoxGeometry } from 'three/addons/geometries/RoundedBoxGeometry.js';
    import { TextGeometry } from 'three/addons/geometries/TextGeometry.js';
    import { FontLoader } from 'three/addons/loaders/FontLoader.js';
    import { RoomEnvironment } from 'three/addons/environments/RoomEnvironment.js';
    import { EffectComposer } from 'three/addons/postprocessing/EffectComposer.js';
    import { RenderPass } from 'three/addons/postprocessing/RenderPass.js';
    import { UnrealBloomPass } from 'three/addons/postprocessing/UnrealBloomPass.js';
    import { OutputPass } from 'three/addons/postprocessing/OutputPass.js';
    const renderer = new THREE.WebGLRenderer();
    renderer.setSize(300,200);
    document.body.append(renderer.domElement);
    const scene = new THREE.Scene();
    const camera = new THREE.PerspectiveCamera(45,1.5,0.1,10);
    camera.position.set(1,1,3);
    new OrbitControls(camera,renderer.domElement).update();
    const room = new RoomEnvironment();
    scene.environment = new THREE.PMREMGenerator(renderer).fromScene(room,0,0.1,100,{size:32}).texture;
    const box = new RoundedBoxGeometry(1,1,1,3,0.18);
    scene.add(new THREE.Mesh(box,new THREE.MeshStandardMaterial({color:0x168ac9})));
    const font = new FontLoader().parse({resolution:1000,boundingBox:{yMin:0,yMax:1000},underlineThickness:10,
      glyphs:{I:{ha:300,o:'m 0 0 l 0 900 l 200 900 l 200 0 l 0 0'}}});
    const label = new TextGeometry('I',{font,size:0.6,depth:0.05,bevelEnabled:false});
    const marker = new THREE.Mesh(label,new THREE.MeshBasicMaterial({color:0xffdd66}));
    marker.position.set(-1,-0.3,0);
    scene.add(marker);
    const composer = new EffectComposer(renderer);
    composer.addPass(new RenderPass(scene,camera));
    composer.addPass(new UnrealBloomPass(new THREE.Vector2(300,200),0.7,0.4,0.6));
    composer.addPass(new OutputPass());
    composer.render();
    document.getElementById('status').textContent = 'Rendered locally';
    </script></body></html>`
  const content = ['Here is `local.html`.', '', '```html', html, '```'].join('\n')
  await mount(page, 'app/chat/components/SafeMessageContent.vue', { props: { content } })
  const viewer = page.frameLocator('iframe').frameLocator('iframe')
  await expect(viewer.getByText('Rendered locally')).toBeVisible()
  await expect(viewer.locator('canvas')).toBeVisible()
  await viewer.locator('canvas').screenshot({ path: testInfo.outputPath('local-addons.png') })
  expect(requests).toEqual([])
  await page.evaluate(content => window.testApp.setProps({ content }), content.replace('<head>', '<head><meta http-equiv="refresh" content="1">'))
  await expect(page.locator('iframe')).toHaveCount(0)
})

test('Deep keeps long interactive fragments out of the reply during replay', async ({ page }) => {
  const prefix = 'Here is the animation.\n\n'
  const source = '<div><button>Start</button></div>\n<script>\n' + '/* frame */'.repeat(450)
    + '\n\nwindow.internalAnimation = true\n</script>\n\nAfter the animation.'
  const submission = { state: 'running', approvals: [], stop_requested: false }
  const events = [{ kind: 'text', sequence: 1, payload: { content: prefix + source } }]
  await mount(page, 'app/chat/components/DeepExecutionTrace.vue', { props: { submission, events, showResponse: true } })
  await expect(page.getByText('Here is the animation.')).toBeVisible()
  await expect(page.getByText('After the animation.')).toBeVisible()
  await expect(page.locator('.deep-response')).not.toContainText('internalAnimation')
  await expect(page.locator('.deep-response button:has-text("Start")')).toHaveCount(0)
  await page.evaluate(submission => window.testApp.setProps({ submission }), { ...submission, state: 'completed' })
  await expect(page.getByRole('button', { name: /Download index.html/ })).toBeVisible()
  expect(await page.evaluate(() => window.internalAnimation)).toBeUndefined()
})

test('Deep downloads the original HTML and displays its captured image without running scripts in chat', async ({ page, context }, testInfo) => {
  const html = '<!doctype html>\n<html><body><p>Étoile</p>\n'
    + '<script>document.body.textContent = "Executed"</script></body></html>'
  const content = ['Here is `demo.html`.', '', '```html', html, '```'].join('\n')
  const submission = { state: 'running', approvals: [], stop_requested: false }
  let requests = 0
  await page.route('**/api/chat/rooms/room/messages/answer/previews/html/0', route => {
    requests++
    return route.fulfill({ contentType: 'image/webp', body: Buffer.from('UklGRiIAAABXRUJQVlA4IBYAAAAwAQCdASoBAAEADsD+JaQAA3AAAAAA', 'base64') })
  })
  await page.setViewportSize({ width: 390, height: 844 })
  await mount(page, 'app/chat/components/DeepExecutionTrace.vue', { locale: 'fr', props: {
    roomId: 'room', submission, showResponse: true, controllable: true,
    events: [{ kind: 'text', sequence: 1, payload: { content } }],
  } })
  const open = page.getByRole('button', { name: 'Ouvrir dans un nouvel onglet' })
  await expect(page.locator('iframe')).toHaveCount(0)
  const save = page.getByRole('button', { name: 'Télécharger demo.html' })
  await expect(open).toHaveCount(0)
  await expect(save).toHaveCount(0)
  expect(requests).toBe(0)
  await page.evaluate(submission => window.testApp.setProps({ submission }), { ...submission, state: 'completed', response_message_id: 'answer' })
  await expect(save).toBeVisible()
  await expect(open).toBeEnabled()
  const image = page.getByRole('img', { name: 'demo.html' })
  await expect(image).toBeVisible()
  await expect.poll(() => image.evaluate(node => node.naturalWidth)).toBeGreaterThan(0)
  expect(requests).toBe(1)
  await expect(page.locator('iframe')).toHaveCount(0)
  await page.screenshot({ path: testInfo.outputPath('deep-html-mobile.png') })
  const opened = context.waitForEvent('page')
  await page.getByRole('article').filter({ hasText: 'demo.html' }).hover()
  await open.click()
  const tab = await opened
  const viewer = tab.frameLocator('iframe').frameLocator('iframe')
  await expect(viewer.getByText('Executed')).toBeVisible()
  expect(await tab.evaluate(() => window.opener === null)).toBe(true)
  expect(await viewer.locator('body').evaluate(() => window.origin)).toBe('null')
  await tab.close()
  await expect(page.locator('iframe')).toHaveCount(0)
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.screenshot({ path: testInfo.outputPath('deep-html-desktop.png') })
  await save.focus()
  const pending = page.waitForEvent('download')
  await save.press('Enter')
  const download = await pending
  expect(download.suggestedFilename()).toBe('demo.html')
  const chunks = []
  for await (const chunk of await download.createReadStream()) chunks.push(chunk)
  expect(Buffer.concat(chunks).toString('utf8')).toBe(html)
  await expect(page.locator('iframe')).toHaveCount(0)
})

test('chat text preserves Unicode, links and code during updates without fragmenting prose into character nodes', async ({ page }, testInfo) => {
  await mount(page, 'app/chat/components/SafeMessageContent.vue', { props: { content: 'Ready' } })
  await expect(page.getByText('Ready', { exact: true })).toBeVisible()
  await page.evaluate(() => {
    const original = document.createTextNode.bind(document)
    window.chatTextAllocations = 0
    document.createTextNode = text => { window.chatTextAllocations++; return original(text) }
  })
  const plain = 'Synthetic ordinary text. '.repeat(500)
  await page.evaluate(content => window.testApp.setProps({ content }), plain)
  await expect(page.locator('.safe-message-content p')).toHaveText(plain.trim())
  const plainAllocations = await page.evaluate(() => window.chatTextAllocations)
  await page.evaluate(() => { window.chatTextAllocations = 0 })
  const emojiText = `${plain}👩🏽‍💻🇫🇷1️⃣ ${plain}`
  await page.evaluate(content => window.testApp.setProps({ content }), `${emojiText}\n\n[Reference](https://example.invalid) and \`literal 😀\`.`)
  await expect(page.getByRole('link', { name: 'Reference', exact: true })).toHaveAttribute('href', 'https://example.invalid')
  await expect(page.locator('.safe-message-content p').first()).toHaveText(emojiText.trim())
  await expect(page.locator('.safe-message-content code')).toHaveText('literal 😀')
  await expect(page.locator('.chat-message-emoji')).toHaveText(['👩🏽‍💻', '🇫🇷', '1️⃣'])
  const mixedAllocations = await page.evaluate(() => window.chatTextAllocations)
  const textNodes = await page.locator('.safe-message-content').evaluate(element => {
    const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT)
    let count = 0
    while (walker.nextNode()) count++
    return count
  })
  await testInfo.attach('chat-text-cost', { body: JSON.stringify({ plainAllocations, mixedAllocations, textNodes }), contentType: 'application/json' })
  // Bound linear DOM growth, without prescribing an exact presentation tree.
  expect(plainAllocations).toBeLessThan(100)
  expect(mixedAllocations).toBeLessThan(100)
  expect(textNodes).toBeLessThan(100)
})

test('chat displays standalone SVG drawings during streaming and replay without executing markup', async ({ page }, testInfo) => {
  const start = '**Illustration**\n\n<svg xmlns="http://www.w3.org/2000/svg" width="320" height="160" viewBox="0 0 320 160">\n'
    + '<title>Blue dots</title><defs><pattern id="dots" patternUnits="userSpaceOnUse" width="20" height="20">'
    + '<circle cx="10" cy="10" r="6" fill="royalblue"/></pattern></defs>\n\n'
  const content = start + '<rect width="320" height="160" fill="url(#dots)"/></svg>\n\n**Done**'
  await mount(page, 'app/chat/components/SafeMessageContent.vue', { props: { content: start, streaming: true } })
  const root = page.locator('.safe-message-content')
  const drawing = root.getByRole('img', { name: 'Blue dots' })
  await expect(drawing).toHaveCount(0)
  await page.evaluate(content => window.testApp.setProps({ content }), content)
  await expect(drawing).toHaveJSProperty('naturalWidth', 320)
  await page.evaluate(() => window.testApp.setProps({ streaming: false }))
  await expect(root.locator('strong')).toHaveText(['Illustration', 'Done'])
  await expect(drawing).toBeVisible()
  await root.screenshot({ path: testInfo.outputPath('chat-svg.png') })
  await page.evaluate(() => window.testApp.setProps({
    content: '<svg onload="window.unsafeDrawing=true"><circle r="7"/></svg>\n<svg><use href="https://example.invalid/a.svg#shape"/></svg>',
  }))
  await expect(root.locator('img, svg')).toHaveCount(0)
  await expect(root).toContainText('unsafeDrawing')
  expect(await page.evaluate(() => window.unsafeDrawing)).toBeUndefined()
})

test('conversation plans preserve HTML structure alongside Markdown and filter active content', async ({ page }, testInfo) => {
  await mount(page, 'app/chat/components/SafeMessageContent.vue', { props: {
    content: '🛠️ Background plan\n\n🎯 What I understood\n'
      + '<h2>Prepare the catalogue</h2><p>Keep <strong>existing entries</strong> and <code>revision</code>.</p>'
      + '<ol><li>Read the source<ul><li>Check the <a href="https://example.invalid/source">reference</a>.</li></ul></li>'
      + '<li>Update the catalogue.</li></ol><p>Preserve all links.</p>\n\n'
      + '🧭 My approach\n\n**Verify each item.**\n\n1. Inventory\n2. Reconcile\n\n'
      + '<script>window.planScriptExecuted = true</script><img src="data:image/png;base64," onerror="window.planScriptExecuted = true">',
  } })
  const content = page.locator('.safe-message-content')
  await expect(content.getByRole('heading', { name: 'Prepare the catalogue', exact: true })).toBeVisible()
  await expect(content.locator('p').filter({ hasText: 'Keep existing entries and revision.' })).toBeVisible()
  await expect(content.locator('strong').filter({ hasText: 'existing entries' })).toBeVisible()
  await expect(content.locator('code')).toHaveText('revision')
  await expect(content.getByRole('listitem')).toHaveCount(5)
  await expect(content.getByRole('link', { name: 'reference' })).toHaveAttribute('href', 'https://example.invalid/source')
  await expect(content).not.toContainText('# Strong')
  await expect(content.locator('script, [onerror]')).toHaveCount(0)
  expect(await page.evaluate(() => window.planScriptExecuted)).toBeUndefined()
  await page.screenshot({ path: testInfo.outputPath('conversation-plan-desktop.png'), fullPage: true })
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(content.getByRole('link', { name: 'reference' })).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('conversation-plan-mobile.png'), fullPage: true })

  await page.evaluate(() => window.testApp.setProps({ content: '<execution_context>\nWork details\n</execution_context>\n\n<plan-shared-context>\nMission\n</plan-shared-context>\n\n```xml\n<p>Literal source</p>\n```' }))
  await expect(content.getByRole('heading', { name: 'Execution_context', exact: true })).toBeVisible()
  await expect(content.getByRole('heading', { name: 'Plan shared context', exact: true })).toBeVisible()
  await expect(content.getByRole('textbox')).toHaveValue('<p>Literal source</p>')
})
