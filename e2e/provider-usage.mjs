import { once } from 'node:events'
import { createServer } from 'node:http'
import { createServer as createHttpsServer } from 'node:https'
import { readFileSync } from 'node:fs'
import { fixtureClient } from './account.mjs'
import { test as base, expect } from '@playwright/test'

export { expect }

export const test = base.extend({
  upstream: async ({}, use) => {
    const db = fixtureClient()
    await db.connect()
    let used = 2500
    let status = 200
    let connected
    let codex
    const tls = createHttpsServer({
      key: readFileSync('/run/provider-private/server.key'),
      cert: readFileSync('/run/provider-private/server.pem'),
    }, (req, res) => {
      const path = req.url.split('?')[0]
      const bearer = req.headers.authorization
      function reply(body, code = status) {
        res.writeHead(code, { 'content-type': 'application/json' })
          .end(JSON.stringify(code === 200 ? body : { error: 'Synthetic upstream unavailable' }))
      }
      if (req.method !== 'GET') return reply({}, 405)
      if (req.headers.host === 'openrouter.ai') {
        if (path === '/api/v1/models') return reply({ data: [] }, 200)
        if (path === '/api/v1/key' && bearer === 'Bearer synthetic-e2e-inference-key')
          return reply({ data: { is_management_key: false, limit_remaining: 6 } })
        if (path === '/api/v1/credits' && bearer === 'Bearer synthetic-e2e-management-key')
          return reply({ data: { total_credits: 100, total_usage: 25 } })
      }
      if (req.headers.host === 'chatgpt.com' && bearer === 'Bearer synthetic-e2e-session') {
        if (path === '/backend-api/codex/models') return reply({ models: [] }, 200)
        if (path === '/backend-api/wham/usage') return reply({
          rate_limit: { primary_window: { used_percent: 37 }, secondary_window: { used_percent: 0 } },
          credits: { unlimited: false, balance: used },
        })
      }
      return reply({}, 401)
    })
    const server = createServer((req, res) => {
      const path = req.url.split('?')[0]
      function reply(body, code = 200) {
        res.writeHead(code, { 'content-type': 'application/json' }).end(JSON.stringify(body))
      }
      if (req.method !== 'GET') return reply({}, 405)
      // The isolated Chat survey ends before Playwright starts. Its two
      // model catalogues remain selectable on the initial provider page.
      if (path === '/v1/models') return reply({ data: [] })
      if (path.startsWith('/elevenlabs/')) {
        if (req.headers['xi-api-key'] !== 'synthetic-e2e-quota-key') return reply({}, 401)
        if (path === '/elevenlabs/v1/user/subscription') {
          return reply(status === 200 ? {
            character_count: used, character_limit: 10000, next_character_count_reset_unix: 2000000000,
          } : { detail: 'Synthetic upstream unavailable' }, status)
        }
        if (path === '/elevenlabs/v1/models') return reply([])
        if (path === '/elevenlabs/v2/voices') return reply({ voices: [], has_more: false })
      }
      if (path === '/fireworks/v1/models') {
        if (req.headers.authorization !== 'Bearer synthetic-e2e-fireworks-key') return reply({}, 401)
        return reply({ data: [] })
      }
      return reply({}, 404)
    })
    try {
      tls.listen(443, '0.0.0.0')
      await once(tls, 'listening')
      server.listen(9108, '0.0.0.0')
      await once(server, 'listening')
      const root = 'http://agent-ui:' + server.address().port
      await use({
        async connectCodex(id, owner) {
          const credentials = JSON.stringify({ access_token: 'synthetic-e2e-session', expires_at: Date.now() / 1000 + 3600 })
          const result = await db.query(`UPDATE llm_providers SET oauth_credentials=$1, is_active=true
            WHERE id=$2 AND user_id=$3 AND catalog_code='openai-chatgpt' AND oauth_credentials IS NULL
              AND current_database()='rust_test' AND current_user='rust_test'`, [credentials, id, owner])
          expect(result.rowCount).toBe(1)
          codex = { id, credentials }
        },
        async connect(code, id) {
          const url = `${root}/${code}/v1`
          const result = await db.query(`UPDATE llm_providers p SET base_url=$1
            FROM llm_providers original
            WHERE p.catalog_code=$2 AND p.id=$3 AND original.id=p.id
              AND current_database()='rust_test' AND current_user='rust_test'
            RETURNING original.base_url`, [url, code, id])
          expect(result.rowCount).toBe(1)
          connected = { id, url, original: result.rows[0].base_url }
        },
        usage(count, response = 200) {
          used = count
          status = response
        },
      })
    } finally {
      tls.close()
      tls.closeAllConnections()
      server.close()
      server.closeAllConnections()
      try {
        if (codex) {
          await db.query(`UPDATE llm_providers SET oauth_credentials=NULL, is_active=false
            WHERE id=$1 AND oauth_credentials=$2`, [codex.id, codex.credentials])
        }
        if (connected) {
          await db.query(`UPDATE llm_providers SET base_url=$1, is_active=false
            WHERE id=$2 AND base_url=$3`, [connected.original, connected.id, connected.url])
        }
      } finally {
        await db.end()
      }
    }
  },
})
