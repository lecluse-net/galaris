import { readFileSync } from 'node:fs'
import type { Plugin, ProxyOptions } from 'vite'

const prefix = '/__galaris_rust'

// Vite's proxy keys match URLs, not methods. Dispatch qualified requests
// to an internal proxy key before Vite's normal Python proxy middleware.
export function coexistProxy(): Plugin {
    return {
        name: 'galaris-coexist-proxy',
        configureServer(server) {
            const rules = readFileSync(new URL('./coexist-routes.conf', import.meta.url), 'utf8')
                .split('\n').map(line => line.trim())
                .filter(line => line && !line.startsWith('#'))
                .map(line => {
                    const match = /^"?~(\^\S+?\$)"? rust-backend:8000(\/[^;]+)?;$/.exec(line)
                    if (!match?.[1]) throw new Error(`Invalid coexistence route: ${line}`)
                    return { pattern: new RegExp(match[1]), upstreamPath: match[2] }
                })

            server.middlewares.use((request, response, next) => {
                const url = request.url ?? ''
                if (url.startsWith(prefix)) {
                    response.writeHead(404).end()
                    return
                }
                // Preserve the issuing worker's authority during coexistence.
                const managed = request.headers['x-galaris-run-context'] || request.headers['x-galaris-deep-context']
                if (managed && request.method === 'POST'
                    && /^\/api\/(profile|llm)\/(openai\/(chat\/completions|responses(\/compact)?)|anthropic\/v1\/messages)([?].*)?$/.test(url)) {
                    next()
                    return
                }
                const rule = rules.find(({ pattern }) => pattern.test(`${request.method}:${url}`))
                if (rule) request.url = prefix + (rule.upstreamPath ?? url)
                next()
            })
        },
    }
}

export const coexistProxyTarget: Record<string, ProxyOptions> = {
    [prefix]: {
        target: 'http://rust-backend:8000',
        changeOrigin: false,
        rewrite: url => url.slice(prefix.length),
        configure(proxy) {
            proxy.on('proxyReq', (outgoing, incoming) => {
                // The IDE launch token is scoped to its session. Never send the SPA bearer.
                if (outgoing.path.startsWith('/api/code/gateway/')) outgoing.removeHeader('authorization')
                outgoing.removeHeader('forwarded')
                outgoing.removeHeader('x-forwarded-for')
                if (incoming.socket.remoteAddress) {
                    outgoing.setHeader('x-forwarded-for', incoming.socket.remoteAddress)
                }
            })
        },
    },
}
