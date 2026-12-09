import { test } from 'node:test'
import assert from 'node:assert/strict'
import { EventEmitter } from 'node:events'
import { configureUpdates } from '../src/updates.ts'
import type { DesktopState } from '../src/contracts.ts'

const feed = { version: '0.4.1', url: 'https://github.com/lecluse-net/galaris/releases/download/desktop-0.4.1/' }
const installer = process.platform === 'win32' ? 'Galaris-0.4.1-x64.exe' : 'Galaris-0.4.1-x86_64.AppImage'

class SyntheticUpdater extends EventEmitter {
  autoDownload = true
  autoInstallOnAppQuit = true
  allowPrerelease = true
  allowDowngrade = true
  disableWebInstaller = false
  checks = 0
  downloads = 0
  installs = 0
  version = feed.version
  installer = installer
  manifests: string[] = []
  download: () => Promise<void> = async () => { this.emit('update-downloaded', { version: this.version }) }
  setFeedURL(options: { provider: 'generic'; url: string }) { this.manifests.push(options.url) }
  async checkForUpdates() {
    this.checks++
    return { isUpdateAvailable: true, updateInfo: { version: this.version, files: [{ url: this.installer }] } }
  }
  async downloadUpdate() { this.downloads++; await this.download() }
  quitAndInstall() { this.installs++ }
}

function begin(
  updater: SyntheticUpdater,
  discover = async (): Promise<typeof feed | undefined> => feed,
  initial: 'idle' | 'disabled' | 'manual' = 'idle'
) {
  const states: DesktopState['update'][] = []
  const failures: unknown[] = []
  let ready = 0
  const control = configureUpdates(updater, initial, discover, value => states.push(value), () => { ready++ }, error => failures.push(error))
  return { control, failures, state: () => states.at(-1), ready: () => ready }
}

test('concurrent checks share discovery; a failed lookup can be retried', async () => {
  const updater = new SyntheticUpdater()
  let lookups = 0
  const outage = new Error('synthetic discovery outage')
  const { control, failures, state } = begin(updater, async () => {
    if (++lookups === 1) throw outage
    return feed
  })
  await Promise.all([control.check(), control.check(), control.check()])
  assert.equal(lookups, 1)
  assert.equal(updater.checks, 0)
  assert.equal(state()?.status, 'error')
  assert.deepEqual(failures, [outage])
  await control.check()
  assert.equal(lookups, 2)
  assert.equal(updater.checks, 1)
  assert.deepEqual(updater.manifests, [feed.url])
  assert.equal(state()?.status, 'ready')
})

test('no newer Desktop release means no channel manifest is fetched', async () => {
  const updater = new SyntheticUpdater()
  const { control, state } = begin(updater, async () => undefined)
  await control.check()
  assert.equal(state()?.status, 'current')
  assert.equal(updater.checks, 0)
  assert.deepEqual(updater.manifests, [])
})

test('cannot download a mismatched release version or an installer outside the release', async () => {
  const updater = new SyntheticUpdater()
  const { control, state } = begin(updater)
  updater.version = '99.0.0'
  await control.check()
  assert.equal(state()?.status, 'error')
  assert.equal(updater.downloads, 0)
  updater.version = feed.version
  updater.installer = `https://example.invalid/${installer}`
  await control.check()
  assert.equal(state()?.status, 'error')
  assert.equal(updater.downloads, 0)
  updater.installer = installer
  await control.check()
  assert.equal(state()?.status, 'ready')
  assert.equal(updater.downloads, 1)
})

test('an updater rejection is reported once and a failed download can be retried', async () => {
  const updater = new SyntheticUpdater()
  const { control, failures, state } = begin(updater)
  const download = updater.download
  const corruption = new Error('synthetic checksum failure')
  updater.download = async () => {
    updater.emit('download-progress', { percent: 40 })
    updater.emit('error', corruption)
    throw corruption
  }
  await control.check()
  assert.equal(state()?.status, 'error')
  assert.deepEqual(failures, [corruption])
  updater.download = download
  await control.check()
  assert.equal(updater.downloads, 2)
  assert.equal(state()?.status, 'ready')
  assert.equal(updater.installs, 0)
})

test('one verified download survives late events and requires explicit installation', async () => {
  const updater = new SyntheticUpdater()
  const { control, ready, state } = begin(updater)
  let startDownload!: () => void
  let finishDownload!: () => void
  const downloadStarted = new Promise<void>(resolve => { startDownload = resolve })
  const downloadFinished = new Promise<void>(resolve => { finishDownload = resolve })
  updater.download = async () => { startDownload(); await downloadFinished }
  control.install()
  assert.equal(updater.installs, 0)
  const check = control.check()
  await downloadStarted
  assert.equal(control.check(), check)
  updater.emit('download-progress', { percent: 50 })
  assert.equal(state()?.percent, 50)
  updater.emit('update-downloaded', { version: '99.0.0' })
  assert.equal(state()?.status, 'downloading')
  updater.emit('update-downloaded', { version: feed.version })
  finishDownload()
  await check
  updater.emit('update-downloaded', { version: feed.version })
  updater.emit('update-not-available')
  updater.emit('error', new Error('late error'))
  assert.equal(state()?.status, 'ready')
  assert.equal(ready(), 1)
  assert.equal(updater.installs, 0)
  assert.equal(updater.autoDownload, false)
  assert.equal(updater.autoInstallOnAppQuit, false)
  assert.equal(updater.allowPrerelease, false)
  assert.equal(updater.allowDowngrade, false)
  assert.equal(updater.disableWebInstaller, true)
  control.install()
  assert.equal(updater.installs, 1)
})

test('development and unmanaged packages do not check or install automatically', async () => {
  for (const status of ['disabled', 'manual'] as const) {
    const updater = new SyntheticUpdater()
    let lookups = 0
    const { control } = begin(updater, async () => { lookups++; return feed }, status)
    await control.check()
    updater.emit('update-downloaded', { version: feed.version })
    control.install()
    assert.equal(lookups, 0)
    assert.equal(updater.checks, 0)
    assert.equal(updater.installs, 0)
  }
})
