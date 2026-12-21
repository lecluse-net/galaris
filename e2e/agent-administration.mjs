import { createServer } from 'node:http'
import { once } from 'node:events'
import { randomUUID } from 'node:crypto'
import { expect } from '@playwright/test'
import { fixtureClient } from './account.mjs'

// Provision only the caller's synthetic account. All actions and decisions go
// through the public MCP transport and the signed-in user's ordinary API.
export async function setupAgentAdministration(request, headers, agent) {
  const db = fixtureClient()
  await db.connect()
  let caller
  try {
    const { rows } = await db.query(`WITH caller AS (
        SELECT id,code,user_id,title_id FROM agents WHERE id=$1 AND code LIKE 'browser-%'
      ), built_in AS (
        INSERT INTO connections(agent_id,service_id,active)
        SELECT caller.id,s.id,true FROM caller CROSS JOIN services s WHERE s.code='galaris'
      ), linked AS (
        INSERT INTO connections(agent_id,service_id,active,singleton_key)
        SELECT caller.id,s.id,true,0 FROM caller CROSS JOIN services s WHERE s.code='agent'
        RETURNING id
      ), scope AS (
        INSERT INTO connection_params(connection_id,param_name,param_value)
        SELECT id,'services.management_scope','all' FROM linked
      )
      SELECT caller.*,linked.id AS connection_id FROM caller CROSS JOIN linked`, [agent])
    expect(rows).toHaveLength(1)
    caller = rows[0]
  } finally {
    await db.end()
  }
  const issued = await request.post(`/api/agents/${agent}/mcp-tokens`, { headers, data: { label: 'Synthetic browser test' } })
  expect(issued.status()).toBe(201)
  const { token } = await issued.json()
  const invoke = async (name, args, meta = {}) => {
    const version = '2026-07-28'
    const response = await request.post(`/api/mcp/${caller.code}`, {
      headers: {
        Authorization: `Bearer ${token}`, Accept: 'application/json',
        'Mcp-Protocol-Version': version, 'Mcp-Method': 'tools/call', 'Mcp-Name': name,
      },
      data: { jsonrpc: '2.0', id: randomUUID(), method: 'tools/call', params: {
        name, arguments: args, _meta: {
          'io.modelcontextprotocol/protocolVersion': version,
          'io.modelcontextprotocol/clientCapabilities': {}, ...meta,
        },
      } },
    })
    expect(response.ok(), await response.text()).toBeTruthy()
    const { result, error } = await response.json()
    expect(error).toBeUndefined()
    return result
  }
  const invokeWithApproval = async (name, args) => {
    const pending = await invoke(name, args)
    const control = pending._meta?.['galaris.authorization/v1']
    if (!control) return pending
    expect(control.status).toBe('pending')
    const answer = await request.post(`/api/services/action-authorizations/${control.request_id}/answer`, {
      headers, data: { approved: true },
    })
    expect(answer.ok(), await answer.text()).toBeTruthy()
    return invoke(name, args, { 'galaris.authorization/v1': { continuation: control.continuation } })
  }
  return { ...caller, invoke, invokeWithApproval }
}

// Replace only the external image provider. The Rust server still selects the
// model, checks the delegation, resizes the PNG and publishes the saved JPEG.
export async function providePortraits(page, request, headers, agent, use) {
  const images = await page.evaluate(() => {
    const canvas = document.createElement('canvas')
    canvas.width = 800
    canvas.height = 500
    const context = canvas.getContext('2d')
    return ['blue', 'green'].map(color => {
      context.fillStyle = color
      context.fillRect(0, 0, canvas.width, canvas.height)
      return canvas.toDataURL('image/png').split(',')[1]
    })
  })
  const server = createServer(async (req, res) => {
    if (req.method !== 'POST' || req.url !== '/v1/images/generations'
      || req.headers.authorization !== 'Bearer synthetic-avatar-key') return res.writeHead(403).end()
    let raw = ''
    for await (const chunk of req.setEncoding('utf8')) raw += chunk
    const { model, prompt } = JSON.parse(raw)
    if (model !== 'gpt-image-1' || !prompt.includes('Lyra')) return res.writeHead(400).end()
    res.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify({
      data: [{ b64_json: images[prompt.includes('green backdrop') ? 1 : 0] }],
      usage: { input_tokens: 11, output_tokens: 7, total_tokens: 18 },
    }))
  })
  server.listen(0, '0.0.0.0')
  await once(server, 'listening')
  const db = fixtureClient()
  try {
    await db.connect()
    const { rows } = await db.query(`WITH provider AS (
      INSERT INTO llm_providers(name,base_url,api_key,provider_type)
      VALUES($1,$2,'synthetic-avatar-key','openai_compatible') RETURNING id
    ), model AS (
      INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,output_image,
        cost_per_input_token,cost_per_output_token)
      SELECT id,$1,'gpt-image-1','Synthetic portrait','image_generation',true,1,2 FROM provider RETURNING id
    ), profile AS (
      INSERT INTO llm_profiles(code,label,image_llm_id,created_at,updated_at)
      SELECT $1,$1,id,now(),now() FROM model RETURNING id
    )
    UPDATE agents SET profile_id=profile.id FROM profile WHERE agents.id=$3 AND agents.code LIKE 'browser-%'
    RETURNING profile.id, (SELECT id FROM provider) AS provider_id`,
    [`portrait-${agent}`, `http://agent-ui:${server.address().port}/v1`, agent])
    expect(rows).toHaveLength(1)
    const { id, provider_id } = rows[0]
    const profiles = await request.get('/api/llm-profiles', { headers })
    expect(profiles.ok()).toBeTruthy()
    const { current_profile_id } = await profiles.json()
    try {
      await use(id)
    } finally {
      if (current_profile_id) {
        const restored = await request.post(`/api/llm-profiles/${current_profile_id}/use`, { headers })
        expect(restored.ok(), await restored.text()).toBeTruthy()
      }
      await db.query('UPDATE llm_providers SET is_active=false WHERE id=$1', [provider_id])
    }
  } finally {
    server.close()
    await db.end()
  }
}
