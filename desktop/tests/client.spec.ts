import { test, expect, _electron as electron, type ElectronApplication, type Page } from '@playwright/test'
import { createServer, type Server } from 'node:http'
import { WebSocketServer } from 'ws'
import { execFileSync } from 'node:child_process'
import { mkdtemp, readFile, rename, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { createHash, randomUUID } from 'node:crypto'
import { parseMcpFile } from '../src/mcpDiscovery.ts'

let server: Server
let origin: string
let profile: string
let client: ElectronApplication | undefined
let pageErrors: string[] = []
let screen: { room: string; key: string; requests: string[]; results: Buffer[]; revoked?: boolean; stallInit?: boolean } | undefined
const desktopRoute = '/api/services/desktop-mcp'
let relay: {
  id: string; token: string; registrations: number; polls: number; stopped: boolean
  jobs: { request: string; session: string; message: unknown; completion_timeout_seconds?: number }[]
  dropReply?: string
  stallReply?: string
  replies: Map<string, unknown>
} | undefined

test.beforeAll(async () => {
  server = createServer((request, response) => {
    if (request.url === '/protected-mcp') {
      response.writeHead(401, { 'WWW-Authenticate': 'Bearer' }).end()
      return
    }
    if (screen && request.url?.startsWith('/api/chat/')) {
      const state = screen
      if (relay && !relay.stopped && request.url.startsWith('/api/chat/desktop-screen')) {
        response.writeHead(400).end()
        return
      }
      const key = request.headers['x-galaris-chat-desktop']
      const chunks: Buffer[] = []
      request.on('data', chunk => { chunks.push(chunk as Buffer) })
      request.on('end', () => {
        const route = '/api/chat/desktop-screen'
        if (request.url === route + '/poll?initialize=true' && typeof key === 'string'
          && request.headers.authorization === 'Bearer synthetic.test.token') {
          state.key = key
          if (state.stallInit) return
          response.writeHead(200, { 'Content-Type': 'application/json' }).end('null')
        } else if (state.stallInit && request.url === '/api/chat/rooms/' + state.room + '/messages') {
          response.writeHead(key === undefined ? 201 : 403).end()
        } else if (typeof key !== 'string' || key !== state.key) {
          response.writeHead(403).end()
        } else if (request.url === '/api/chat/rooms/' + state.room + '/messages') {
          state.requests.push(randomUUID())
          response.writeHead(201).end()
        } else if (request.url === route + '/poll' || request.url?.startsWith(route + '/poll?active=')) {
          const id = request.url.endsWith('/poll') ? state.requests.shift() : undefined
          const result = id ? { id, agent: 'Synthetic Agent', reason: 'Check the test screen.',
            expires_at: new Date(Date.now() + 40_000).toISOString() } : null
          setTimeout(() => response.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify(result)), 150)
        } else {
          if (request.url?.endsWith('/complete')) state.results.push(Buffer.concat(chunks))
          response.writeHead(204).end()
        }
      })
      return
    }
    if (relay && request.url?.startsWith(desktopRoute)) {
      const state = relay
      let text = ''
      request.setEncoding('utf8')
      request.on('data', chunk => { text += chunk })
      request.on('end', () => {
        response.setHeader('Content-Type', 'application/json')
        const token = request.headers['x-desktop-mcp-token']
        if (request.url === desktopRoute && request.headers.authorization === 'Bearer synthetic.test.token'
          && typeof token === 'string') {
          if (JSON.parse(text).label === 'vnc') return response.writeHead(400).end()
          state.id = JSON.parse(text).relay
          state.token = token
          state.registrations++
          response.end('{"service_id":42}')
        } else if (token === state.token && state.id && request.url?.startsWith(desktopRoute + '/' + state.id + '/')) {
          if (request.url.endsWith('/poll?offline=true')) {
            state.stopped = true
            response.end('null')
          } else if (request.url.endsWith('/poll') || request.url.includes('/poll?unconfirmed=')) {
            state.polls++
            const failed = new URL(request.url, origin).searchParams.get('unconfirmed')
            if (failed) state.replies.set(failed, 'unconfirmed')
            setTimeout(() => response.end(JSON.stringify(state.jobs.shift() ?? null)), 40)
          } else {
            const { request: id, response: reply } = JSON.parse(text)
            if (state.stallReply === id) return
            if (state.dropReply === id) {
              state.dropReply = undefined
              return response.destroy()
            }
            state.replies.set(id, reply)
            response.writeHead(204).end()
          }
        } else response.writeHead(403).end()
      })
      return
    }
    if (request.url === '/shell') {
      response.writeHead(200, { 'Content-Type': 'text/html' })
      response.end(`<!doctype html><title>Synthetic workspace</title><style>
        *{box-sizing:border-box}body{margin:0;font:16px Arial;background:white;color:#292c30}
        aside{position:fixed;top:0;bottom:0;left:0;width:260px;background:#f5f5f5;padding:16px}
        .page-container{padding-left:260px}.q-page{padding:20px;min-height:100vh}h1{margin:0 0 20px}
        .q-dialog:not([hidden]){position:fixed;inset:0;display:grid;place-items:center;z-index:6000}
        .q-dialog__backdrop{position:absolute;inset:0;background:rgba(0,0,0,.4)}
        .q-dialog section{position:relative;padding:20px;background:white;color:#292c30}
        .q-dialog__inner--maximized,.fullscreen-preview{position:fixed;inset:0;background:white;z-index:6000}
        .q-dialog__inner--maximized{z-index:6001}
        .fullscreen-preview{background:#202020;color:white;z-index:7000}
        .body--dark{background:#101010;color:#eee}.body--dark aside{background:#272727}
      </style><aside><strong>Synthetic navigation</strong><p><button onclick="document.querySelector('.page-container').style.paddingLeft='80px';document.querySelector('aside').style.width='80px'">Collapse menu</button></p></aside>
      <main class="page-container"><section class="q-page"><h1>Synthetic workspace</h1><label>Workspace draft<input></label>
      <button onclick="document.body.classList.toggle('body--dark')">Toggle theme</button>
      <button onclick="document.querySelector('.q-dialog').hidden=false">Open centered dialog</button>
      <button onclick="document.querySelector('.fullscreen-preview').hidden=false">Open full screen preview</button>
      <a href="/second">Leave shell</a></section></main>
      <div hidden class="q-dialog" role="dialog" aria-modal="true" aria-label="Synthetic centered dialog">
        <div class="q-dialog__backdrop" onclick="this.parentElement.hidden=true"></div>
        <section><button onclick="document.querySelector('.q-dialog__inner--maximized').hidden=false">Open nested dialog</button></section>
      </div>
      <div hidden class="q-dialog__inner--maximized" role="dialog" aria-label="Synthetic full screen dialog">
        <button onclick="this.parentElement.hidden=true">Close full screen dialog</button>
        <button onclick="document.querySelector('.fullscreen-preview').hidden=false">Preview from dialog</button>
      </div>
      <div hidden class="fullscreen-preview" role="dialog" aria-label="Synthetic full screen preview">
        <button onclick="this.parentElement.hidden=true">Close full screen preview</button>
      </div>`)
      return
    }
    if (request.url === '/calendar') {
      response.writeHead(200, { 'Content-Type': 'text/html' })
      response.end('<input type="file" data-calendar-import onchange="document.title=this.files[0].name">')
      return
    }
    if (request.url === '/download') {
      response.writeHead(200, { 'Content-Type': 'text/plain', 'Content-Disposition': 'attachment; filename="synthetic.txt"' })
      response.end('Synthetic desktop export')
      return
    }
    response.writeHead(200, { 'Content-Type': 'text/html' })
    response.end(`<!doctype html><title>${request.url === '/second' ? 'Synthetic second page' : 'Synthetic Galaris'}</title><h1>Synthetic Galaris server</h1>
      <button onclick="localStorage.setItem('draft','Synthetic draft'); document.cookie='session=synthetic; max-age=3600; path=/'; document.querySelector('p').textContent='Saved'">Save draft</button>
      <button onclick="navigator.clipboard.writeText('Synthetic clipboard').then(()=>document.querySelector('p').textContent='Copied').catch(error=>document.querySelector('p').textContent=error.name)">Copy text</button>
      <button onclick="navigator.mediaDevices.getUserMedia({audio:true}).then(stream=>{stream.getTracks().forEach(track=>track.stop());document.querySelector('p').textContent='Microphone ready'}).catch(error=>document.querySelector('p').textContent=error.name)">Test microphone</button>
      <label>Draft<textarea spellcheck="true"></textarea></label>
      <p></p><a href='/download'>Download</a><a href='/second' target='_blank' rel='noopener noreferrer'>Internal link</a><a href='https://example.test/help' target='_blank'>External link</a>
      <button onclick="const tab=window.open('about:blank'); tab.opener=null; tab.location.replace(window.URL.createObjectURL(new Blob(['<h1>Synthetic preview</h1>'],{type:'text/html'})))">Preview</button>`)
  })
  // Use the same synthetic HTTP origin. All VNC traffic must use the upgrade.
  const sockets = new WebSocketServer({ server, path: '/ws/desktop-vnc', maxPayload: 1024 * 1024 })
  sockets.on('connection', (ws, request) => {
    const state = relay
    if (!state || request.url !== '/ws/desktop-vnc' || request.headers.origin) return ws.close()
    ws.once('message', raw => {
      const hello = JSON.parse(raw.toString())
      if (hello.access !== 'synthetic.test.token' || hello.token?.length !== 43) return ws.close()
      state.registrations++
      state.id = hello.relay
      state.token = hello.token
      if (hello.control) {
        if (!screen || hello.control.room !== screen.room || hello.control.agent !== 42) {
          ws.send(JSON.stringify({ error: 403 }))
          return ws.close()
        }
        screen.key = hello.control.key
      }
      ws.send(JSON.stringify({ service_id: 42, owner: hello.control ? 'a'.repeat(64) : null }))
      let ready = false
      let watching = ''
      ws.on('message', raw => {
        const data = JSON.parse(raw.toString())
        if (data.ready) {
          ready = true
          state.polls++
        } else if (data.action === 'watch' && screen) {
          screen.key = watching = data.key
          ws.send(JSON.stringify({ watching }))
        } else if (data.action === 'forget') {
          watching = ''
        } else if (data.action === 'capture' && data.key === watching) {
          screen?.results.push(Buffer.from(data.jpeg, 'base64'))
        } else if (data.request) state.replies.set(data.request, data.response)
      })
      const tick = setInterval(() => {
        if (screen?.revoked) return ws.terminate()
        if (ws.readyState !== ws.OPEN) return
        if (watching && screen?.requests.length) {
          ws.send(JSON.stringify({ capture: screen.requests.shift(), key: watching }))
        }
        ws.send(JSON.stringify((ready && state.jobs.shift()) || { ping: true }))
      }, 50)
      ws.once('close', () => {
        clearInterval(tick)
        state.stopped = true
      })
    })
  })
  await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve))
  const address = server.address()
  if (!address || typeof address === 'string') throw new Error('Missing synthetic HTTP endpoint')
  origin = `http://127.0.0.1:${address.port}`
})
test.afterAll(async () => { await new Promise<void>(resolve => server.close(() => resolve())) })
test.beforeEach(async () => { profile = await mkdtemp(path.join(tmpdir(), 'galaris-desktop-browser-')); pageErrors = [] })
test.afterEach(async ({}, info) => {
  if (client && info.status !== info.expectedStatus) {
    for (const [index, page] of (await client.windows()).entries()) {
      console.log('Desktop failure URL:', page.url())
      await page.screenshot({ path: path.join('..', 'artifacts', 'desktop', `failure-${info.testId}-${index}.png`), timeout: 2000 }).catch(() => {})
      console.log(await page.locator('body').innerText().catch(() => 'No renderer body'))
    }
  }
  for (const page of client?.windows() ?? []) await page.evaluate(() => { window.onbeforeunload = null }).catch(() => {})
  await client?.close(); client = undefined
  relay = undefined
  screen = undefined
  await rm(profile, { recursive: true, force: true })
  expect(pageErrors).toEqual([])
})

