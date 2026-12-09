export interface DesktopUpdateFeed {
  version: string
  url: string
}

const repository = 'lecluse-net/galaris'
const stableVersion = '(0|[1-9][0-9]*)\\.(0|[1-9][0-9]*)\\.(0|[1-9][0-9]*)'
const versionPattern = new RegExp(`^${stableVersion}$`)
const tagPattern = new RegExp(`^desktop-${stableVersion}$`)
const releasesPerPage = 100

function compareVersions(left: string, right: string): number {
  const leftParts = left.split('.').map(BigInt)
  const rightParts = right.split('.').map(BigInt)
  for (const index of [0, 1, 2]) {
    const difference = leftParts[index]! - rightParts[index]!
    if (difference !== 0n) return difference > 0n ? 1 : -1
  }
  return 0
}

/** GitHub's latest endpoint is for the server. Desktop versions can appear on any page. */
export async function discoverDesktopUpdate(
  currentVersion: string,
  fetchReleases: (url: string, options: RequestInit) => Promise<Response> = fetch
): Promise<DesktopUpdateFeed | undefined> {
  if (!versionPattern.test(currentVersion)) throw new Error('Invalid installed Desktop version')
  const signal = AbortSignal.timeout(20_000)
  let latest = currentVersion
  for (let page = 1; ; page++) {
    const url = `https://api.github.com/repos/${repository}/releases?per_page=${releasesPerPage}&page=${page}`
    const response = await fetchReleases(url, {
      headers: { Accept: 'application/vnd.github+json' },
      cache: 'no-cache', credentials: 'omit', redirect: 'error', signal
    })
    if (!response.ok) throw new Error(`Desktop release discovery failed (HTTP ${response.status})`)
    const releases: unknown = await response.json()
    if (!Array.isArray(releases)) throw new Error('Invalid Desktop release listing')
    for (const entry of releases as unknown[]) {
      if (typeof entry !== 'object' || entry === null || !('tag_name' in entry) ||
        typeof entry.tag_name !== 'string' || !('draft' in entry) || typeof entry.draft !== 'boolean' ||
        !('prerelease' in entry) || typeof entry.prerelease !== 'boolean') {
        throw new Error('Invalid entry in Desktop release listing')
      }
      if (entry.draft || entry.prerelease || !tagPattern.test(entry.tag_name)) continue
      const version = entry.tag_name.slice('desktop-'.length)
      if (compareVersions(version, latest) > 0) latest = version
    }
    if (releases.length < releasesPerPage) break
  }
  if (latest === currentVersion) return undefined
  return { version: latest, url: `https://github.com/${repository}/releases/download/desktop-${latest}/` }
}
