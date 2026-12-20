import assert from 'node:assert/strict'
import test from 'node:test'
import * as vue from 'vue'
import { deferred, loadTypescript } from '../../test-support/load-typescript.mjs'
import { sessionReadCache } from '../../test-support/session-read-cache.mjs'

const connectionEvents = loadTypescript(new URL('../connection/contracts.ts', import.meta.url), {})
const settle = () => new Promise(resolve => setImmediate(resolve))

for (const domain of ['chat', 'mail']) {
  test(`${domain} availability waits for grants and rejects a late response after revocation`, async () => {
    const code = domain === 'chat' ? 'CHAT_ACCESS' : 'MAIL_ACCESS'
    const store = vue.reactive({ loaded: false, codes: [], hasPrivilege: value => store.codes.includes(value), hasAnyPrivilege: codes => codes.some(code => store.codes.includes(code)) })
    const pending = []
    const read = () => { const response = deferred(); pending.push(response); return response.promise }
    let token = 'synthetic-session'
    const window = new EventTarget()
    const api = { get: read }
    const dependencies = {
      vue,
      pinia: { getActivePinia: () => ({}) },
      '@/core/api': { __esModule: true, default: api, api, AUTH_TOKEN_CHANGED_EVENT: 'auth', getStoredAccessToken: () => token,
        sessionGeneration: () => token ? 'first' : 'signed-out' },
      '@/core/util/facade': sessionReadCache(window),
      '@/core/authorize': { privileges: { CHAT_ACCESS: 'CHAT_ACCESS', MAIL_ACCESS: 'MAIL_ACCESS' }, usePrivilegeStore: () => store },
      './contracts': connectionEvents,
    }
    const { chatService } = loadTypescript(new URL('./services/chatService.ts', import.meta.url), {
      ...dependencies, '@/app/agent/facade': { agentDialogueService: {} }, axios: { isAxiosError: () => false },
    })
    dependencies['./services/chatService'] = { chatService }
    dependencies['./services/mailService'] = loadTypescript(new URL('../connection/services/mailService.ts', import.meta.url), dependencies)
    const url = domain === 'chat' ? './availability.ts' : '../connection/availability.ts'
    const module = loadTypescript(new URL(url, import.meta.url), dependencies, { window })
    const visible = module[domain === 'chat' ? 'isChatNavigationVisible' : 'isMailNavigationVisible']
    visible()
    window.dispatchEvent(new Event('focus'))
    await settle()
    assert.equal(pending.length, 0)
    if (domain === 'chat') {
      // The direct page can finish reading its settings before the sidebar has
      // received the privileges for the same login.
      const opening = module.readChatStatus()
      await settle()
      pending[0].resolve({ data: { enabled: false, chat_enabled: false } })
      assert.equal((await opening).chat_enabled, false)
      store.codes = [code]
      store.loaded = true
      await settle()
      assert.equal(pending.length, 1, 'Confirming access does not repeat the successful page lookup')
      assert.equal(visible(), false)
      store.codes = []
      pending.length = 0
    }
    store.loaded = true
    await settle()
    assert.equal(pending.length, 0, 'A loaded role without the domain grant sends no request')
    store.codes = [code]
    await settle()
    assert.equal(pending.length, 1)
    store.codes = []
    pending[0].resolve({ data: { enabled: domain === 'mail' } })
    await settle()
    assert.equal(visible(), domain === 'chat', 'Revocation invalidates the pending activation state')
    store.codes = [code]
    window.dispatchEvent(new Event('focus'))
    window.dispatchEvent(new Event('online'))
    const pageStatus = domain === 'chat' ? chatService.status() : undefined
    await settle()
    assert.equal(pending.length, 2, 'Concurrent page and navigation probes share the read for this grant')
    token = 'renewed-token'
    window.dispatchEvent(new CustomEvent('auth', { detail: token }))
    pending[1].resolve({ data: { enabled: true } })
    if (pageStatus) assert.equal((await pageStatus).enabled, true)
    await settle()
    assert.equal(visible(), true, 'Ordinary token renewal keeps the authorized response')
    window.dispatchEvent(new Event('focus'))
    window.dispatchEvent(new Event('online'))
    await settle()
    assert.equal(pending.length, 3, 'A later recovery probes again, without retaining an old response')
    if (domain === 'mail') {
      window.dispatchEvent(new Event(connectionEvents.CONNECTIONS_CHANGED_EVENT))
      await settle()
      assert.equal(pending.length, 4)
      pending[3].resolve({ data: { enabled: false } })
      await settle()
      pending[2].resolve({ data: { enabled: true } })
      await settle()
      assert.equal(visible(), false, 'Removing a connection supersedes a pending probe')
    } else {
      pending[2].resolve({ data: { enabled: false } })
      await settle()
      assert.equal(visible(), false)
    }
    token = null
    window.dispatchEvent(new Event('auth'))
    store.codes = []
    window.dispatchEvent(new Event('online'))
    await settle()
    assert.equal(pending.length, domain === 'mail' ? 4 : 3, 'Logout and focus recovery do not probe a protected endpoint')
  })
}