async function launch(expectVisible = true, env: Record<string, string> = {}, files: string[] = []): Promise<Page> {
  client = await electron.launch({
    args: ['--no-sandbox', '--lang=en-US', '--use-fake-device-for-media-stream', '.', ...files],
    env: { ...process.env, ...env, LANG: 'en_US.UTF-8', GALARIS_DESKTOP_USER_DATA: profile, CODEX_HOME: profile }
  })
  const launcher = await client.firstWindow()
  for (const page of client.windows()) page.on('pageerror', error => pageErrors.push(error.message))
  client.on('window', page => page.on('pageerror', error => pageErrors.push(error.message)))
  if (expectVisible) await expect(launcher.getByRole('heading', { name: 'Galaris desktop' })).toBeVisible()
  return launcher
}
async function openServer(launcher: Page, address = origin): Promise<Page> {
  if (!client) throw new Error('Client not running')
  await launcher.getByRole('textbox', { name: 'Server address' }).fill(address)
  const window = client.waitForEvent('window', page => page.url().startsWith('http'))
  await launcher.getByRole('button', { name: 'Connect', exact: true }).click()
  const remote = await window
  await expect(remote.getByRole('heading', { name: 'Synthetic Galaris server' })).toBeVisible()
  await expect.poll(() => client!.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().find(win => win.webContents.getURL() === 'galaris-desktop://launcher/index.html')?.isVisible())).toBe(false)
  return remote
}

async function shortcut(keyCode: string, modifiers: ('control' | 'shift')[] = ['control']): Promise<void> {
  // CDP keyboard events bypass Electron's native accelerators and before-input-event.
  await client!.evaluate(({ webContents }, input) => {
    const contents = webContents.getFocusedWebContents()!
    contents.sendInputEvent({ type: 'keyDown', ...input })
    contents.sendInputEvent({ type: 'keyUp', ...input })
  }, { keyCode, modifiers })
}

async function chooseHowToQuit(choices: string[]): Promise<void> {
  await client!.evaluate(({ dialog }, choices) => {
    const prompts: { owner: string; buttons: string[] }[] = []
    ;(globalThis as unknown as { quitPrompts: typeof prompts }).quitPrompts = prompts
    dialog.showMessageBox = (async (owner: Electron.BrowserWindow, options: Electron.MessageBoxOptions) => {
      const buttons = options.buttons ?? []
      const response = buttons.indexOf(choices[prompts.length] ?? '')
      prompts.push({ owner: owner.webContents.getURL(), buttons })
      return { response, checkboxChecked: false }
    }) as typeof dialog.showMessageBox
  }, choices)
}

async function expectQuitConfirmation(): Promise<void> {
  await expect.poll(() => client!.evaluate(() => (
    globalThis as unknown as { quitPrompts: { owner: string; buttons: string[] }[] }
  ).quitPrompts)).toEqual([
    { owner: 'about:blank#galaris-workspace', buttons: expect.arrayContaining(['Cancel', 'Quit without saving']) }
  ])
}

test('desktop Chat sends without a screen key when screen registration stalls', async () => {
  const state = { room: randomUUID(), key: '', requests: [], results: [], stallInit: true }
  screen = state
  const remote = await openServer(await launch(true, { REMOTE_CONTROL_TIMEOUT_SECONDS: '1' }))
  const sent = await remote.evaluate(async room => {
    const response = await fetch('/api/chat/rooms/' + room + '/messages', {
      method: 'POST', headers: { Authorization: 'Bearer synthetic.test.token' },
      signal: AbortSignal.timeout(6000)
    })
    return response.status
  }, state.room)
  expect(state.key).not.toBe('')
  expect(sent).toBe(201)
  expect(state.results).toHaveLength(0)
})

test('desktop Chat asks locally and uploads a single image only after confirmation', async () => {
  const state = { room: randomUUID(), key: '', requests: [], results: [] as Buffer[] }
  screen = state
  const launcher = await launch()
  const remote = await openServer(launcher)
  const ask = async (): Promise<Page> => {
    const window = client!.waitForEvent('window', page => page.url().endsWith('?screenshot'))
    const sent = await remote.evaluate(async room => {
      const response = await fetch('/api/chat/rooms/' + room + '/messages', {
        method: 'POST', headers: { Authorization: 'Bearer synthetic.test.token', 'Content-Type': 'application/json' },
        body: JSON.stringify({ text: 'Synthetic desktop message' })
      })
      return response.status
    }, state.room)
    expect(sent).toBe(201)
    return await window
  }
  const denied = await ask()
  await expect(denied.getByText('Synthetic Agent is asking to see part of your screen.')).toBeVisible()
  await denied.getByRole('button', { name: 'Decline', exact: true }).last().click()
  await expect.poll(() => state.results.map(result => result.length)).toEqual([0])

  const approved = await ask()
  await approved.getByRole('button', { name: 'Choose a source' }).click()
  await approved.getByRole('combobox', { name: 'Screen or window' }).click()
  await approved.getByRole('option').first().click()
  await approved.getByRole('button', { name: 'Take screenshot' }).click()
  await expect(approved.getByRole('img', { name: 'Screenshot preview' })).toBeVisible()
  expect(state.results).toHaveLength(1)
  await approved.getByRole('button', { name: 'Send screenshot' }).click()
  await expect.poll(() => state.results.at(1)?.subarray(0, 3).toString('hex')).toBe('ffd8ff')
  expect(state.results).toHaveLength(2)
})

async function desktopRequest(state: NonNullable<typeof relay>, name: string, args: object, owner = 'a'.repeat(64)) {
  const request = randomUUID()
  state.jobs.push({ request, session: randomUUID(), message: { method: 'tools/call',
    params: { name, arguments: args, _meta: { 'galaris.desktop/v1': owner } } } })
  await expect.poll(() => state.replies.has(request)).toBe(true)
  const { result } = state.replies.get(request) as { result: { isError: boolean; content: { text: string; data: string }[] } }
  return result
}

async function desktopCall(state: NonNullable<typeof relay>, name: string, args: object) {
  const result = await desktopRequest(state, name, args)
  expect(result.isError).toBe(false)
  return result.content
}

