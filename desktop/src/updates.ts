import type { DesktopState } from './contracts.ts'
import type { DesktopUpdateFeed } from './updateFeed.ts'

interface UpdateManifest {
  version: string
  files: { url: string }[]
  path?: string
}

/** Boundary implemented by electron-updater; also usable with a synthetic update feed. */
export interface Updater {
  autoDownload: boolean
  autoInstallOnAppQuit: boolean
  allowPrerelease: boolean
  allowDowngrade: boolean
  disableWebInstaller: boolean
  on(event: 'error', listener: (error: Error) => void): unknown
  on(event: 'update-downloaded', listener: (info: { version: string }) => void): unknown
  on(event: 'download-progress', listener: (info: { percent: number }) => void): unknown
  setFeedURL(options: { provider: 'generic'; url: string; useMultipleRangeRequest: boolean }): void
  checkForUpdates(): Promise<{ isUpdateAvailable: boolean; updateInfo: UpdateManifest } | null>
  downloadUpdate(): Promise<unknown>
  quitAndInstall(): void
}

function verifyManifest(manifest: UpdateManifest, version: string): void {
  const windows = process.platform === 'win32'
  const installer = windows ? `Galaris-${version}-x64.exe` : `Galaris-${version}-x86_64.AppImage`
  const assets = windows ? [installer] : [installer, `Galaris-${version}-amd64.deb`]
  if (manifest.version !== version) throw new Error(`Update manifest does not match Desktop ${version}`)
  if (!manifest.files?.some(file => file.url === installer) || !manifest.files.every(file => assets.includes(file.url)) ||
      (manifest.path && !assets.includes(manifest.path))) {
    throw new Error(`Update manifest does not point to the installers for Desktop ${version}`)
  }
}

export function configureUpdates(
  updater: Updater,
  initial: 'idle' | 'disabled' | 'manual',
  discover: () => Promise<DesktopUpdateFeed | undefined>,
  changed: (update: DesktopState['update']) => void,
  ready: () => void,
  failed: (error: unknown) => void
) {
  let state: DesktopState['update'] = { status: initial, percent: 0, version: '' }
  let checking: Promise<void> | undefined
  let downloadingVersion: string | undefined
  let emittedError: Error | undefined
  const enabled = initial === 'idle'
  const set = (update: Partial<DesktopState['update']>) => {
    state = { ...state, ...update }
    changed({ ...state })
  }
  // Start downloads automatically only after the manifest matches the selected release.
  updater.autoDownload = false
  updater.autoInstallOnAppQuit = false
  updater.allowPrerelease = false
  updater.allowDowngrade = false
  updater.disableWebInstaller = true
  const errorState = (error: unknown) => {
    failed(error)
    if (state.status !== 'ready') set({ status: 'error' })
  }
  updater.on('download-progress', info => {
    if (state.status === 'downloading') set({ percent: Math.min(100, Math.max(0, info.percent)) })
  })
  updater.on('error', error => {
    emittedError = error
    errorState(error)
  })
  updater.on('update-downloaded', info => {
    if (state.status === 'ready' || (enabled && info.version !== downloadingVersion)) return
    set({ status: 'ready', percent: 100, version: info.version })
    ready()
  })
  changed({ ...state })
  return {
    check(): Promise<void> {
      if (!enabled || state.status === 'ready') return Promise.resolve()
      if (checking) return checking
      checking = Promise.resolve().then(async () => {
        set({ status: 'checking', percent: 0, version: '' })
        const feed = await discover()
        if (!feed) { set({ status: 'current' }); return }
        updater.setFeedURL({ provider: 'generic', url: feed.url, useMultipleRangeRequest: false })
        const result = await updater.checkForUpdates()
        if (!result) throw new Error('Desktop updater did not load the update manifest')
        verifyManifest(result.updateInfo, feed.version)
        if (!result.isUpdateAvailable) { set({ status: 'current' }); return }
        downloadingVersion = feed.version
        set({ status: 'downloading', version: feed.version })
        await updater.downloadUpdate()
        if (state.status !== 'ready') throw new Error('Desktop updater did not complete the selected download')
      }).catch(error => {
        if (emittedError === undefined || error !== emittedError) errorState(error)
      }).finally(() => {
        checking = undefined
        downloadingVersion = undefined
        emittedError = undefined
      })
      return checking
    },
    install(): void { if (enabled && state.status === 'ready') updater.quitAndInstall() }
  }
}
