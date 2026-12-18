import { desktopCapturer, screen, type WebContents } from 'electron'

export function allowDisplayCapture(target: WebContents, url: string, signal: AbortSignal) {
  const session = target.session
  let requested = false
  const owns = (contents: WebContents | null) => !signal.aborted && !target.isDestroyed()
    && target === contents && contents.getURL() === url
  session.setPermissionCheckHandler((contents, kind, _origin, details) =>
    kind === 'display-capture' && details.isMainFrame && owns(contents))
  session.setPermissionRequestHandler((contents, kind, callback, details) =>
    callback(kind === 'display-capture' && details.isMainFrame && owns(contents)))
  session.setDisplayMediaRequestHandler((request, callback) => {
    if (requested || !owns(target) || request.frame !== target.mainFrame
      || !request.userGesture || request.audioRequested || !request.videoRequested) { callback(null); return }
    requested = true
    const portal = process.platform === 'linux'
      && (process.env.XDG_SESSION_TYPE === 'wayland' || Boolean(process.env.WAYLAND_DISPLAY))
    void desktopCapturer.getSources({ types: portal ? ['screen', 'window'] : ['screen'],
      thumbnailSize: { width: 0, height: 0 } }).then(sources => {
      if (signal.aborted || target.isDestroyed()) return
      const primary = String(screen.getPrimaryDisplay().id)
      const source = sources.length === 1 ? sources[0] : portal ? undefined : sources.find(s => s.display_id === primary)
      callback(source && owns(target) ? { video: source } : null)
    }, () => { if (!signal.aborted && !target.isDestroyed()) callback(null) })
  })
  signal.addEventListener('abort', () => {
    session.setDisplayMediaRequestHandler(null)
    session.setPermissionRequestHandler(null)
    session.setPermissionCheckHandler(null)
  }, { once: true })
}