test('private Chat lets only the locally authorized agent start and stop screen sharing', async () => {
  test.skip(process.platform !== 'linux')
  const state: NonNullable<typeof relay> = { id: '', token: '', registrations: 0, polls: 0, stopped: false, jobs: [], replies: new Map() }
  relay = state
  const room = randomUUID()
  screen = { room, key: '', requests: [], results: [] }
  const launcher = await launch()
  await client!.evaluate(({ app }, root) => {
    process.env.XDG_SESSION_TYPE = 'wayland'
    app.getAppPath = () => root
  }, profile)
  const remote = await openServer(launcher)
  const chrome = client!.windows().find(page => page.url().endsWith('?tabs'))!
  const permission = () => client!.evaluate(({ Menu }) => {
    const item = Menu.getApplicationMenu()!.getMenuItemById('vnc-agent')!
    return [item.enabled, item.checked]
  })
  const toggle = () => client!.evaluate(({ Menu }) => Menu.getApplicationMenu()!.getMenuItemById('vnc-agent')!.click())
  expect(await permission()).toEqual([false, false])
  await remote.evaluate(id => {
    localStorage.setItem('access_token', 'synthetic.test.token')
    const chat = document.createElement('span')
    chat.dataset.desktopRoom = id
    chat.dataset.desktopAgent = '42'
    const button = document.createElement('button')
    button.dataset.desktopToggle = ''
    button.textContent = 'Share locally'
    chat.append(button)
    document.body.prepend(chat)
  }, room)
  const status = remote.locator('html')
  await expect(status).toHaveAttribute('data-desktop-sharing', 'off')
  expect(await permission()).toEqual([true, false])
  expect(state.registrations).toBe(0)
  // The helper is deliberately absent. Making the agent eligible must not access the monitor.
  await toggle()
  await expect(status).toHaveAttribute('data-desktop-sharing', 'available')
  expect(await permission()).toEqual([true, true])
  expect(await remote.evaluate(async room => (await fetch('/api/chat/rooms/' + room + '/messages', {
    method: 'POST', headers: { Authorization: 'Bearer synthetic.test.token' }, body: '{}',
  })).status, room)).toBe(201)
  expect((await desktopRequest(state, 'open', {}, 'b'.repeat(64))).isError).toBe(true)
  await expect(status).toHaveAttribute('data-desktop-sharing', 'available')
  execFileSync('sh', ['tests/build-monitor.sh', path.join(profile, 'dist-native', 'galaris-wayland')], { stdio: 'inherit' })
  const open = async () => {
    const [info] = await desktopCall(state, 'open', {})
    await expect(status).toHaveAttribute('data-desktop-sharing', 'on')
    const { session_id, view_only } = JSON.parse(info!.text)
    expect(view_only).toBe(false)
    return { session_id }
  }
  const first = await open()
  const [metadata, image] = await desktopCall(state, 'screenshot', first)
  expect(image?.data).toBeTruthy()
  const { frame, geometry_generation, width, height } = JSON.parse(metadata!.text)
  await desktopCall(state, 'mouse', { ...first, frame, geometry_generation, action: 'click', x: width - 1, y: height - 1 })
  expect((await desktopRequest(state, 'close', first, 'b'.repeat(64))).isError).toBe(true)
  await desktopCall(state, 'close', first)
  await expect(status).toHaveAttribute('data-desktop-sharing', 'available')
  expect((await desktopRequest(state, 'screenshot', first)).isError).toBe(true)
  const second = await open()
  expect(second).not.toEqual(first)
  await desktopCall(state, 'close', first)
  expect((await desktopCall(state, 'screenshot', second))[1]?.data).toBeTruthy()
  await toggle()
  await expect(status).toHaveAttribute('data-desktop-sharing', 'off')
  await expect.poll(() => state.stopped).toBe(true)
  expect(await permission()).toEqual([true, false])
  state.stopped = false
  await toggle()
  await expect(status).toHaveAttribute('data-desktop-sharing', 'available')
  await remote.getByRole('button', { name: 'Share locally' }).click()
  await expect(status).toHaveAttribute('data-desktop-sharing', 'on')
  await chrome.getByRole('button', { name: /stop desktop sharing/i }).click()
  await expect(status).toHaveAttribute('data-desktop-sharing', 'off')
  expect(await permission()).toEqual([true, false])
  await expect.poll(() => state.stopped).toBe(true)
  // Hold the portal before its ready message and revoke permission mid-request.
  const helper = path.join(profile, 'dist-native', 'galaris-wayland')
  await writeFile(helper + '.waiting', '#!/bin/sh\nread -r pending\n', { mode: 0o755 })
  await rename(helper + '.waiting', helper)
  state.stopped = false
  await toggle()
  await expect(status).toHaveAttribute('data-desktop-sharing', 'available')
  const request = randomUUID()
  state.jobs.push({ request, session: randomUUID(), message: { method: 'tools/call',
    params: { name: 'open', arguments: {}, _meta: { 'galaris.desktop/v1': 'a'.repeat(64) } } } })
  await expect(status).toHaveAttribute('data-desktop-sharing', 'starting')
  await toggle()
  await expect.poll(() => state.stopped).toBe(true)
  await expect(status).toHaveAttribute('data-desktop-sharing', 'off')
  expect(state.replies.has(request)).toBe(false)
  expect(await permission()).toEqual([true, false])
})

test('private Chat and the Desktop indicator stop sharing on revocation or a room change', async () => {
  test.skip(process.platform !== 'linux')
  const state: NonNullable<typeof relay> = { id: '', token: '', registrations: 0, polls: 0, stopped: false, jobs: [], replies: new Map() }
  relay = state
  const room = randomUUID()
  screen = { room, key: '', requests: [], results: [] }
  const launcher = await launch()
  await client!.evaluate(() => {
    process.env.XDG_SESSION_TYPE = 'wayland'
    process.env.DBUS_SESSION_BUS_ADDRESS = 'unix:abstract=galaris-unavailable-' + process.pid
  })
  const remote = await openServer(launcher)
  await remote.evaluate(() => localStorage.setItem('access_token', 'synthetic.test.token'))
  // Resolve only the executable against the synthetic monitor. The renderer
  // and production application never accept a helper path from the server.
  await client!.evaluate(({ app }, root) => {
    app.getAppPath = () => root
  }, profile)
  const chrome = client!.windows().find(page => page.url().endsWith('?tabs'))!
  const indicator = chrome.getByRole('button', { name: /VNC · Desktop sharing/i })
  const stop = chrome.getByRole('button', { name: 'Stop desktop sharing' })
  async function openSharingMenu() {
    await client!.evaluate(({ Menu }) => {
      const menu = Menu.getApplicationMenu()!.getMenuItemById('sharing-menu')!.submenu!
      menu.once('menu-will-show', () => {
        Object.assign(globalThis, { shownItems: menu.items.map(item => [item.id, item.enabled]) })
        setImmediate(() => menu.closePopup())
      })
      Object.assign(globalThis, { shownItems: null })
    })
    await indicator.click()
    const result = () => client!.evaluate(() => Reflect.get(globalThis, 'shownItems'))
    await expect.poll(result).toBeTruthy()
    return result()
  }
  expect(await openSharingMenu()).toEqual(expect.arrayContaining([['vnc', true], ['vnc-control', false], ['vnc-agent', false]]))
  await remote.evaluate(id => {
    const chat = document.createElement('span')
    chat.dataset.desktopRoom = id
    chat.dataset.desktopAgent = '43'
    const button = document.createElement('button')
    button.dataset.desktopToggle = ''
    button.textContent = 'Share with test agent'
    chat.append(button)
    document.body.prepend(chat)
  }, room)
  const chat = remote.locator('[data-desktop-room]')
  const button = remote.getByRole('button', { name: 'Share with test agent' })
  await expect(indicator).toBeEnabled()
  await button.evaluate(element => (element as HTMLElement).click())
  await expect(remote.locator('html')).toHaveAttribute('data-desktop-sharing', 'off')
  expect(state.registrations).toBe(0)
  // The helper does not exist yet. An unauthorized agent must be denied
  // before the system picker, without opening the desktop relay for calls.
  await button.click()
  await expect.poll(() => chrome.evaluate(async () => (await window.galarisDesktop.tabs()).sharingError)).toBe('shareDenied')
  expect(state.polls).toBe(0)
  await expect(stop).toBeHidden()
  expect(await openSharingMenu()).toContainEqual(['vnc-error', false])
  execFileSync('sh', ['tests/build-monitor.sh', path.join(profile, 'dist-native', 'galaris-wayland')], { stdio: 'inherit' })
  await chat.evaluate(element => { (element as HTMLElement).dataset.desktopAgent = '42' })
  await expect.poll(() => chrome.evaluate(async () => (await window.galarisDesktop.tabs()).sharingError)).toBe('')
  await button.click()
  await expect.poll(() => state.polls).toBeGreaterThan(0)
  await expect(stop).toBeVisible()
  await expect(remote.locator('html')).toHaveAttribute('data-desktop-sharing', 'on')
  const grant = () => client!.evaluate(({ Menu }) => {
    const menu = Menu.getApplicationMenu()!
    return [menu.getMenuItemById('vnc-control')!.checked, menu.getMenuItemById('vnc')!.enabled]
  })
  expect(await grant()).toEqual([true, false])
  // The next message must carry the private control socket's key.
  expect(await remote.evaluate(async room => (await fetch('/api/chat/rooms/' + room + '/messages', {
    method: 'POST', headers: { Authorization: 'Bearer synthetic.test.token' }, body: '{}',
  })).status, room)).toBe(201)
  const invoke = async (name: string, args: object) => {
    const [info, image] = await desktopCall(state, name, args)
    return { ...JSON.parse(info!.text), jpeg: image?.data }
  }
  const { session_id, view_only } = await invoke('open', {})
  expect(view_only).toBe(false)
  const capture = async () => {
    const frame = await invoke('screenshot', { session_id })
    expect(frame.refreshed).toBe(true)
    const pixel = await client!.evaluate(({ nativeImage }, data: string) =>
      nativeImage.createFromBuffer(Buffer.from(data, 'base64')).toBitmap()[0], frame.jpeg)
    return { ...frame, pixel }
  }
  const before = await capture()
  expect(before.pixel).toBeLessThan(15)
  await invoke('mouse', { session_id, action: 'click', x: before.width - 1, y: before.height - 1,
    frame: before.frame, geometry_generation: before.geometry_generation })
  await invoke('type', { session_id, frame: (await capture()).frame, text: 'Bonjour, été !' })
  expect((await capture()).pixel).toBeGreaterThan(240)
  await stop.click()
  await expect.poll(() => state.stopped).toBe(true)
  expect(await grant()).toEqual([false, true])
  await expect(remote.locator('html')).toHaveAttribute('data-desktop-sharing', 'off')
  state.stopped = false
  expect(await openSharingMenu()).toEqual(expect.arrayContaining([['vnc-control', true], ['vnc-agent', true]]))
  await client!.evaluate(({ Menu }) => Menu.getApplicationMenu()!.getMenuItemById('vnc-control')!.click())
  await expect(stop).toBeVisible()
  // No incoming tool call or navigation is needed to notice a revoked connection.
  screen.revoked = true
  await expect.poll(() => state.stopped).toBe(true)
  await expect(stop).toBeHidden()
  await expect(remote.locator('html')).toHaveAttribute('data-desktop-sharing', 'off')
  screen.revoked = false
  state.stopped = false
  await button.click()
  await expect(stop).toBeVisible()
  await chat.evaluate((element, nextRoom) => { (element as HTMLElement).dataset.desktopRoom = nextRoom }, randomUUID())
  await expect.poll(() => state.stopped).toBe(true)
  await expect(stop).toBeHidden()
  const created = client!.waitForEvent('window', page => page.url().startsWith('http'))
  await chrome.getByRole('button', { name: 'New tab', exact: true }).click()
  const other = await created
  await other.getByRole('textbox', { name: 'Draft' }).fill('Neighboring draft')
  expect(await openSharingMenu()).toContainEqual(['vnc-control', false])
  await chat.evaluate((element, previous) => { (element as HTMLElement).dataset.desktopRoom = previous }, room)
  await chrome.getByRole('tab').first().click()
  state.stopped = false
  await button.click()
  await expect(stop).toBeVisible()
  await shortcut('W')
  await expect.poll(() => state.stopped).toBe(true)
  await expect(chrome.getByRole('tab')).toHaveCount(1)
  expect(await openSharingMenu()).toContainEqual(['vnc-control', false])
  await expect(other.getByRole('textbox', { name: 'Draft' })).toHaveValue('Neighboring draft')
})

