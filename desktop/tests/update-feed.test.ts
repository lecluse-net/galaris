import { test } from 'node:test'
import assert from 'node:assert/strict'
import { discoverDesktopUpdate } from '../src/updateFeed.ts'

const release = (tag_name: string, extra = {}) => ({ draft: false, prerelease: false, tag_name, ...extra })

test('Desktop discovery compares stable namespaced tags numerically across release pages', async () => {
  const page1 = [
    release('desktop-0.4.9'),
    release('desktop-0.9.0', { draft: true }),
    release('desktop-1.0.0', { prerelease: true }),
    release('desktop-1.0.0-rc.2'),
    release('desktop-1.0.0+build.2'),
    release('desktop-0.04.12'),
    release('desktop-v1.2.3'),
    ...Array.from({ length: 93 }, (_, n) => release(`99.0.${n}`))
  ]
  const page2 = [release('desktop-0.4.10', { html_url: 'https://example.invalid/ignore-me' }), release('desktop-0.4.2')]
  const requests: string[] = []
  const found = await discoverDesktopUpdate('0.4.0', async (url, options) => {
    requests.push(url)
    assert.equal(options.redirect, 'error')
    assert.equal(options.credentials, 'omit')
    return Response.json(requests.length === 1 ? page1 : page2)
  })
  assert.deepEqual(requests, [1, 2].map(page => `https://api.github.com/repos/lecluse-net/galaris/releases?per_page=100&page=${page}`))
  assert.deepEqual(found, { version: '0.4.10', url: 'https://github.com/lecluse-net/galaris/releases/download/desktop-0.4.10/' })
})

test('a current build never falls back to a server, equal, lower or unstable release', async () => {
  const releases = [release('99.0.0'), release('desktop-0.4.1'), release('desktop-0.4.0'), release('desktop-0.4.2-beta.1')]
  assert.equal(await discoverDesktopUpdate('0.4.1', async () => Response.json(releases)), undefined)
})

test('API failure is distinguishable from no newer release', async () => {
  await assert.rejects(discoverDesktopUpdate('0.4.1', async () => new Response(null, { status: 503 })), /HTTP 503/)
  await assert.rejects(discoverDesktopUpdate('0.4.1', async () => Response.json({ message: 'invalid' })), /Invalid Desktop release listing/)
  await assert.rejects(discoverDesktopUpdate('0.4.1', async () => Response.json([{ tag_name: 'desktop-99.0.0' }])), /Invalid entry/)
})
