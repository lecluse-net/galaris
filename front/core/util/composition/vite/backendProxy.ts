import type { ClientRequest, IncomingMessage } from 'node:http'
import type { ProxyOptions } from 'vite'

function forwarded(outgoing: ClientRequest, incoming: IncomingMessage) {
    // IDE authorization uses its scoped cookie, never the SPA bearer.
    if (outgoing.path.startsWith('/api/code/gateway/')) outgoing.removeHeader('authorization')
    outgoing.removeHeader('forwarded')
    outgoing.removeHeader('x-forwarded-for')
    if (incoming.socket.remoteAddress) {
        outgoing.setHeader('x-forwarded-for', incoming.socket.remoteAddress)
    }
}

function target(): ProxyOptions {
    return {
        target: process.env.GALARIS_ROLLOUT === '1' ? 'http://edge:8484' : 'http://back:8000',
        changeOrigin: false,
        ws: true,
        configure(proxy) {
            proxy.on('proxyReq', forwarded)
            proxy.on('proxyReqWs', forwarded)
        },
    }
}

// Vite upgrades WebSockets before Connect middleware. Keep both protocols
// on the same origin and send the original path directly to Rust.
export const backendProxy: Record<string, ProxyOptions> = {
    '/socket.io': target(),
    '/ws': target(),
    '/api': target(),
}