test('VNC menu shares one screen stream across server requests and restores manual Chat consent on stop', async () => {
  const state: NonNullable<typeof relay> = { id: '', token: '', registrations: 0, polls: 0, stopped: false, jobs: [], replies: new Map() }
  relay = state
  const chat = { room: randomUUID(), key: '', requests: [], results: [] as Buffer[] }
  screen = chat
  const remote = await openServer(await launch())
  await remote.evaluate(() => localStorage.setItem('access_token', 'synthetic.test.token'))
  // Xvfb has no Wayland portal. Model cancellation, then a single source while
  // retaining the actual Chromium display stream and JPEG encoder.
  await client!.evaluate(({ desktopCapturer }) => {
    if (process.platform !== 'linux') return
    process.env.XDG_SESSION_TYPE = 'wayland'
    const sources = desktopCapturer.getSources.bind(desktopCapturer)
    let selections = 0
    desktopCapturer.getSources = async options => {
      if (!options.types.includes('window') || ++selections !== 2) return []
      return (await sources({ types: ['screen'], thumbnailSize: { width: 0, height: 0 } })).slice(0, 1)
    }
  })
  const checked = () => client!.evaluate(({ Menu }) => Menu.getApplicationMenu()!.getMenuItemById('vnc')!.checked)
  const toggle = () => client!.evaluate(({ Menu }) => Menu.getApplicationMenu()!.getMenuItemById('vnc')!.click())
  expect(await checked()).toBe(false)
  const windows = () => client!.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().map(win => win.id).sort())
  const before = await windows()
  const failed = () => client!.evaluate(({ Menu }) => Boolean(Menu.getApplicationMenu()!.getMenuItemById('vnc-error')))
  if (process.platform === 'linux') {
    await toggle()
    await expect.poll(failed).toBe(true)
    expect(await checked()).toBe(false)
    expect(await windows()).toEqual(before)
    expect(state.registrations).toBe(0)
    // Outside private Chat there is no control grant. Observation can still be retried.
    expect(await client!.evaluate(({ Menu }) => Menu.getApplicationMenu()!.getMenuItemById('vnc-control')!.enabled)).toBe(false)
    expect(await checked()).toBe(false)
    expect(state.registrations).toBe(0)
  }
  await toggle()
  await expect.poll(() => state.polls).toBeGreaterThan(0)
  expect(await failed()).toBe(false)
  expect(await windows()).toEqual(before)
  expect(await checked()).toBe(true)
  if (process.platform === 'linux') {
    expect(await client!.evaluate(({ Menu }) => Menu.getApplicationMenu()!.getMenuItemById('vnc-control')!.enabled)).toBe(false)
  }
  const invoke = (name: string, args: object) => desktopCall(state, name, args)
  const { session_id, geometry_generation, view_only } = JSON.parse((await invoke('open', {}))[0]!.text)
  expect(view_only).toBe(true)
  for (let i = 0; i < 2; i++) {
    const [info, image] = await invoke('screenshot', { session_id })
    const metadata = JSON.parse(info!.text)
    expect(metadata).toMatchObject({ session_id, geometry_generation, frame: i + 1, refreshed: expect.any(Boolean), uri: null })
    expect(Buffer.from(image!.data, 'base64').subarray(0, 3).toString('hex')).toBe('ffd8ff')
    const size = await client!.evaluate(({ nativeImage }, data) =>
      nativeImage.createFromBuffer(Buffer.from(data, 'base64')).getSize(), image!.data)
    expect(size.width).toBeGreaterThan(0)
    expect(size.height).toBeGreaterThan(0)
    expect(metadata).toMatchObject({ width: size.width, height: size.height })
    expect(metadata.source_width).toBeGreaterThanOrEqual(size.width)
    expect(metadata.source_height).toBeGreaterThanOrEqual(size.height)
  }
  await invoke('close', { session_id })
  const ask = () => remote.evaluate(async room => (await fetch('/api/chat/rooms/' + room + '/messages', {
    method: 'POST', headers: { Authorization: 'Bearer synthetic.test.token' }, body: '{}'
  })).status, chat.room)
  expect(await ask()).toBe(201)
  await expect.poll(() => chat.results[0]?.subarray(0, 3).toString('hex')).toBe('ffd8ff')
  await toggle()
  await expect.poll(checked).toBe(false)
  await expect.poll(() => state.stopped).toBe(true)
  expect(await windows()).toEqual(before)
  const prompt = client!.waitForEvent('window', page => page.url().endsWith('?screenshot'))
  expect(await ask()).toBe(201)
  await expect((await prompt).getByText('Synthetic Agent is asking to see part of your screen.')).toBeVisible()
  expect(chat.results).toHaveLength(1)
})

test('system suspension stops screen sharing and clears the menu grant', async () => {
  const state: NonNullable<typeof relay> = { id: '', token: '', registrations: 0, polls: 0, stopped: false, jobs: [], replies: new Map() }
  relay = state
  const remote = await openServer(await launch())
  await remote.evaluate(() => localStorage.setItem('access_token', 'synthetic.test.token'))
  await client!.evaluate(({ Menu }) => Menu.getApplicationMenu()!.getMenuItemById('vnc')!.click())
  await expect.poll(() => state.polls).toBeGreaterThan(0)
  await client!.evaluate(({ powerMonitor }) => { powerMonitor.emit('suspend') })
  await expect.poll(() => state.stopped).toBe(true)
  expect(await client!.evaluate(({ Menu }) => Menu.getApplicationMenu()!.getMenuItemById('vnc')!.checked)).toBe(false)
})

test('shares a local MCP directly from its switch and resumes no partial share automatically', async () => {
  const fixture = path.join(profile, 'inventory.cjs')
  const config = path.join(profile, 'config.toml')
  const received = path.join(profile, 'mcp-received.txt')
  await writeFile(fixture, [
    "const readline = require('node:readline')",
    "const { appendFileSync } = require('node:fs')",
    "readline.createInterface({ input: process.stdin }).on('line', line => {",
    "  const message = JSON.parse(line)",
    "  if (message.id === undefined) return",
    "  appendFileSync(" + JSON.stringify(received) + ", message.method + '\\n')",
    "  const result = message.method === 'initialize'",
    "    ? { protocolVersion: message.params.protocolVersion, capabilities: { tools: {}, resources: {} }, serverInfo: { name: 'Synthetic inventory', version: '1.0.0' } }",
    "    : message.method === 'tools/list'",
    "    ? { tools: [",
    "      { name: 'inventory', inputSchema: { type: 'object' } },",
    "      { name: 'stock_count', inputSchema: { type: 'object' } },",
    "    ] }",
    "    : message.method === 'resources/read'",
    "    ? { contents: [{ uri: message.params.uri, mimeType: 'text/html;profile=mcp-app', text: '<p>Synthetic stock</p>' }] }",
    "    : { content: [{ type: 'text', text: 'Synthetic stock' }] }",
    "  console.log(JSON.stringify({ jsonrpc: '2.0', id: message.id, result }))",
    "})",
  ].join('\n'))
  const configuration = (args: string[]) => [
    '[mcp_servers.inventory]', 'command = ' + JSON.stringify(process.execPath), 'args = ' + JSON.stringify(args),
    '[mcp_servers.protected]', 'url = ' + JSON.stringify(origin + '/protected-mcp'),
  ].join('\n')
  const initial = configuration([fixture])
  await writeFile(config, initial)
  const [partial] = parseMcpFile(initial, config, 'Codex')
  const priorRelay = randomUUID()
  const token = 's'.repeat(43)
  await writeFile(path.join(profile, 'desktop-mcp.json'), JSON.stringify({
    settings: { imported: [], servers: { [origin]: { [partial!.summary.id]: {
      relay: priorRelay, token, fingerprint: partial!.fingerprint, summary: partial!.summary, enabled: true, tools: ['inventory'],
    } } } },
  }))
  const state: NonNullable<typeof relay> = { id: priorRelay, token, registrations: 0, polls: 0, stopped: false,
    jobs: [] as NonNullable<typeof relay>['jobs'], replies: new Map<string, unknown>() }
  relay = state
  const launcher = await launch()
  await launcher.getByRole('button', { name: 'Local MCP' }).click()
  await expect(launcher.getByRole('heading', { name: 'Local MCP' })).toBeVisible()
  const toggle = launcher.getByRole('switch', { name: 'Share inventory' })
  await expect(toggle).toBeVisible()
  await expect(toggle).toHaveAttribute('aria-checked', 'false')
  expect(state.registrations).toBe(0)
  await launcher.getByRole('button', { name: 'Back', exact: true }).click()
  const remote = await openServer(launcher)
  await remote.evaluate(() => localStorage.setItem('access_token', 'synthetic.test.token'))
  await client!.evaluate(({ Menu }) => {
    Menu.getApplicationMenu()!.items[0]!.submenu!.items.find(item => item.label === 'Local MCP')!.click()
  })
  const protectedToggle = launcher.getByRole('switch', { name: 'Share protected' })
  await protectedToggle.click()
  await expect(launcher.getByRole('alert')).toContainText('The local MCP requires authentication (HTTP 401)')
  await expect(protectedToggle).toHaveAttribute('aria-checked', 'false')
  expect(state.registrations).toBe(0)
  expect(state.polls).toBe(0)
  await expect(toggle).toHaveAttribute('aria-checked', 'false')
  await toggle.click()
  await expect(toggle).toHaveAttribute('aria-checked', 'true')
  await expect(launcher.getByText('Relay online')).toBeVisible()
  expect(state.registrations).toBe(1)
  expect(state.id).toBe(priorRelay)
  await expect(readFile(received, 'utf8')).rejects.toMatchObject({ code: 'ENOENT' })
  const session = randomUUID()
  const initialized = randomUUID()
  state.jobs.push({ request: initialized, session, message: { method: 'initialize', params: {
    protocolVersion: '2025-11-25', capabilities: {}, clientInfo: { name: 'Synthetic server', version: '1.0.0' }
  } } })
  await expect.poll(() => state.replies.get(initialized)).toMatchObject({ result: { serverInfo: { name: 'Synthetic inventory' } } })
  const send = async (method: string, params?: Record<string, unknown>) => {
    const request = randomUUID()
    if (method === 'tools/call') state.dropReply = request
    state.jobs.push({ request, session, message: { method, params } })
    await expect.poll(() => state.replies.get(request)).toBeDefined()
    return state.replies.get(request)
  }
  expect(await send('tools/list')).toMatchObject({ result: { tools: [{ name: 'inventory' }, { name: 'stock_count' }] } })
  expect(await send('tools/call', { name: 'stock_count', arguments: {} })).toEqual({
    result: { content: [{ type: 'text', text: 'Synthetic stock' }] },
  })
  expect(await send('resources/read', { uri: 'file:///synthetic/private.txt' })).toMatchObject({ error: { code: -32003 } })
  expect(await send('resources/read', { uri: 'ui://inventory/table' })).toMatchObject({
    result: { contents: [{ text: '<p>Synthetic stock</p>' }] },
  })
  state.stallReply = randomUUID()
  state.jobs.push({ request: state.stallReply, session, completion_timeout_seconds: 1,
    message: { method: 'tools/call', params: { name: 'stock_count', arguments: {} } } })
  await expect.poll(() => state.replies.get(state.stallReply!)).toBe('unconfirmed')
  expect((await readFile(received, 'utf8')).trim().split('\n')).toEqual([
    'initialize', 'tools/list', 'tools/call', 'resources/read', 'tools/call',
  ])
  await writeFile(config, configuration([fixture, 'changed']))
  await launcher.getByRole('button', { name: 'Discover', exact: true }).click()
  await expect(launcher.getByText(/Configuration changed/)).toBeVisible()
  await expect.poll(() => state.stopped).toBe(true)
  await toggle.click()
  await expect(toggle).toHaveAttribute('aria-checked', 'false')
  await expect(launcher.getByText('Private', { exact: true })).toHaveCount(2)
})

