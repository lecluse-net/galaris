import type { ControlScope, Observation } from './socket.ts'
import path from 'node:path'
import { app, WebContentsView, powerMonitor, type BrowserWindow, type Session } from 'electron'
import type { LocalMcpState } from '../contracts.ts'
import type { DesktopMcpRelay } from '../mcpRelay.ts'
import { remotePreferences } from '../policy.ts'
import { allowDisplayCapture } from './display.ts'
import { DesktopTools, type Desktop, type DesktopFrame } from './tools.ts'
import { waylandDesktop } from './wayland.ts'
import { imageGeometry, sameGeometry, type Geometry } from './geometry.ts'

export type SharingError = LocalMcpState['error'] | 'vncUnavailable' | 'vncControlUnavailable' | 'shareDenied'

export class DesktopSharing {
  private grant?: AbortController
  private controlling = false
  get control() { return this.controlling }
  private current?: { origin: string; observation: Observation; capture: () => Promise<DesktopFrame | null> }

  get enabled() { return Boolean(this.grant) }
  get active() { return Boolean(this.current) }
  stop() { this.grant?.abort() }

  observer(origin: string): Observation | undefined {
    return !this.controlling && this.current?.origin === origin ? this.current.observation : undefined
  }

  chatCapture(origin: string, signal: AbortSignal): Promise<ArrayBuffer | null> | undefined {
    const current = this.current
    if (!this.grant || this.controlling) return
    if (!current || current.origin !== origin || signal.aborted) return Promise.resolve(null)
    return current.capture().then(frame => !signal.aborted && this.current === current && frame ? frame.image : null, () => null)
  }

  async start(window: BrowserWindow, origin: string,
    relay: DesktopMcpRelay, getAccess: (origin: string) => Promise<string | null>,
    session: Session, update: (error?: SharingError) => void,
    bind?: (access: string, grant: AbortController) => ControlScope | null) {
    const control = Boolean(bind)
    if (this.grant || window.isDestroyed()) return
    const grant = new AbortController()
    this.grant = grant
    this.controlling = control
    const stop = () => grant.abort()
    const signal = grant.signal
    let failure: SharingError = ''
    window.once('closed', stop)
    powerMonitor.on('suspend', stop)
    powerMonitor.on('lock-screen', stop)
    signal.addEventListener('abort', () => {
      window.off('closed', stop)
      powerMonitor.off('suspend', stop)
      powerMonitor.off('lock-screen', stop)
      this.grant = undefined
      this.controlling = false
      this.current = undefined
      update(failure)
    }, { once: true })
    update()
    try {
      // Capture-only sharing still opens the picker directly from the menu.
      // Private control must first establish the agent's live Chat grant.
      let source = control ? undefined : await observation(session, signal, stop)
      signal.throwIfAborted()
      let pending: Promise<DesktopFrame | null> | undefined
      const capture = (request?: AbortSignal): Promise<DesktopFrame | null> => {
        signal.throwIfAborted()
        if (!source) throw new Error('Desktop not ready')
        // A Chat request may already be encoding a frame presented before
        // this caller arrived. Share the bytes without claiming a new frame.
        if (pending) return pending.then(frame => frame && { ...frame, refreshed: false })
        const clear = () => { if (pending === frameRequest) pending = undefined }
        const frameRequest = source.capture().then((frame: DesktopFrame | null) => {
          signal.throwIfAborted()
          if (frame === null) return null
          if (typeof frame.refreshed !== 'boolean' || !(frame.image instanceof ArrayBuffer)
            || !frame.image.byteLength || frame.image.byteLength > 375_000) throw new Error('Invalid desktop frame')
          return frame
        }).catch(error => { stop(); throw error }).finally(() => {
          request?.removeEventListener('abort', clear)
          clear()
        })
        pending = frameRequest
        request?.addEventListener('abort', clear, { once: true })
        return pending
      }
      let connected: Observation | undefined
      const error = await relay.shareDesktop(grant, getAccess, async (observation, owner) => {
        connected = observation
        if (bind) {
          if (signal.aborted || !owner || !/^[a-f0-9]{64}$/.test(owner)) return null
          source = await waylandDesktop(path.join(app.isPackaged ? process.resourcesPath : path.join(app.getAppPath(), 'dist-native'),
            'galaris-wayland'), signal, () => { failure = 'vncControlUnavailable'; stop() })
        }
        if (!source || signal.aborted) return null
        const desktop = { ...source, capture }
        return new DesktopTools(signal, async () => desktop, owner)
      }, bind)
      if (signal.aborted) return
      if (error) { failure = error; stop(); return }
      if (!connected) { stop(); return }
      this.current = { origin, observation: connected, capture }
      update()
    } catch {
      if (signal.aborted) return
      failure = control ? 'vncControlUnavailable' : 'vncUnavailable'
      stop()
    }
  }
}

async function observation(session: Session, signal: AbortSignal, stop: () => void): Promise<Desktop> {
  // This view owns the media track but is never mounted in a window.
  const view = new WebContentsView({
    webPreferences: { ...remotePreferences, session, backgroundThrottling: false }
  })
  const contents = view.webContents
  contents.once('destroyed', stop)
  contents.once('unresponsive', stop)
  contents.once('render-process-gone', stop)
  contents.on('will-navigate', event => event.preventDefault())
  contents.setWindowOpenHandler(() => ({ action: 'deny' }))
  const url = 'galaris-desktop://launcher/index.html?vnc'
  signal.addEventListener('abort', () => {
    if (!contents.isDestroyed()) view.webContents.close()
  }, { once: true })
  allowDisplayCapture(contents, url, signal)
  await contents.loadURL(url)
  signal.throwIfAborted()
  void contents.executeJavaScript('window.streamEnded').then(stop, stop)
  // The native menu click is the only gesture that starts capture.
  await contents.executeJavaScript('window.startSharing()', true)
  signal.throwIfAborted()
  const checked = (g: Geometry): Geometry => {
    signal.throwIfAborted()
    const expected = imageGeometry(g.sourceWidth, g.sourceHeight, g.generation)
    if (!sameGeometry(g, expected)) throw new Error('Invalid capture dimensions')
    return expected
  }
  return {
    geometry: async () => checked(await contents.executeJavaScript('window.desktopGeometry()')),
    async capture() {
      const frame: DesktopFrame | null = await contents.executeJavaScript('window.captureFrame()')
      return frame && { ...frame, geometry: checked(frame.geometry) }
    },
    close() {}
  }
}
