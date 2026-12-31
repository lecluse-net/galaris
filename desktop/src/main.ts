import { app, BrowserWindow, dialog, ipcMain, Menu, net, protocol, session } from 'electron'
import { AppImageUpdater, autoUpdater } from 'electron-updater'
import path from 'node:path'
import { readFile } from 'node:fs/promises'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { readServer, writeServer } from './preferences.ts'
import { partitionFor, remotePreferences, sameOrigin, serverOrigin } from './policy.ts'
import { Workspace, tabsURL } from './workspace.ts'
import { configureUpdates } from './updates.ts'
import { discoverDesktopUpdate } from './updateFeed.ts'
import type { DesktopState, Locale } from './contracts.ts'
import messages from '../renderer/messages.json'
import { writeFailure } from './diagnostics.ts'
import { DesktopMcpRelay } from './mcpRelay.ts'
import { ChatScreenChannel } from './chatScreen.ts'
import { ScreenPrompt } from './screenPrompt.ts'
import { DesktopSharing, type SharingError } from './vnc/sharing.ts'
import type { PrivateChat } from './vnc/chat.ts'

const launcherURL = 'galaris-desktop://launcher/index.html'
protocol.registerSchemesAsPrivileged([{ scheme: 'galaris-desktop', privileges: { standard: true, secure: true } }])
app.setName('Galaris')
app.setAppUserModelId('net.lecluse.galaris')
// Isolated test profiles are accepted only by unbundled development builds.
if (!app.isPackaged && process.env.GALARIS_DESKTOP_USER_DATA) app.setPath('userData', process.env.GALARIS_DESKTOP_USER_DATA)

let launcher: BrowserWindow
let remote: Workspace | undefined
let candidate: Workspace | undefined
let generation = 0
let quitting = false
let installing = false
let updatePromptPending = false
let state: DesktopState
let updates: ReturnType<typeof configureUpdates>
let interval: NodeJS.Timeout | undefined
let relay: DesktopMcpRelay
let chatScreen: ChatScreenChannel
const sharing = new DesktopSharing()
let sharingChat: PrivateChat | undefined
const wayland = () => process.platform === 'linux' && Boolean(process.env.XDG_SESSION_TYPE === 'wayland' || process.env.WAYLAND_DISPLAY)

function t(key: keyof typeof messages.en, parameters: Record<string, string> = {}): string {
  let value: string = messages[state?.locale ?? 'en'][key]
  for (const [name, replacement] of Object.entries(parameters)) value = value.replaceAll(`{${name}}`, replacement)
  return value
}
function broadcast(): void {
  if (launcher && !launcher.isDestroyed()) launcher.webContents.send('desktop:changed', state)
}
function showLauncher(): void {
  if (launcher.isDestroyed()) return
  launcher.show()
  launcher.focus()
  broadcast()
}
function showSettings(page: DesktopState['settingsPage']): void {
  state.settingsPage = page
  showLauncher()
}