test('connects, retains cookies and drafts after restart, and isolates servers', async () => {
  const launcher = await launch()
  const remote = await openServer(launcher)
  await remote.getByRole('button', { name: 'Save draft' }).click()
  await expect(remote.getByText('Saved')).toBeVisible()
  expect(await remote.evaluate(() => ({ desktop: typeof window.galarisDesktop, node: typeof (window as unknown as { require?: unknown }).require }))).toEqual({ desktop: 'undefined', node: 'undefined' })
  await client!.close(); client = undefined
  const reopened = await launch(false)
  // Startup restores the selected server automatically.
  await expect.poll(async () => (await client!.windows()).find(page => page.url().startsWith(origin))?.url()).toContain(origin)
  const restored = (await client!.windows()).find(page => page.url().startsWith(origin))!
  await expect(restored.getByRole('heading', { name: 'Synthetic Galaris server' })).toBeVisible()
  expect(await restored.evaluate(() => localStorage.getItem('draft'))).toBe('Synthetic draft')
  expect(await restored.evaluate(() => document.cookie)).toContain('session=synthetic')
  await client!.evaluate(({ Menu }) => Menu.getApplicationMenu()!.items[0]!.submenu!.items[0]!.click())
  await expect(reopened.getByRole('textbox', { name: 'Server address' })).toBeVisible()
  // localhost is a separate origin even though it reaches the same synthetic server.
  const otherOrigin = origin.replace('127.0.0.1', 'localhost')
  const other = await openServer(reopened, otherOrigin)
  expect(await other.evaluate(() => localStorage.getItem('draft'))).toBeNull()
  expect(await other.evaluate(() => document.cookie)).not.toContain('session=synthetic')
})

test('invalid addresses and connection failures remain recoverable without replacing the saved server', async () => {
  const launcher = await launch()
  await launcher.getByRole('textbox', { name: 'Server address' }).fill('http://example.test')
  await launcher.getByRole('button', { name: 'Connect', exact: true }).click()
  await expect(launcher.getByRole('alert')).toContainText('HTTPS')
  await launcher.getByRole('textbox', { name: 'Server address' }).fill('http://127.0.0.1:1')
  await launcher.getByRole('button', { name: 'Connect', exact: true }).click()
  await expect(launcher.getByRole('alert')).toContainText('Cannot reach this server')
  await openServer(launcher)
  expect(JSON.parse(await readFile(path.join(profile, 'server.json'), 'utf8')).server).toBe(origin)
})

test('downloads and standalone previews work; external links never launch custom programs', async () => {
  const remote = await openServer(await launch())
  const destination = path.join(profile, 'download.txt')
  await client!.evaluate(({ webContents }, output) => {
    for (const contents of webContents.getAllWebContents()) {
      if (contents.getURL().startsWith('http:')) contents.session.once('will-download', (_event: unknown, item: Electron.DownloadItem) => item.setSavePath(output))
    }
  }, destination)
  await remote.getByRole('link', { name: 'Download', exact: true }).click()
  await expect.poll(async () => { try { return await readFile(destination, 'utf8') } catch { return '' } }).toBe('Synthetic desktop export')
  const previewEvent = client!.waitForEvent('window')
  await remote.getByRole('button', { name: 'Preview' }).click()
  const preview = await previewEvent
  await expect(preview.getByRole('heading', { name: 'Synthetic preview' })).toBeVisible()
  expect(await preview.evaluate(() => typeof window.galarisDesktop)).toBe('undefined')
  await client!.evaluate(({ shell }) => {
    const opened: string[] = []
    ;(globalThis as unknown as { opened: string[] }).opened = opened
    shell.openExternal = async (url: string) => { opened.push(url) }
  })
  await remote.getByRole('link', { name: 'External link' }).click()
  expect(await client!.evaluate(() => (globalThis as unknown as { opened: string[] }).opened)).toEqual(['https://example.test/help'])
  await remote.evaluate(() => window.open('file:///tmp/synthetic.txt'))
  expect(await client!.evaluate(() => (globalThis as unknown as { opened: string[] }).opened)).toHaveLength(1)
})

test('OAuth-style HTTPS navigation retains tab state and can return to Galaris', async () => {
  const remote = await openServer(await launch())
  await client!.context().route('https://identity.example.test/**', route => route.fulfill({ contentType: 'text/html', body: `<h1>Synthetic identity provider</h1><a href="${origin}/connection/oauth-callback">Return to Galaris</a>` }))
  await remote.evaluate(() => { sessionStorage.setItem('oauth-state', 'synthetic'); location.assign('https://identity.example.test/authorize') })
  await expect(remote.getByRole('heading', { name: 'Synthetic identity provider' })).toBeVisible()
  await remote.getByRole('link', { name: 'Return to Galaris' }).click()
  await expect(remote.getByRole('heading', { name: 'Synthetic Galaris server' })).toBeVisible()
  expect(await remote.evaluate(() => sessionStorage.getItem('oauth-state'))).toBe('synthetic')
})

test('clipboard writing and microphone permission work through the desktop boundary', async () => {
  const remote = await openServer(await launch())
  await client!.evaluate(({ dialog }) => {
    const tracker = { prompts: 0 }
    ;(globalThis as unknown as { permissionsTest: typeof tracker }).permissionsTest = tracker
    dialog.showMessageBox = (async () => { tracker.prompts++; return { response: 1, checkboxChecked: false } }) as typeof dialog.showMessageBox
  })
  await remote.getByRole('button', { name: 'Copy text', exact: true }).click()
  await expect(remote.getByText('Copied', { exact: true })).toBeVisible()
  await remote.getByRole('button', { name: 'Test microphone', exact: true }).click()
  await expect(remote.getByText('Microphone ready', { exact: true })).toBeVisible()
  expect(await client!.evaluate(() => (globalThis as unknown as { permissionsTest: { prompts: number } }).permissionsTest.prompts)).toBe(1)
})

test('cancelled late connections preserve the working server and allow retry', async () => {
  const launcher = await launch()
  await openServer(launcher)
  await client!.evaluate(({ Menu }) => Menu.getApplicationMenu()!.items[0]!.submenu!.items[0]!.click())
  const stalled = createServer((_request, response) => { response.on('close', () => {} /* synthetic stalled response */) })
  await new Promise<void>(resolve => stalled.listen(0, '127.0.0.1', resolve))
  try {
    const address = stalled.address()
    if (!address || typeof address === 'string') throw new Error('Missing stalled endpoint')
    await launcher.getByRole('textbox', { name: 'Server address' }).fill(`http://127.0.0.1:${address.port}`)
    await launcher.getByRole('button', { name: 'Connect', exact: true }).click()
    await launcher.getByRole('button', { name: 'Cancel', exact: true }).click()
    expect(JSON.parse(await readFile(path.join(profile, 'server.json'), 'utf8')).server).toBe(origin)
    await openServer(launcher)
  } finally {
    stalled.closeAllConnections()
    await new Promise<void>(resolve => stalled.close(() => resolve()))
  }
})

