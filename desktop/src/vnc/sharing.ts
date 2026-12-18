import { WebContentsView, powerMonitor, type BrowserWindow, type Session } from 'electron'
import type { LocalMcpState } from '../contracts.ts'
import type { DesktopMcpRelay } from '../mcpRelay.ts'
import { remotePreferences } from '../policy.ts'
import { allowDisplayCapture } from './display.ts'
import { DesktopTools, type DesktopFrame } from './tools.ts'
import { imageGeometry, sameGeometry, type Geometry } from './geometry.ts'

export type SharingError = LocalMcpState['error'] | 'vncUnavailable'

export class DesktopSharing {
  private grant?: AbortController
  private current?: { origin: string; capture: () => Promise<DesktopFrame | null> }

  get enabled() { return Boolean(this.grant) }
  get active() { return Boolean(this.current) }
  stop() { this.grant?.abort() }

  chatCapture(origin: string, signal: AbortSignal): Promise<ArrayBuffer | null> | undefined {
    const current = this.current
    if (!this.grant) return
    if (!current || current.origin !== origin || signal.aborted) return Promise.resolve(null)
    return current.capture().then(frame => !signal.aborted && this.current === current && frame ? frame.image : null, () => null)
  }

  async start(window: BrowserWindow, origin: string,
    relay: DesktopMcpRelay, getAccess: (origin: string) => Promise<string | null>,
    session: Session, update: (error?: SharingError) => void) {
    if (this.grant || window.isDestroyed()) return
    const grant = new AbortController()
    this.grant = grant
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
      this.current = undefined
      update(failure)
    }, { once: true })
    update()
    try {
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
      if (signal.aborted) return
      void contents.executeJavaScript('window.streamEnded').then(stop, stop)
      // The native menu click is the only gesture that starts capture.
      await contents.executeJavaScript('window.startSharing()', true)
      if (signal.aborted) return
      const checked = (g: Geometry): Geometry => {
        signal.throwIfAborted()
        const expected = imageGeometry(g.sourceWidth, g.sourceHeight, g.generation)
        if (!sameGeometry(g, expected)) throw new Error('Invalid capture dimensions')
        return expected
      }
      let pending: Promise<DesktopFrame | null> | undefined
      const capture = (): Promise<DesktopFrame | null> => {
        signal.throwIfAborted()
        // A Chat request may already be encoding a frame presented before
        // this caller arrived. Share the bytes without claiming a new frame.
        if (pending) return pending.then(frame => frame && { ...frame, refreshed: false })
        pending = contents.executeJavaScript('window.captureFrame()').then((frame: DesktopFrame | null) => {
          signal.throwIfAborted()
          if (frame === null) return null
          if (typeof frame.refreshed !== 'boolean' || !(frame.image instanceof ArrayBuffer)
            || !frame.image.byteLength || frame.image.byteLength > 375_000) throw new Error('Invalid desktop frame')
          return { ...frame, geometry: checked(frame.geometry) }
        }).catch(error => { stop(); throw error }).finally(() => { pending = undefined })
        return pending
      }
      const desktop = new DesktopTools(signal, async () => ({
        geometry: async () => checked(await contents.executeJavaScript('window.desktopGeometry()')),
        capture, close() {}
      }), true)
      const error = await relay.shareDesktop(grant, getAccess, desktop)
      if (signal.aborted) return
      if (error) { failure = error; stop(); return }
      this.current = { origin, capture }
      update()
    } catch {
      if (signal.aborted) return
      failure = 'vncUnavailable'
      stop()
    }
  }
}
