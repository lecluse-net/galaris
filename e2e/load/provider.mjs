import { once } from 'node:events'
import { createServer } from 'node:http'
import { fixtureClient, seedAccount } from '../account.mjs'
import { replyMessages } from '../agent/messages.mjs'

export async function seed(role) {
  const account = await seedAccount()
  if (role === 'document') return account
  const db = fixtureClient()
  await db.connect()
  try {
    // Shared project and skill contexts buffer output until the final access check.
    // Plain Chat probes measure the first visible streamed text.
    await db.query(`INSERT INTO agent_skills(agent_id,skill_id,active)
      SELECT $1,id,false FROM skills WHERE owner_agent_id IS NULL AND deleted_at IS NULL
      ON CONFLICT(agent_id,skill_id) DO UPDATE SET active=false`, [account.agent_id])
    await db.query(`UPDATE connections SET active=false WHERE agent_id=$1
      AND service_id=(SELECT id FROM services WHERE code='project')`, [account.agent_id])
    if (role === 'mission') {
      const result = await db.query(`INSERT INTO connections(service_id,agent_id,active)
        SELECT id,$1,true FROM services WHERE code='work'`, [account.agent_id])
      if (result.rowCount !== 1) throw new Error('Missing Work service')
    }
    return account
  } finally {
    await db.end()
  }
}

function tool(id, name, args) {
  return { tool_calls: [{ index: 0, id, type: 'function', function: { name, arguments: JSON.stringify(args) } }] }
}

function completion(messages, tools) {
  if (tools[0]?.function.name === 'final_result' && tools[0].function.parameters.required.includes('route')) {
    return tool('dispatch', 'final_result', { route: 'EXEC', effort: 'standard', organization: 'direct', language: 'en' })
  }
  const last = messages.at(-1)
  if (last.role === 'tool') {
    const receipt = JSON.parse(last.content)
    if (!last.tool_call_id.startsWith('submit_') || !receipt.created || !receipt.queued) {
      throw new Error('Expected a new queued Work receipt')
    }
    return { content: 'Synthetic mission queued.' }
  }
  const prompt = Array.isArray(last.content) ? last.content.map(part => part.text).join('\n') : last.content
  if (prompt.includes('Synthetic load stop ')) return null
  const mission = prompt.match(/Synthetic load mission ([\da-f-]{36})/)
  if (mission) {
    if (!tools.some(t => t.function.name === 'work_run')) throw new Error('Chat did not offer work_run')
    return tool('submit_' + mission[1], 'work_run', {
      label: 'Synthetic mission', objective: '<p>Summarize synthetic sample ' + mission[1] + '.</p>', mode: 'exec',
    })
  }
  if (!prompt.includes('Synthetic load dialogue ') && !prompt.includes('Sonde de charge ')) {
    throw new Error('Unrecognized Chat load scenario')
  }
  return { content: 'Réponse progressive' }
}

export async function startProvider() {
  let failure
  let calls = 0
  const activityMessages = []
  const server = createServer(async (req, res) => {
    try {
      const path = req.url.split('?')[0]
      if (req.method !== 'POST') throw new Error('Expected POST')
      if (path === '/v1/messages/count_tokens') return res.end(JSON.stringify({ input_tokens: 7 }))
      const chunks = []
      let size = 0
      for await (const chunk of req) {
        size += chunk.length
        if (size > 1024 * 1024) throw new Error('Oversized load prompt')
        chunks.push(chunk)
      }
      const { model, stream, messages, tools = [] } = JSON.parse(Buffer.concat(chunks))
      const id = 'load-' + ++calls
      if (stream !== true) throw new Error('Expected streaming')
      if (path === '/v1/messages' && model === 'claude-sonnet-4-6') {
        const complete = tools.find(t => t.name?.endsWith('process_activity_complete'))
        if (complete && !messages.some(message => Array.isArray(message.content)
          && message.content.some(part => part.type === 'tool_result'))) {
          activityMessages.push(messages)
          return replyMessages(res, model, tool(id, complete.name, { output: {} }), id)
        }
        return replyMessages(res, model, { content: 'Synthetic mission complete.' }, id)
      }
      if (path !== '/v1/chat/completions' || model !== 'synthetic-dispatch') throw new Error('Unexpected load model')
      const delta = completion(messages, tools)
      const frame = (part, finish_reason = null, usage) => 'data: ' + JSON.stringify({
        id, object: 'chat.completion.chunk', created: 1, model,
        choices: [{ index: 0, delta: part, finish_reason }], usage,
      }) + '\n\n'
      res.writeHead(200, { 'Content-Type': 'text/event-stream' })
      // Leave stop requests open until the server cancels its upstream stream.
      if (!delta) return res.write(frame({ role: 'assistant', content: 'Synthetic partial response' }))
      res.write(frame({ role: 'assistant', ...delta }))
      if (delta.content === 'Réponse progressive') res.write(frame({ content: ' terminée.' }))
      res.end(frame({}, delta.tool_calls ? 'tool_calls' : 'stop', {
        prompt_tokens: 7, completion_tokens: 3, total_tokens: 10,
      }) + 'data: [DONE]\n\n')
    } catch (error) {
      if (req.aborted) return
      failure ??= error
      res.writeHead(400).end()
    }
  })
  server.listen(9108, '0.0.0.0')
  await once(server, 'listening')
  return {
    seed,
    activityMessages,
    async close() {
      const closed = once(server, 'close')
      server.close()
      server.closeAllConnections()
      await closed
      if (failure) throw failure
    },
  }
}