test('launcher supports the keyboard and renders in light, dark and narrow windows', async () => {
  const launcher = await launch()
  // The DOM can be ready before Electron shows the native window.
  await expect.poll(() => client!.evaluate(({ BrowserWindow }) =>
    BrowserWindow.getAllWindows().find(win => win.webContents.getURL() === 'galaris-desktop://launcher/index.html')?.isVisible()
  )).toBe(true)
  for (const colorScheme of ['light', 'dark'] as const) {
    await launcher.emulateMedia({ colorScheme })
    await launcher.screenshot({ path: `../artifacts/desktop/launcher-${colorScheme}.png` })
  }
  await client!.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]!.setSize(480, 720))
  await launcher.screenshot({ path: '../artifacts/desktop/launcher-narrow.png' })
  await launcher.getByRole('textbox', { name: 'Server address' }).fill(origin)
  const remote = client!.waitForEvent('window', page => page.url().startsWith('http'))
  await launcher.getByRole('textbox', { name: 'Server address' }).press('Enter')
  await expect((await remote).getByRole('heading', { name: 'Synthetic Galaris server' })).toBeVisible()
})

test('unsaved edits prevent switching servers without losing the current session', async () => {
  const launcher = await launch()
  const remote = await openServer(launcher)
  await remote.getByRole('button', { name: 'Save draft' }).click()
  await remote.evaluate(() => { window.onbeforeunload = event => { event.preventDefault(); event.returnValue = ''; return '' } })
  await client!.evaluate(({ Menu }) => Menu.getApplicationMenu()!.items[0]!.submenu!.items[0]!.click())
  await launcher.getByRole('textbox', { name: 'Server address' }).fill(origin.replace('127.0.0.1', 'localhost'))
  const pendingWindow = client!.waitForEvent('window')
  await launcher.getByRole('button', { name: 'Connect', exact: true }).click()
  const pending = await pendingWindow
  await expect.poll(() => pending.isClosed()).toBe(true)
  await expect(launcher.getByRole('alert')).toContainText('An open tab prevented this action')
  expect(remote.isClosed()).toBe(false)
  expect(JSON.parse(await readFile(path.join(profile, 'server.json'), 'utf8')).server).toBe(origin)
  await remote.evaluate(() => { window.onbeforeunload = null })
})

test('an automatic reload preserves dirty work and the main window can quit without saving', async () => {
  const launcher = await launch()
  const remote = await openServer(launcher)
  const draft = remote.getByRole('textbox', { name: 'Draft' })
  await draft.click()
  await draft.fill('Work in progress during an update')
  await remote.evaluate(() => {
    window.onbeforeunload = event => { event.preventDefault(); event.returnValue = '' }
  })
  // Playwright accepts beforeunload dialogs automatically unless the test handles them.
  remote.once('dialog', dialog => { void dialog.dismiss().catch(() => {}) })
  await client!.evaluate(async ({ webContents }) => {
    const contents = webContents.getAllWebContents().find(page => page.getURL().startsWith('http:'))!
    await new Promise<void>(resolve => {
      contents.once('will-prevent-unload', () => resolve())
      // This matches the renderer-initiated reload on a PWA controller change.
      void contents.executeJavaScript('window.location.reload()').catch(() => {})
    })
  })
  const launcherWindow = await client!.browserWindow(launcher)
  expect(await launcherWindow.evaluate(window => window.isVisible())).toBe(false)
  await expect(draft).toHaveValue('Work in progress during an update')
  await draft.fill('Still editing')
  const chrome = client!.windows().find(page => page.url().endsWith('?tabs'))!
  const opened = client!.waitForEvent('window', page => page.url().startsWith('http'))
  await chrome.getByRole('button', { name: 'New tab', exact: true }).click()
  const second = await opened
  const secondDraft = second.getByRole('textbox', { name: 'Draft' })
  await secondDraft.click()
  await secondDraft.fill('Another unsaved draft')
  await second.evaluate(() => {
    window.onbeforeunload = event => { event.preventDefault(); event.returnValue = '' }
  })
  await chooseHowToQuit(['Cancel', 'Quit without saving'])
  const closeWindow = () => client!.evaluate(({ BrowserWindow }) => {
    BrowserWindow.getAllWindows().find(win => win.webContents.getURL() === 'about:blank#galaris-workspace')!.close()
  })
  await closeWindow()
  await expectQuitConfirmation()
  await expect(draft).toHaveValue('Still editing')
  await expect(secondDraft).toHaveValue('Another unsaved draft')
  expect(await launcherWindow.evaluate(window => window.isVisible())).toBe(false)
  const process = client!.process()
  const exited = client!.waitForEvent('close')
  await client!.evaluate(({ Menu }) => {
    Menu.getApplicationMenu()!.items[0]!.submenu!.items.find(item => item.label === 'Quit')!.click()
  })
  await exited
  expect(process.exitCode).toBe(0)
  client = undefined
})

test('an update restart refused by an editor returns to the current workspace', async () => {
  const launcher = await launch()
  const remote = await openServer(launcher)
  const draft = remote.getByRole('textbox', { name: 'Draft' })
  await draft.click()
  await draft.fill('Preserve this draft before updating')
  await remote.evaluate(() => {
    window.onbeforeunload = event => { event.preventDefault(); event.returnValue = '' }
  })
  remote.once('dialog', dialog => { void dialog.dismiss().catch(() => {}) })
  await client!.evaluate(({ dialog }) => {
    const require = process.getBuiltinModule('module').createRequire(`${process.cwd()}/package.json`)
    const { autoUpdater } = require('electron-updater') as typeof import('electron-updater')
    const prompts: { owner: string; message: string }[] = []
    ;(globalThis as unknown as { updatePrompts: typeof prompts }).updatePrompts = prompts
    // Simulate a completed download and the native confirmation.
    dialog.showMessageBox = (async (owner: Electron.BrowserWindow, options: Electron.MessageBoxOptions) => {
      prompts.push({ owner: owner.webContents.getURL(), message: options.message })
      return { response: options.type === 'info' ? 1 : 0, checkboxChecked: false }
    }) as typeof dialog.showMessageBox
    autoUpdater.emit('update-downloaded', {
      version: '99.0.0', files: [], downloadedFile: 'synthetic-update', path: 'synthetic-update',
      sha512: '', releaseDate: '2026-01-01T00:00:00.000Z'
    })
  })
  await expect.poll(() => client!.evaluate(() => (
    globalThis as unknown as { updatePrompts: { owner: string; message: string }[] }
  ).updatePrompts)).toEqual([
    { owner: 'about:blank#galaris-workspace', message: expect.stringContaining('update is ready') },
    { owner: 'about:blank#galaris-workspace', message: expect.stringContaining('An open tab prevented this action') }
  ])
  const launcherWindow = await client!.browserWindow(launcher)
  expect(await launcherWindow.evaluate(window => window.isVisible())).toBe(false)
  await expect(draft).toHaveValue('Preserve this draft before updating')
  await draft.fill('Continue editing')
  await remote.evaluate(() => { window.onbeforeunload = null })
  const exited = client!.waitForEvent('close')
  await client!.evaluate(({ app }) => app.quit())
  await exited
  client = undefined
})

test('browser tabs preserve other drafts and close directly even when a page vetoes unload', async () => {
  const launcher = await launch()
  const launcherWindow = await client!.browserWindow(launcher)
  const first = await openServer(launcher)
  const chrome = client!.windows().find(page => page.url().endsWith('?tabs'))!
  await first.getByRole('textbox', { name: 'Draft' }).fill('Unsent synthetic draft')
  await first.getByRole('button', { name: 'Save draft' }).click()
  const created = client!.waitForEvent('window', page => page.url().startsWith('http'))
  await chrome.getByRole('button', { name: 'New tab', exact: true }).click()
  const second = await created
  await expect(second.getByRole('heading', { name: 'Synthetic Galaris server' })).toBeVisible()
  await expect(chrome.getByRole('tab')).toHaveCount(2)
  expect(await second.evaluate(() => document.cookie)).toContain('session=synthetic')
  expect(await second.evaluate(() => typeof window.galarisDesktop)).toBe('undefined')
  await second.getByRole('textbox', { name: 'Draft' }).fill('Second synthetic draft')
  await shortcut('Tab', ['control', 'shift'])
  await expect(chrome.getByRole('tab').first()).toHaveAttribute('aria-selected', 'true')
  await expect(first.getByRole('textbox', { name: 'Draft' })).toHaveValue('Unsent synthetic draft')
  const linked = client!.waitForEvent('window', page => page.url().startsWith('http'))
  await first.getByRole('link', { name: 'Internal link' }).click()
  const third = await linked
  await expect(third).toHaveURL(`${origin}/second`)
  await expect(chrome.getByRole('tab')).toHaveCount(3)
  await expect(chrome.getByRole('tab', { name: 'Synthetic second page', exact: true })).toBeVisible()
  await second.evaluate(() => { document.title = 'Synthetic Tasks' })
  await expect(chrome.getByRole('tab', { name: 'Synthetic Tasks', exact: true })).toBeVisible()
  await expect(chrome.getByRole('tab', { name: 'Synthetic Galaris', exact: true })).toHaveCount(1)
  await shortcut('W')
  await expect.poll(() => third.isClosed()).toBe(true)
  await expect(chrome.getByRole('tab')).toHaveCount(2)
  await expect(second.getByRole('textbox', { name: 'Draft' })).toHaveValue('Second synthetic draft')
  const keyboardTab = client!.waitForEvent('window', page => page.url().startsWith('http'))
  await shortcut('T')
  const fourth = await keyboardTab
  await expect(fourth.getByRole('heading', { name: 'Synthetic Galaris server' })).toBeVisible()
  // Like an open VS Code editor, the page vetoes unload without any draft edit.
  await fourth.getByRole('textbox', { name: 'Draft' }).click()
  await fourth.evaluate(() => { window.onbeforeunload = event => { event.preventDefault() } })
  await shortcut('W')
  await expect.poll(async () => ({ tabClosed: fourth.isClosed(), launcherVisible: await launcherWindow.evaluate(window => window.isVisible()) }))
    .toEqual({ tabClosed: true, launcherVisible: false })
  for (const colorScheme of ['light', 'dark'] as const) {
    await chrome.emulateMedia({ colorScheme })
    await chrome.screenshot({ path: `../artifacts/desktop/tabs-${colorScheme}.png` })
  }
  await client!.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().find(win => win.webContents.getURL() === 'about:blank#galaris-workspace')!.setSize(480, 720))
  await chrome.screenshot({ path: '../artifacts/desktop/tabs-narrow.png' })
  await first.evaluate(() => { window.onbeforeunload = event => { event.preventDefault(); event.returnValue = ''; return '' } })
  await chrome.getByRole('button', { name: 'Close tab: Synthetic Galaris', exact: true }).click()
  await expect.poll(() => first.isClosed()).toBe(true)
  await expect(chrome.getByRole('tab', { name: 'Synthetic Tasks', exact: true })).toHaveAttribute('aria-selected', 'true')
  await expect(second.getByRole('textbox', { name: 'Draft' })).toHaveValue('Second synthetic draft')
  expect(await launcherWindow.evaluate(window => window.isVisible())).toBe(false)
  await second.evaluate(() => { window.onbeforeunload = event => { event.preventDefault() } })
  // Fail without leaving a native dialog open if last-tab closure falls back to Quit.
  await client!.evaluate(({ dialog }) => {
    dialog.showMessageBox = (async () => ({ response: 0, checkboxChecked: false })) as typeof dialog.showMessageBox
  })
  const finalClose = client!.waitForEvent('close', { timeout: 10_000 })
  await chrome.getByRole('button', { name: 'Close tab: Synthetic Tasks', exact: true }).click()
  await finalClose
  expect(second.isClosed()).toBe(true)
  client = undefined
})

