import { expect } from '@playwright/test'

// The signed-in menu keeps its own portrait current on every page.
export const globalSubscriptions = ['chat.personal_message', 'chat.scope_changed', 'user_avatar.self']

export function observeSubscriptions(page) {
  let events = []
  let live = false
  const history = []
  const observePacket = frame => {
    if (!frame.startsWith('42')) return
    const [name, data] = JSON.parse(frame.slice(2))
    if (name === 'events.subscribe') {
      events = data.events.sort()
      history.push(events)
    }
  }
  // A proxy can require the HTTP fallback for the whole connection.
  page.on('request', request => {
    const url = new URL(request.url())
    if (url.pathname !== '/socket.io/' || url.searchParams.get('transport') !== 'polling'
      || request.method() !== 'POST') return
    for (const packet of (request.postData() ?? '').split('\x1e')) observePacket(packet)
  })
  page.on('websocket', socket => {
    if (!socket.url().includes('/socket.io/')) return
    // A direct connection receives the Socket.IO acknowledgement. When
    // polling was used first, Engine.IO sends packet 5 on upgrade instead.
    socket.on('framereceived', ({ payload }) => {
      if (typeof payload === 'string' && payload.startsWith('40')) live = true
    })
    socket.on('framesent', ({ payload }) => {
      const frame = String(payload)
      if (frame === '5') live = true
      observePacket(frame)
    })
  })
  const current = () => events
  current.ready = () => live
  current.history = () => history.slice()
  return current
}

export async function leaveLoadingDocument(page, id, subscriptions, background = globalSubscriptions) {
  const exactDocument = url => url.pathname === `/api/documents/${id}`
  let release
  const gate = new Promise(resolve => { release = resolve })
  let intercepted
  const ready = new Promise(resolve => { intercepted = resolve })
  await page.route(exactDocument, async route => {
    // Transport delay only. Neither the status nor bytes come from a mock.
    const response = await route.fetch()
    intercepted()
    await gate
    await route.fulfill({ response })
  }, { times: 1 })
  try {
    await page.goto(`/documents?document_id=${id}`)
    await ready
    await page.locator('a[href="/params"]').first().click()
    await expect.poll(subscriptions).toEqual(background)
    const subscriptionsBeforeRelease = subscriptions.history().length
    const response = page.waitForResponse(response => exactDocument(new URL(response.url())))
    release()
    const lateRead = await response
    expect(lateRead.ok()).toBe(true)
    await lateRead.finished()
    // Let Vue consume the released response before checking that it cannot
    // resurrect the abandoned screen's subscription.
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(resolve)))
    await expect.poll(subscriptions).toEqual(background)
    expect(subscriptions.history().slice(subscriptionsBeforeRelease).every(events =>
      JSON.stringify(events) === JSON.stringify(background))).toBe(true)
  } finally { release() }
}