async function getWorkspaceAccess(origin: string): Promise<string | null> {
  const contents = remote?.active
  if (!contents || contents.isDestroyed() || state.server !== origin || !sameOrigin(contents.getURL(), origin)) return null
  try {
    const token: unknown = await contents.executeJavaScriptInIsolatedWorld(1002, [{
      code: 'location.origin === ' + JSON.stringify(origin) + ' ? localStorage.getItem("access_token") : null'
    }])
    return state.server === origin && remote?.active === contents && !contents.isDestroyed()
      && sameOrigin(contents.getURL(), origin) && typeof token === 'string' && token.length <= 4096
      && /^[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+$/.test(token) ? token : null
  } catch { return null }
}
function recordFailure(stage: string, error: unknown): boolean {
  try { writeFailure(app.getPath('userData'), app.getVersion(), stage, error); return true } catch {
    if (state) { state.diagnosticsFailed = true; broadcast() }
    return false
  }
}
function cancel(): void {
  generation++
  const pending = candidate
  candidate = undefined
  pending?.destroy()
  state.connecting = false
  broadcast()
}

function authorize(event: Electron.IpcMainInvokeEvent, workspace = false): void {
  const contents = workspace ? [remote, candidate].find(item => item?.chrome.webContents === event.sender)?.chrome.webContents : launcher?.webContents
  if (!contents || event.sender !== contents || event.senderFrame !== contents.mainFrame || event.senderFrame.url !== (workspace ? tabsURL : launcherURL)) {
    throw new Error('Unauthorized desktop request')
  }
}

function configureSession(origin: string): Electron.Session {
  const ses = session.fromPartition(partitionFor(origin))
  chatScreen.install(ses, origin, contents => !quitting && !installing && remote?.origin === origin
    && remote.active === contents && (!sharing.control || sharing.ready))
  ses.setSpellCheckerEnabled(true)
  if (process.platform !== 'darwin') ses.setSpellCheckerLanguages(['fr', 'en-US'].filter(language => ses.availableSpellCheckerLanguages.includes(language)))
  // Replacing handlers prevents accumulation when the same server is reopened.
  const granted = new Set<string>()
  const pending = new Map<string, Promise<boolean>>()
  const allowed = new Map([['media', 'media'], ['notifications', 'notifications'], ['clipboard-read', 'clipboardRead']] as const)
  const standard = new Set(['clipboard-sanitized-write', 'fullscreen'])
  ses.setPermissionCheckHandler((contents, permission, requestingOrigin, details) => (
    Boolean(contents && sameOrigin(contents.getURL(), origin) && sameOrigin(requestingOrigin, origin)
      && details.isMainFrame && (standard.has(permission) || granted.has(permission)))
  ))
  ses.setPermissionRequestHandler((contents, permission, callback, details) => {
    if (!contents || !sameOrigin(contents.getURL(), origin) || !details.isMainFrame || !sameOrigin(details.requestingUrl, origin)) {
      callback(false)
      return
    }
    if (standard.has(permission)) { callback(true); return }
    const label = allowed.get(permission as 'media' | 'notifications' | 'clipboard-read')
    if (!label) { callback(false); return }
    if (granted.has(permission)) { callback(true); return }
    let request = pending.get(permission)
    if (!request) {
      const owner = BrowserWindow.fromWebContents(contents) ?? [remote, candidate].find(item => item?.owns(contents))?.window
      if (!owner) { callback(false); return }
      request = dialog.showMessageBox(owner, {
        type: 'question', title: t('permissionTitle'),
        message: t('permission', { origin, capability: t(label) }),
        buttons: [t('deny'), t('allow')], defaultId: 0, cancelId: 0, noLink: true
      }).then(result => {
        const accepted = result.response === 1 && !contents.isDestroyed() && sameOrigin(contents.getURL(), origin)
        if (accepted) granted.add(permission)
        return accepted
      }).catch(() => false).finally(() => pending.delete(permission))
      pending.set(permission, request)
    }
    void request.then(callback)
  })
  return ses
}

async function connect(input: unknown): Promise<void> {
  if (state.connecting || quitting || installing) return
  let origin: string
  try { origin = serverOrigin(input, !app.isPackaged) } catch {
    state.error = 'invalidServer'; broadcast(); return
  }
  state.error = ''
  state.connecting = true
  const attempt = ++generation
  broadcast()
  const window = new BrowserWindow({
    width: 1280, height: 900, minWidth: 480, minHeight: 480, show: false, title: 'Galaris', autoHideMenuBar: true,
    icon: app.isPackaged ? path.join(process.resourcesPath, 'icon.png') : path.join(__dirname, '../../front/public/pwa/icon-512.png'),
    webPreferences: { ...remotePreferences, session: launcher.webContents.session }
  })
  const win: Workspace = new Workspace(window, origin, configureSession(origin), t,
  () => { if (remote === win) { state.error = 'connectionFailed'; showLauncher() } },
  () => {
    if (remote === win) app.quit()
    else if (candidate === win) cancel()
  },
  { ...remotePreferences, session: launcher.webContents.session, preload: path.join(__dirname, 'preload.cjs') },
  wayland() ? (clicked: boolean) => {
    if (remote !== win) return
    const chat = win.chat
    if (sharingChat && (!chat || chat.contents !== sharingChat.contents || chat.room !== sharingChat.room || chat.agent !== sharingChat.agent)) {
      sharing.stop()
    } else if (clicked && chat && win.window.isFocused()) toggleSharing('manual')
    else buildMenu()
  } : undefined)
  candidate = win
  // A stalled DNS/TLS connection must remain cancellable and recover to the launcher.
  const timeout = setTimeout(() => {
    if (candidate !== win || attempt !== generation) return
    generation++
    candidate = undefined
    state.connecting = false
    state.error = 'connectionFailed'
    win.destroy()
    showLauncher()
  }, 30_000)
  try {
    await win.load()
    if (attempt !== generation || window.isDestroyed()) return
    if (remote && !remote.window.isDestroyed() && !await remote.close()) {
      if (attempt === generation) {
        candidate = undefined
        state.connecting = false
        state.error = 'unloadBlocked'
        showLauncher()
      }
      win.destroy()
      return
    }
    if (attempt !== generation || window.isDestroyed()) return
    // Commit the tiny preference atomically without yielding to a cancelled attempt.
    try { if (origin !== state.server) writeServer(app.getPath('userData'), origin) } catch {
      if (attempt === generation) state.error = 'saveFailed'
      throw new Error('saveFailed')
    }
    if (attempt !== generation || window.isDestroyed()) return
    remote = win
    candidate = undefined
    state.server = origin
    relay.activate(origin)
    buildMenu()
    state.connecting = false
    window.on('closed', () => {
      if (remote !== win) return
      remote = undefined
      buildMenu()
      if (quitting) { setImmediate(() => app.quit()); return }
      if (!installing && (launcher.isDestroyed() || !launcher.isVisible())) app.quit()
    })
    window.show()
    launcher.hide()
    openCalendars()
  } catch {
    if (attempt === generation) {
      if (!state.error) state.error = 'connectionFailed'
      state.connecting = false
      candidate = undefined
      showLauncher()
    }
    if (!window.isDestroyed()) win.destroy()
  } finally {
    clearTimeout(timeout)
    broadcast()
    offerUpdate()
  }
}

function toggleSharing(mode: 'observe' | 'manual' | 'agent'): void {
  if (mode === 'manual' && sharing.state === 'available') {
    sharing.startLocally()
    return
  }
  if (sharing.enabled) { sharing.stop(); return }
  if (!remote || quitting || installing || state.connecting) { buildMenu(); return }
  const chat = mode === 'observe' ? undefined : remote.chat
  const origin = remote.origin
  if (mode !== 'observe' && (!wayland() || !chat)) { buildMenu('shareDenied'); return }
  sharingChat = chat
  void sharing.start(remote.window, remote.origin, relay, getWorkspaceAccess,
    session.fromPartition('vnc'), buildMenu, chat ? {
      byAgent: mode === 'agent', bind: (auth, grant) => chatScreen.bind(chat, origin, auth, grant)
    } : undefined)
}

function sharingItems(connected: boolean, error: SharingError): Electron.MenuItemConstructorOptions[] {
  const items: Electron.MenuItemConstructorOptions[] = []
  if (error) {
    items.push({ id: 'vnc-error', label: t(error), enabled: false })
    if (error === 'shareDenied') {
      items.push({ label: t('mcpPermission'), enabled: false }, { label: t('vncRights'), enabled: false })
    }
    items.push({ type: 'separator' })
  }
  items.push(
    { id: 'vnc', type: 'checkbox', enabled: connected && !sharing.control, checked: sharing.state === 'on' && !sharing.control,
      label: t(sharing.state === 'starting' && !sharing.control ? 'vncStarting' : 'vncTitle'), click: () => toggleSharing('observe') },
    ...(wayland()
      ? [{ id: 'vnc-control', type: 'checkbox' as const, enabled: connected && Boolean(remote?.chat) && (!sharing.enabled || sharing.control),
        checked: sharing.state === 'on' && sharing.control, label: t(sharing.control && sharing.state === 'starting' ? 'vncStarting' : 'vncControl'),
        click: () => toggleSharing('manual') },
        { id: 'vnc-agent', type: 'checkbox' as const, label: t('vncAgent'),
          enabled: connected && Boolean(remote?.chat) && (!sharing.enabled || sharing.byAgent),
          checked: sharing.byAgent, click: () => toggleSharing('agent') }] : []),
  )
  if (!wayland() || !remote?.chat) items.push({ label: t('shareUnavailable'), enabled: false })
  return items
}

function buildMenu(error: SharingError = ''): void {
  const connected = Boolean(remote && !remote.window.isDestroyed())
  if (!sharing.enabled) sharingChat = undefined
  if (connected) remote?.setSharing(sharing.state, error)
  Menu.setApplicationMenu(Menu.buildFromTemplate([
    { label: t('appMenu'), submenu: [
      { label: t('changeServer'), accelerator: 'CmdOrCtrl+,', click: () => showSettings('server') },
      { label: t('mcpTitle'), click: () => showSettings('mcp') },
      { id: 'sharing-menu', label: t('sharingMenu'), submenu: sharingItems(connected, error) },
      { label: t('check'), click: () => { showSettings('server'); void updates.check() } },
      { type: 'separator' }, { label: t('quit'), accelerator: 'CmdOrCtrl+Q', click: () => app.quit() }
    ] },
    { role: 'editMenu' },
    { label: t('tabs'), submenu: [
      { label: t('newTab'), accelerator: 'CmdOrCtrl+T', click: () => { void remote?.open() } },
      { label: t('closeTab'), accelerator: 'CmdOrCtrl+W', click: () => remote?.closeTab() },
      { label: t('nextTab'), accelerator: 'Ctrl+Tab', click: () => remote?.cycle(1) },
      { label: t('previousTab'), accelerator: 'Ctrl+Shift+Tab', click: () => remote?.cycle(-1) }
    ] },
    { label: t('view'), submenu: [
      { label: t('reload'), accelerator: 'CmdOrCtrl+R', click: () => remote?.reload() },
      { label: t('back'), accelerator: 'Alt+Left', click: () => remote?.back() },
      { label: t('forward'), accelerator: 'Alt+Right', click: () => remote?.forward() },
      { label: t('resetZoom'), role: 'resetZoom' }, { label: t('zoomIn'), role: 'zoomIn' }, { label: t('zoomOut'), role: 'zoomOut' },
      { label: t('fullScreen'), role: 'togglefullscreen' }
    ] }
  ]))
}

async function start(): Promise<void> {
  const language = app.getLocale().split('-')[0]
  const locale: Locale = language === 'fr' || language === 'zh' ? language : 'en'
  state = {
    server: await readServer(app.getPath('userData'), !app.isPackaged), locale, version: app.getVersion(),
    settingsPage: 'server', error: '', connecting: false, diagnosticsFailed: false,
    update: { status: 'disabled', percent: 0, version: '' }
  }
  const localSession = session.fromPartition('launcher')
  const root = path.resolve(__dirname, '../dist')
  const localFile = (request: Request) => {
    const url = new URL(request.url)
    const file = path.resolve(root, `.${decodeURIComponent(url.pathname)}`)
    if (url.host !== 'launcher' || !file.startsWith(`${root}${path.sep}`)) return new Response(null, { status: 404 })
    return net.fetch(pathToFileURL(file).href)
  }
  localSession.protocol.handle('galaris-desktop', localFile)
  session.fromPartition('vnc').protocol.handle('galaris-desktop', localFile)
  launcher = new BrowserWindow({
    width: 720, height: 720, minWidth: 420, minHeight: 520, show: false, title: 'Galaris',
    webPreferences: { ...remotePreferences, session: localSession, preload: path.join(__dirname, 'preload.cjs') }
  })
  const screenPrompt = new ScreenPrompt(localSession, path.join(__dirname, 'preload.cjs'), locale, t('screenTitle'))
  chatScreen = new ChatScreenChannel((request, signal) => remote
    ? screenPrompt.open(remote.window, request, signal, t('screenTitle'))
    : Promise.resolve(null), sharing)
  relay = new DesktopMcpRelay(app.getPath('userData'), value => {
    if (!launcher.isDestroyed()) launcher.webContents.send('desktop:mcp-changed', value)
  })
  launcher.webContents.on('will-navigate', event => event.preventDefault())
  launcher.webContents.setWindowOpenHandler(() => ({ action: 'deny' }))
  launcher.on('close', event => {
    cancel()
    if (!quitting && remote && !remote.window.isDestroyed()) {
      event.preventDefault()
      launcher.hide()
      remote.window.show()
      remote.window.focus()
      remote.active?.focus()
    }
  })
  ipcMain.handle('desktop:state', event => { authorize(event, event.sender !== launcher.webContents); return state })
  ipcMain.handle('desktop:tabs', event => { authorize(event, true); return (remote?.chrome.webContents === event.sender ? remote : candidate)?.snapshot() })
  ipcMain.handle('desktop:new-tab', event => { authorize(event, true); void remote?.open() })
  ipcMain.handle('desktop:select-tab', (event, id: unknown) => { authorize(event, true); if (typeof id === 'number') remote?.select(id) })
  ipcMain.handle('desktop:close-tab', (event, id: unknown) => { authorize(event, true); if (typeof id === 'number') return remote?.closeTab(id) })
  ipcMain.handle('desktop:back', event => { authorize(event, true); remote?.back() })
  ipcMain.handle('desktop:forward', event => { authorize(event, true); remote?.forward() })
  ipcMain.handle('desktop:reload', event => { authorize(event, true); remote?.reload() })
  ipcMain.handle('desktop:show-menu', event => { authorize(event, true); remote?.showMenu() })
  ipcMain.handle('desktop:sharing-menu', event => {
    authorize(event, true)
    if (!remote || event.sender !== remote.chrome.webContents) return
    const bounds = remote.chrome.getBounds()
    Menu.getApplicationMenu()?.getMenuItemById('sharing-menu')?.submenu?.popup({
      window: remote.window, x: bounds.x + bounds.width - 1, y: bounds.height
    })
  })
  ipcMain.handle('desktop:stop-sharing', event => {
    authorize(event, true)
    if (event.sender === remote?.chrome.webContents) sharing.stop()
  })
  ipcMain.handle('desktop:connect', (event, server: unknown) => { authorize(event); return connect(server) })
  ipcMain.handle('desktop:cancel', event => { authorize(event); cancel() })
  ipcMain.handle('desktop:check-updates', event => { authorize(event); return updates.check() })
  ipcMain.handle('desktop:install-update', event => { authorize(event); return confirmInstall() })
  ipcMain.handle('desktop:mcp-open', event => { authorize(event); showSettings('mcp') })
  ipcMain.handle('desktop:mcp-close', event => {
    authorize(event)
    if (remote && !remote.window.isDestroyed()) launcher.close()
    else showSettings('server')
  })
  ipcMain.handle('desktop:mcp-state', event => { authorize(event); return relay.snapshot() })
  ipcMain.handle('desktop:mcp-discover', event => { authorize(event); return relay.discover() })
  ipcMain.handle('desktop:mcp-import', async event => {
    authorize(event)
    const result = await dialog.showOpenDialog(launcher, {
      title: t('mcpImport'), properties: ['openFile'], filters: [{ name: 'MCP', extensions: ['json', 'toml'] }]
    })
    if (!result.canceled && result.filePaths[0]) await relay.importFile(result.filePaths[0])
  })
  ipcMain.handle('desktop:mcp-share', (event, id: unknown, enabled: unknown) => {
    authorize(event)
    if (typeof id === 'string' && typeof enabled === 'boolean') return relay.setSharing(id, enabled, getWorkspaceAccess)
  })
  const enabled = app.isPackaged && (process.platform === 'win32' || (process.platform === 'linux' && Boolean(process.env.APPIMAGE)))
  // The shared Linux build directory can leave a Debian package marker inside the AppImage.
  const updater = enabled && process.platform === 'linux' ? new AppImageUpdater() : autoUpdater
  updater.logger = null
  const updateFailed = (error: unknown) => {
    recordFailure(`update:${state.update.status}`, error)
    if (state.update.status === 'ready') { state.error = 'updateFailed'; showLauncher() }
  }
  updates = configureUpdates(updater, enabled ? 'idle' : app.isPackaged ? 'manual' : 'disabled',
    () => discoverDesktopUpdate(app.getVersion(), net.fetch), update => {
      state.update = update; broadcast()
    }, () => { updatePromptPending = true; offerUpdate() }, updateFailed)
  buildMenu()
  await relay.load()
  await launcher.loadURL(launcherURL)
  if (state.server) await connect(state.server)
  else showLauncher()
  if (enabled && !quitting && !launcher.isDestroyed()) {
    void updates.check()
    interval = setInterval(() => { void updates.check() }, 6 * 60 * 60 * 1000)
    interval.unref()
  }
}

let prompting = false
function offerUpdate(): void {
  if (!updatePromptPending || state.connecting || quitting || launcher.isDestroyed()) return
  updatePromptPending = false
  void confirmInstall()
}
async function confirmInstall(): Promise<void> {
  if (prompting || state.connecting || quitting || launcher.isDestroyed() || state.update.status !== 'ready') return
  const workspace = remote
  const owner = launcher.isVisible() ? launcher : workspace?.window
  if (!owner || owner.isDestroyed()) return
  prompting = true
  try {
    const result = await dialog.showMessageBox(owner, {
      type: 'info', title: t('updates'), message: t('updateReady'),
      buttons: [t('later'), t('restart')], defaultId: 0, cancelId: 0, noLink: true
    })
    if (result.response !== 1 || quitting || state.connecting || remote !== workspace) return
    installing = true
    const closed = await workspace?.close()
    if (quitting) return
    if (closed === false && workspace) {
      if (workspace.window.isDestroyed()) return
      launcher.hide()
      workspace.window.show()
      workspace.window.focus()
      await dialog.showMessageBox(workspace.window, {
        type: 'warning', title: t('updates'), message: t('unloadBlocked'), buttons: [t('later')]
      })
      return
    }
    launcher.hide()
    updates.install()
  } catch (error) {
    recordFailure('update:restart', error)
    state.error = 'updateFailed'
    showLauncher()
  } finally {
    installing = false
    prompting = false
  }
}

async function quitWorkspace(workspace: Workspace): Promise<void> {
  quitting = true
  const { window } = workspace
  try {
    if (state.connecting) cancel()
    if (await workspace.close() || window.isDestroyed()) return
    if (window.isMinimized()) window.restore()
    window.focus()
    const { response } = await dialog.showMessageBox(window, {
      type: 'warning', title: t('quit'), message: t('quitUnsavedChanges'),
      buttons: [t('cancel'), t('quitWithoutSaving')], defaultId: 0, cancelId: 0, noLink: true
    })
    if (response === 1) workspace.destroy()
  } catch (error) {
    recordFailure('quit:confirmation', error)
  } finally {
    if (!window.isDestroyed()) quitting = false
  }
}

const pendingCalendars: string[] = []
function queueCalendars(args: string[], cwd: string) {
  for (const arg of args.slice(1)) {
    if (arg.startsWith('-')) continue
    try {
      const file = /^file:/i.test(arg) ? fileURLToPath(arg) : path.resolve(cwd, arg)
      if (path.extname(file).toLowerCase() === '.ics') pendingCalendars.push(file)
    } catch { /* Other launch arguments are not local files. */ }
  }
}

function openCalendars() {
  const workspace = remote
  if (!workspace || workspace.window.isDestroyed()) return
  for (const file of pendingCalendars.splice(0)) {
    void readFile(file, 'utf8').then(content => {
      if (workspace === remote) workspace.openCalendar(path.basename(file), content)
    }).catch(error => {
      dialog.showErrorBox(t('calendarError'), path.basename(file) + ' (' + error.code + ')')
    })
  }
}

if (!app.requestSingleInstanceLock()) app.quit()
else {
  queueCalendars(process.argv, process.cwd())
  app.on('second-instance', (_event, args, cwd) => {
    queueCalendars(args, cwd)
    openCalendars()
    const win = remote?.window ?? launcher
    if (!win || win.isDestroyed()) return
    if (win.isMinimized()) win.restore()
    win.show(); win.focus()
  })
  app.on('before-quit', event => {
    sharing.stop()
    if (remote && !remote.window.isDestroyed()) {
      event.preventDefault()
      if (!quitting) void quitWorkspace(remote)
      return
    }
    quitting = true
    clearInterval(interval)
    relay?.stop()
    chatScreen?.stop()
  })
  app.on('window-all-closed', () => app.quit())
  void app.whenReady().then(start).catch(error => {
    const stored = recordFailure('startup', error)
    dialog.showErrorBox('Galaris', `${t('startupFailed')}${stored ? '' : `\n${t('diagnosticsFailed')}`}`)
    app.quit()
  })
}
