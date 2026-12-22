import { once } from 'node:events'
import { createServer } from 'node:http'
import { test as base, expect } from '@playwright/test'
import { fixtureClient, seedAccount } from './account.mjs'
import { replyMessages, replyModelMetadata } from './agent/messages.mjs'

const title = 'Synthetic briefing'
const initial = '<p>Initial content preserved.</p>'
const updated = initial + '<p>Background work contribution.</p>'

function tool(id, name, args) {
  return { tool_calls: [{ index: 0, id, type: 'function', function: { name, arguments: JSON.stringify(args) } }] }
}

export const test = base.extend({
  authorization: async ({}, use, testInfo) => {
    const account = await seedAccount()
    const db = fixtureClient()
    await db.connect()
    let failure
    const calls = []
    const server = createServer(async (req, res) => {
      try {
        const path = req.url.split('?')[0]
        if (replyModelMetadata(req, res, path)) return
        if (req.method !== 'POST') throw new Error(`Unexpected provider request: ${req.method} ${path}`)
        const chunks = []
        let length = 0
        for await (const chunk of req) {
          length += chunk.length
          if (length > 1024 * 1024) throw new Error('Oversized mission prompt')
          chunks.push(chunk)
        }
        const { model, messages, tools = [], stream } = JSON.parse(Buffer.concat(chunks))
        if (stream !== true) throw new Error('Expected streamed POST')
        calls.push(model)
        const id = 'document-' + calls.length
        if (path === '/v1/chat/completions' && tools[0]?.function.parameters.required.includes('route')) {
          const delta = tool('dispatch', 'final_result', {
            route: 'EXEC', effort: 'standard', organization: 'direct', language: 'fr',
          })
          const frame = (part, reason, usage) => 'data: ' + JSON.stringify({
            id, object: 'chat.completion.chunk', created: 1, model,
            choices: [{ index: 0, delta: part, finish_reason: reason }], usage,
          }) + '\n\n'
          res.writeHead(200, { 'Content-Type': 'text/event-stream' })
          res.write(frame({ role: 'assistant', ...delta }, null))
          return res.end(frame({}, 'tool_calls', {
            prompt_tokens: 7, completion_tokens: 3, total_tokens: 10,
          }) + 'data: [DONE]\n\n')
        }
        if (path !== '/v1/messages') throw new Error('Unexpected provider request')
        if (tools[0]?.name === 'final_result') {
          return replyMessages(res, model, tool('prepare', 'final_result', {
            label: title, objective: 'Create a briefing, then update it while preserving its original contents.', write_targets: [],
          }), id)
        }
        const result = messages.at(-1).content.find?.(part => part.type === 'tool_result')
        if (!result) {
          return replyMessages(res, model, tool('toolu_create', 'mcp__galaris__file_create', {
            path: 'document://', name: title, content: initial, encoding: 'utf-8',
          }), id)
        }
        const content = typeof result.content === 'string' ? result.content : result.content[0].text
        if (result.is_error) {
          if (!/^File .*declined/.test(content)) throw new Error('Expected an explicit file refusal')
          return replyMessages(res, model, { content: 'Action interdite' }, id)
        }
        const receipt = JSON.parse(content)
        if (result.tool_use_id === 'toolu_create') {
          if (receipt.state !== 'created' || !receipt.uri?.startsWith('document://')) throw new Error('Missing document URI')
          return replyMessages(res, model, tool('toolu_update', 'mcp__galaris__file_write', {
            uri: receipt.uri, expected_revision: 1, content: updated, encoding: 'utf-8',
          }), id)
        }
        if (result.tool_use_id !== 'toolu_update' || receipt.state !== 'written' || receipt.revision !== 2) {
          throw new Error('Missing document update receipt')
        }
        return replyMessages(res, model, { content: 'Document complété' }, id)
      } catch (error) {
        failure ??= error
        res.writeHead(400).end()
      }
    })
    const rows = async sql => (await db.query(sql, [account.agent_id])).rows
    const read = async () => ({
      calls: [...calls],
      approvals: await rows(`SELECT a.id,a.capability_name AS function,a.status,a.context_key AS context,
        a.interaction_id,i.room_id AS room FROM service_action_authorizations a
        LEFT JOIN messenger_interactions i ON i.id=a.interaction_id
        WHERE a.agent_id=$1 ORDER BY a.created_at`),
      work_items: await rows(`SELECT id,paused,lease_token IS NOT NULL AS leased,status,execution_result->>'result' AS result,
        data->'authorization_requests' AS requests FROM work WHERE agent_id=$1`),
      attempts: await rows(`SELECT a.status,a.finished_at IS NOT NULL AS finished,
        a.data#>>'{native_wait,request_id}' AS waiting FROM work_attempts a
        JOIN work w ON a.work_id=w.id WHERE w.agent_id=$1 ORDER BY a.attempt_number`),
      // The scheduler can create an unrelated goal tracking document for a new agent.
      documents: await rows(`SELECT 'document://'||id AS uri,revision,content FROM documents
        WHERE owner_agent_id=$1 AND NOT (metadata ? 'goal_document_kind')`),
      revisions: (await rows(`SELECT r.revision FROM document_revisions r JOIN documents d ON r.document_id=d.id
        WHERE d.owner_agent_id=$1 AND NOT (d.metadata ? 'goal_document_kind') ORDER BY r.revision`)).map(row => row.revision),
    })
    try {
      const grants = await db.query(`INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
        SELECT c.id,f.name,true,'ask' FROM connections c JOIN services s ON s.id=c.service_id
        CROSS JOIN (VALUES('file_create'),('file_write')) f(name)
        WHERE c.agent_id=$1 AND s.code='file_sharing' AND current_database()='rust_test'
        ON CONFLICT(connection_id,capability_kind,function_name) DO UPDATE SET enabled=true,state='ask'`, [account.agent_id])
      expect(grants.rowCount).toBe(2)
      server.listen(9108, '0.0.0.0')
      await once(server, 'listening')
      await use({ account, read })
      if (failure) throw failure
    } finally {
      server.close()
      try {
        await testInfo.attach('document-authorization-state', {
          body: JSON.stringify(await read()), contentType: 'application/json',
        })
      } finally { await db.end() }
    }
  },
})
