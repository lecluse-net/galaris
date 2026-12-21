import { randomUUID } from 'node:crypto'
import { expect } from '@playwright/test'
import { fixtureClient, loginAccount, seedAccount } from './account.mjs'

export async function offlineMailService() {
  const db = fixtureClient()
  await db.connect()
  try {
    const protocol = {
      settings: {
        imap_host: '127.0.0.1', imap_port: '1', imap_security: 'starttls',
        smtp_host: '127.0.0.1', smtp_port: '1', connect_timeout_s: '2', operation_timeout_s: '5',
      },
      param_map: {
        email_address: 'email', imap_username: 'email', imap_password: 'password',
        smtp_username: 'email', smtp_password: 'password', allowed_mailboxes: 'folders', approver_user_id: '',
      },
    }
    const schema = { params: { email: { type: 'string' }, password: { type: 'password' }, folders: { type: 'string' } } }
    const { rows } = await db.query(`INSERT INTO services(code,label,description,mail_config,connection_schema,can_disable)
      SELECT $1,'Offline test mailbox','',$2,$3,true
      WHERE current_database()='rust_test' AND current_user='rust_test' RETURNING id,code`,
    [`offline-mail-${randomUUID()}`, protocol, schema])
    return rows[0]
  } finally {
    await db.end()
  }
}

export async function mailAgent(page, request) {
  const account = await seedAccount()
  const service = await offlineMailService()
  const login = await loginAccount(request, account)
  expect(login.status()).toBe(200)
  const { access_token: token } = await login.json()
  const headers = { Authorization: `Bearer ${token}` }
  const created = await request.post('/api/connections', { headers, data: {
    service_id: service.id, agent_id: account.agent_id, active: true,
    params: { email: 'sender@example.test', password: 'synthetic-password' },
  } })
  expect(created.status(), await created.text()).toBe(201)
  const { id } = await created.json()
  await page.addInitScript(value => localStorage.setItem('access_token', value), token)
  return { ...account, headers, connection: id, service }
}

export async function requestMailConsent(db, request, agent, name, args) {
  const { rows: [actor] } = await db.query('SELECT code FROM agents WHERE id=$1', [agent.agent_id])
  const token = randomUUID()
  await db.query(`INSERT INTO agent_mcp_tokens(agent_id,token_encrypted,token_hash,enabled,hidden)
    VALUES($1,'synthetic-unused',encode(digest($2,'sha256'),'hex'),true,false)`, [agent.agent_id, token])
  const reply = await request.post(`/api/mcp/${actor.code}`, {
    headers: { Authorization: `Bearer ${token}`, Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2025-11-25' },
    data: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name, arguments: { service_code: agent.service.code, ...args } } },
  })
  expect(reply.status(), await reply.text()).toBe(200)
  const result = JSON.parse((await reply.text()).match(/^data: *(.*)$/m)[1])
  const authorization = result.result?._meta?.['galaris.authorization/v1']
  expect(authorization?.status, JSON.stringify(result.error ?? result.result?.content)).toBe('pending')
  return authorization.request_id
}
