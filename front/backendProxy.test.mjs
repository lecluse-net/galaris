import assert from 'node:assert/strict'
import { EventEmitter } from 'node:events'
import test from 'node:test'
import { backendProxy } from './backendProxy.ts'

function outgoing(url, upgrade = false) {
    const key = Object.keys(backendProxy).find(prefix => url.startsWith(prefix))
    const route = backendProxy[key]
    const direct = process.env.GALARIS_API_SERVICE === 'back' ? 'http://back:8000' : 'http://backend:8000'
    assert.equal(route.target, process.env.GALARIS_ROLLOUT === '1' ? 'http://edge:8484' : direct)
    assert.equal(route.changeOrigin, false)
    if (upgrade) assert.equal(route.ws, true)
    const path = route.rewrite?.(url) ?? url
    assert.equal(path, url)
    const proxy = new EventEmitter()
    route.configure(proxy)
    const headers = new Headers({
        authorization: 'Bearer synthetic',
        cookie: 'ide=synthetic',
        forwarded: 'for=203.0.113.12',
        'x-forwarded-for': '203.0.113.12',
        'x-galaris-run-context': 'synthetic-context',
    })
    proxy.emit(upgrade ? 'proxyReqWs' : 'proxyReq', {
        path,
        removeHeader: name => headers.delete(name),
        setHeader: (name, value) => headers.set(name, value),
    }, { socket: { remoteAddress: '192.0.2.10' } })
    assert.equal(headers.get('forwarded'), null)
    assert.equal(headers.get('x-forwarded-for'), '192.0.2.10')
    return headers
}

test('the native backend receives original paths, credentials and managed contexts', () => {
    for (const url of [
        '/api/health/ready?probe=1',
        '/api/llm/openai/responses',
        '/api/profile/anthropic/v1/messages',
        '/api/chat/rooms/fixture/messages',
        '/api/chat/rooms/fixture/attachments',
        '/socket.io/?transport=polling',
        '/openapi.json',
    ]) {
        const headers = outgoing(url)
        assert.equal(headers.get('authorization'), 'Bearer synthetic')
        assert.equal(headers.get('x-galaris-run-context'), 'synthetic-context')
    }
})

test('WebSocket upgrades stay on Rust and IDE requests never forward the SPA bearer', () => {
    for (const url of ['/socket.io/?transport=websocket', '/ws/test', '/api/realtime']) {
        assert.equal(outgoing(url, true).get('authorization'), 'Bearer synthetic')
    }
    for (const upgrade of [false, true]) {
        const headers = outgoing('/api/code/gateway/fixture/editor/ws', upgrade)
        assert.equal(headers.get('authorization'), null)
        assert.equal(headers.get('cookie'), 'ide=synthetic')
    }
})