test('navigation controls follow the active tab and the menu remains accessible with its bar hidden', async () => {
  const launcher = await launch()
  const first = await openServer(launcher)
  const chrome = client!.windows().find(page => page.url().endsWith('?tabs'))!
  const back = chrome.getByRole('button', { name: 'Back', exact: true })
  const forward = chrome.getByRole('button', { name: 'Forward', exact: true })
  await expect(back).toBeDisabled()
  await expect(forward).toBeDisabled()

  // Full-page navigation and SPA history must both refresh the controls.
  await first.getByRole('link', { name: 'Internal link' }).evaluate(link => link.removeAttribute('target'))
  await first.getByRole('link', { name: 'Internal link' }).click()
  await expect(first).toHaveURL(`${origin}/second`)
  await expect(back).toBeEnabled()
  await back.click()
  await expect(first).toHaveURL(`${origin}/`)
  await expect(back).toBeDisabled()
  await expect(forward).toBeEnabled()
  await forward.click()
  await expect(first).toHaveURL(`${origin}/second`)
  await expect(forward).toBeDisabled()
  await first.evaluate(() => history.pushState({}, '', '/spa'))
  await back.click()
  await expect(first).toHaveURL(`${origin}/second`)
  await expect(forward).toBeEnabled()
  await first.evaluate(() => history.pushState({}, '', '/replacement'))
  await expect(forward).toBeDisabled()

  const created = client!.waitForEvent('window', page => page.url().startsWith('http'))
  await chrome.getByRole('button', { name: 'New tab', exact: true }).click()
  const second = await created
  await expect(second.getByRole('heading', { name: 'Synthetic Galaris server' })).toBeVisible()
  await expect(back).toBeDisabled()
  await expect(forward).toBeDisabled()
  await chrome.getByRole('tab').first().click()
  await expect(back).toBeEnabled()
  await back.click()
  await expect(first).toHaveURL(`${origin}/second`)
  await expect(second).toHaveURL(`${origin}/`)

  const firstDraft = first.getByRole('textbox', { name: 'Draft' })
  const secondDraft = second.getByRole('textbox', { name: 'Draft' })
  await firstDraft.fill('Reset by reload')
  await secondDraft.fill('Preserved in the background')
  await chrome.getByRole('button', { name: 'Reload', exact: true }).press('Enter')
  await expect(firstDraft).toHaveValue('')
  await expect(secondDraft).toHaveValue('Preserved in the background')
  await expect(first).toHaveURL(`${origin}/second`)
  await expect(back).toBeEnabled()
  await chrome.getByRole('tab', { name: 'Synthetic second page', exact: true }).click()
  await firstDraft.fill('Reset by keyboard shortcut')
  await shortcut('R')
  await expect(firstDraft).toHaveValue('')

  await chrome.getByRole('button', { name: 'Close tab: Synthetic second page', exact: true }).click()
  await expect(back).toBeDisabled()
  await expect(forward).toBeDisabled()

  expect(await client!.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().find(win => win.webContents.getURL() === 'about:blank#galaris-workspace')!.isMenuBarVisible())).toBe(false)
  await client!.evaluate(({ Menu }) => {
    const tracker = { shown: 0 }
    ;(globalThis as unknown as { menuTest: typeof tracker }).menuTest = tracker
    Menu.getApplicationMenu()!.on('menu-will-show', () => { tracker.shown++ })
  })
  await chrome.getByRole('button', { name: 'Open application menu', exact: true }).focus()
  await chrome.getByRole('button', { name: 'Open application menu', exact: true }).press('Enter')
  await expect.poll(() => client!.evaluate(() => (globalThis as unknown as { menuTest: { shown: number } }).menuTest.shown)).toBe(1)
  await client!.evaluate(({ Menu, BrowserWindow }) => {
    Menu.getApplicationMenu()!.closePopup(BrowserWindow.getAllWindows().find(win => win.webContents.getURL() === 'about:blank#galaris-workspace')!)
    Menu.getApplicationMenu()!.items[0]!.submenu!.items[0]!.click()
  })
  await expect(launcher.getByRole('textbox', { name: 'Server address' })).toBeVisible()
})

test('integrated tabs keep navigation and content reachable through menu, theme, viewport and tab changes', async () => {
  const first = await openServer(await launch())
  // Native window borders can leave less than 1024 CSS pixels on a Windows runner.
  const resizeWorkspace = async (width: number) => {
    await client!.evaluate(({ BrowserWindow }, width) => {
      const owner = BrowserWindow.getAllWindows().find(win => win.webContents.getURL() === 'about:blank#galaris-workspace')!
      owner.setContentSize(width, 640)
    }, width)
    await expect.poll(() => first.evaluate(() => window.innerWidth)).toBe(width)
  }
  await resizeWorkspace(1024)
  await first.goto(`${origin}/shell`)
  const chrome = client!.windows().find(page => page.url().endsWith('?tabs'))!
  const bounds = async () => client!.evaluate(({ BrowserWindow, WebContentsView }) => {
    const owner = BrowserWindow.getAllWindows().find(win => win.webContents.getURL() === 'about:blank#galaris-workspace')!
    const views = owner.contentView.children.filter((view): view is Electron.WebContentsView => view instanceof WebContentsView)
    const bar = views.find(view => view.webContents.getURL().endsWith('?tabs'))!
    return { chrome: { ...bar.getBounds(), visible: bar.getVisible() },
      page: views.find(view => view.webContents.getURL().endsWith('/shell'))!.getBounds() }
  })
  await expect(first.locator('html')).toHaveAttribute('data-galaris-desktop-shell', '')
  const padding = () => first.locator('.page-container').evaluate(element => parseFloat(getComputedStyle(element).paddingLeft))
  await expect.poll(async () => (await bounds()).chrome.x).toBe(await padding())
  expect((await bounds()).page.y).toBe(0)
  expect(await first.locator('h1').evaluate(element => element.getBoundingClientRect().top)).toBeGreaterThanOrEqual((await bounds()).chrome.height)
  await first.getByRole('textbox', { name: 'Workspace draft' }).fill('Preserved synthetic content')
  const openCentered = first.getByRole('button', { name: 'Open centered dialog' })
  const centered = first.getByRole('dialog', { name: 'Synthetic centered dialog' })
  async function dismissOverTabs(): Promise<void> {
    const { chrome: bar } = await bounds()
    await centered.locator('.q-dialog__backdrop').click({ position: { x: bar.x + 5, y: bar.height / 2 } })
    await expect(centered).toBeHidden()
    await expect.poll(async () => (await bounds()).chrome.visible).toBe(true)
  }
  await openCentered.click()
  await expect.poll(async () => (await bounds()).chrome.visible).toBe(false)
  await centered.getByRole('button', { name: 'Open nested dialog' }).click()
  await expect.poll(async () => (await bounds()).chrome.visible).toBe(false)
  const closeDialog = first.getByRole('button', { name: 'Close full screen dialog' })
  expect(await closeDialog.evaluate(element => element.getBoundingClientRect().top)).toBeLessThan((await bounds()).chrome.height)
  await first.getByRole('button', { name: 'Preview from dialog' }).click()
  await first.getByRole('button', { name: 'Close full screen preview' }).click()
  await expect.poll(async () => (await bounds()).chrome.visible).toBe(false)
  await closeDialog.click()
  await expect(centered).toBeVisible()
  await expect.poll(async () => (await bounds()).chrome.visible).toBe(false)
  await dismissOverTabs()
  await chrome.screenshot({ path: '../artifacts/desktop/integrated-tabs-light.png' })
  await first.getByRole('button', { name: 'Toggle theme' }).click()
  await expect(chrome.locator('body')).toHaveClass(/body--dark/)
  await chrome.screenshot({ path: '../artifacts/desktop/integrated-tabs-dark.png' })
  await first.getByRole('button', { name: 'Collapse menu' }).click()
  await expect.poll(async () => (await bounds()).chrome.x).toBe(await padding())
  const created = client!.waitForEvent('window', page => page.url().startsWith('http'))
  await chrome.getByRole('button', { name: 'New tab', exact: true }).click()
  const second = await created
  await expect(second.getByRole('heading', { name: 'Synthetic Galaris server' })).toBeVisible()
  await expect.poll(async () => (await bounds()).chrome.x).toBe(0)
  await chrome.getByRole('tab', { name: 'Synthetic workspace', exact: true }).click()
  await expect.poll(async () => (await bounds()).chrome.x).toBe(await padding())
  await expect(first.getByRole('textbox', { name: 'Workspace draft' })).toHaveValue('Preserved synthetic content')
  await resizeWorkspace(800)
  await expect(first.locator('html')).not.toHaveAttribute('data-galaris-desktop-shell')
  await expect.poll(async () => (await bounds()).page.y).toBeGreaterThan(0)
  await expect.poll(async () => (await bounds()).chrome.x).toBe(0)
  await openCentered.click()
  await expect.poll(bounds).toMatchObject({ chrome: { visible: false }, page: { y: 0 } })
  await dismissOverTabs()
  await expect.poll(async () => (await bounds()).page.y).toBeGreaterThan(0)
  await first.getByRole('button', { name: 'Open full screen preview' }).click()
  await expect.poll(bounds).toMatchObject({ chrome: { visible: false }, page: { y: 0 } })
  await shortcut('Tab')
  await expect(chrome.getByRole('tab', { name: 'Synthetic Galaris', exact: true })).toHaveAttribute('aria-selected', 'true')
  await expect.poll(async () => (await bounds()).chrome.visible).toBe(true)
  await shortcut('Tab', ['control', 'shift'])
  await expect.poll(bounds).toMatchObject({ chrome: { visible: false }, page: { y: 0 } })
  await first.getByRole('button', { name: 'Close full screen preview' }).click()
  await expect.poll(async () => (await bounds()).chrome.visible).toBe(true)
  await expect.poll(async () => (await bounds()).page.y).toBeGreaterThan(0)
  await resizeWorkspace(1024)
  await expect(first.locator('html')).toHaveAttribute('data-galaris-desktop-shell', '')
  await first.getByRole('link', { name: 'Leave shell' }).click()
  await expect(first).toHaveURL(`${origin}/second`)
  await expect.poll(async () => client!.evaluate(({ BrowserWindow, WebContentsView }) => {
    const owner = BrowserWindow.getAllWindows().find(win => win.webContents.getURL() === 'about:blank#galaris-workspace')!
    const chrome = owner.contentView.children.find(view => view instanceof WebContentsView && view.webContents.getURL().endsWith('?tabs')) as Electron.WebContentsView
    return chrome.getBounds().x
  })).toBe(0)
  await chrome.getByRole('button', { name: 'Back', exact: true }).click()
  await expect(first.locator('html')).toHaveAttribute('data-galaris-desktop-shell', '')
  await expect.poll(async () => (await bounds()).chrome.x).toBe(await padding())
  expect((await bounds()).page.y).toBe(0)
  expect(await first.evaluate(() => typeof window.galarisDesktop)).toBe('undefined')
})

test('French and English spellchecking exposes suggestions and dictionary actions in the native menu', async () => {
  const remote = await openServer(await launch())
  const configuration = await client!.evaluate(({ webContents }) => {
    const contents = webContents.getAllWebContents().find(page => page.getURL().startsWith('http:'))!
    return { enabled: contents.session.isSpellCheckerEnabled(), languages: contents.session.getSpellCheckerLanguages() }
  })
  expect(configuration.enabled).toBe(true)
  expect(configuration.languages).toEqual(expect.arrayContaining(['fr', 'en-US']))
  // Replace only the native popup boundary; Chromium still emits the real right-click.
  await client!.evaluate(({ Menu, webContents }) => {
    const contents = webContents.getAllWebContents().find(page => page.getURL().startsWith('http:'))!
    contents.prependListener('context-menu', (_event, params) => {
      params.misspelledWord = 'synthetci'
      params.dictionarySuggestions = ['synthetic']
    })
    const tracker = { labels: [] as string[], add: undefined as (() => void) | undefined }
    ;(globalThis as unknown as { spellingTest: typeof tracker }).spellingTest = tracker
    Menu.prototype.popup = function () {
      tracker.labels = this.items.map(item => item.label)
      tracker.add = () => { this.items.find(item => item.label === 'Add to dictionary')!.click() }
    }
  })
  await remote.getByRole('textbox', { name: 'Draft' }).fill('synthetci')
  await remote.getByRole('textbox', { name: 'Draft' }).click({ button: 'right' })
  await expect.poll(() => client!.evaluate(() => (globalThis as unknown as { spellingTest: { labels: string[] } }).spellingTest.labels)).toEqual(expect.arrayContaining(['synthetic', 'Add to dictionary']))
  await client!.evaluate(() => (globalThis as unknown as { spellingTest: { add: () => void } }).spellingTest.add())
  await expect.poll(() => client!.evaluate(async ({ webContents }) => webContents.getAllWebContents().find(page => page.getURL().startsWith('http:'))!.session.listWordsInSpellCheckerDictionary())).toContain('synthetci')
})

test('the real updater rejects corrupted bytes and downloads a verified retry without installing', async () => {
  await launch()
  let corrupted = true
  const bytes = Buffer.from('Entirely synthetic update payload; never an executable.')
  const digest = createHash('sha512').update(bytes).digest('base64')
  const feed = createServer((request, response) => {
    if (request.url?.split('?')[0]?.endsWith('.yml')) {
      const extension = request.url.includes('linux') ? 'AppImage' : 'exe'
      response.writeHead(200, { 'Content-Type': 'text/yaml' })
      response.end(`version: 99.0.0\nfiles:\n  - url: Synthetic.${extension}\n    sha512: ${digest}\n    size: ${bytes.length}\npath: Synthetic.${extension}\nsha512: ${digest}\nreleaseDate: '2026-01-01T00:00:00.000Z'\n`)
    } else {
      response.writeHead(200, { 'Content-Type': 'application/octet-stream' })
      response.end(corrupted ? Buffer.from('Corrupted synthetic payload') : bytes)
    }
  })
  await new Promise<void>(resolve => feed.listen(0, '127.0.0.1', resolve))
  try {
    const address = feed.address()
    if (!address || typeof address === 'string') throw new Error('Missing update feed')
    const setup = { url: `http://127.0.0.1:${address.port}`, profile }
    await client!.evaluate(async ({}, options) => {
      const { createRequire } = process.getBuiltinModule('module')
      const require = createRequire(`${process.cwd()}/package.json`)
      const { AppImageUpdater, NsisUpdater } = require('electron-updater') as typeof import('electron-updater')
      const { writeFile } = process.getBuiltinModule('fs/promises')
      const instance = process.platform === 'linux' ? new AppImageUpdater() : new NsisUpdater()
      const config = `${options.profile}/synthetic-update.yml`
      await writeFile(config, 'updaterCacheDirName: galaris-synthetic-update\n')
      if (process.platform === 'linux') {
        process.env.APPIMAGE = `${options.profile}/Synthetic-old.AppImage`
        await writeFile(process.env.APPIMAGE, 'Synthetic previous version')
      }
      instance.updateConfigPath = config
      instance.forceDevUpdateConfig = true
      instance.autoInstallOnAppQuit = false
      instance.disableDifferentialDownload = true
      instance.logger = null
      instance.setFeedURL({ provider: 'generic', url: options.url })
      const tracker = { instance, ready: 0, errors: [] as string[] }
      instance.on('update-downloaded', () => { tracker.ready++ })
      instance.on('error', error => tracker.errors.push(error.message))
      ;(globalThis as unknown as { updaterTest: typeof tracker }).updaterTest = tracker
    }, setup)
    const attempt = async () => client!.evaluate(async () => {
      const tracker = (globalThis as unknown as { updaterTest: { instance: import('electron-updater').AppUpdater; ready: number; errors: string[] } }).updaterTest
      try {
        const result = await tracker.instance.checkForUpdates()
        const files = await result?.downloadPromise
        return { ready: tracker.ready, errors: tracker.errors, files: files ?? [] }
      } catch { return { ready: tracker.ready, errors: tracker.errors, files: [] as string[] } }
    })
    const failed = await attempt()
    expect(failed.ready).toBe(0)
    expect(failed.errors.join(' ')).toMatch(/sha512|checksum/i)
    corrupted = false
    const success = await attempt()
    expect(success.ready).toBe(1)
    expect(success.files).toHaveLength(1)
    const contents = await client!.evaluate(async ({}, filename) => process.getBuiltinModule('fs/promises').readFile(filename, 'utf8'), success.files[0]!)
    expect(contents).toBe(bytes.toString())
    expect(await client!.evaluate(() => (globalThis as unknown as { updaterTest: { instance: { autoInstallOnAppQuit: boolean } } }).updaterTest.instance.autoInstallOnAppQuit)).toBe(false)
  } finally {
    feed.closeAllConnections()
    await new Promise<void>(resolve => feed.close(() => resolve()))
  }
})

test('ICS files open Agenda on launch and in the running instance', async () => {
  const file = path.join(profile, 'Invitation 1.ICS')
  const content = 'BEGIN:VCALENDAR\r\nSUMMARY:Meeting "A"\r\nEND:VCALENDAR'
  await writeFile(file, content)
  await openServer(await launch(true, {}, [file]))
  const calendars = () => client!.windows().filter(page => page.url() === origin + '/calendar')
  await expect.poll(() => calendars().length).toBe(1)
  await expect(calendars()[0]!).toHaveTitle('Invitation 1.ICS')
  expect(await calendars()[0]!.locator('input').evaluate(input => (input as HTMLInputElement).files![0]!.text())).toBe(content)
  await client!.evaluate(({ app }, file) => {
    app.emit('second-instance', {} as Electron.Event, ['galaris', file], '', {})
  }, new URL('file://' + file).href)
  await expect.poll(() => calendars().length).toBe(2)
  await expect(calendars()[1]!).toHaveTitle('Invitation 1.ICS')
})
