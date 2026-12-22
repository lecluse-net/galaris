import { once } from 'node:events'
import { createServer } from 'node:http'
import { test as base, expect } from '@playwright/test'
import { fixtureClient, seedAccount } from './account.mjs'
import { replyMessages, replyModelMetadata } from './agent/messages.mjs'

export { expect }

async function seedProgressiveChat(workDriver = 'internal', workTools = false, plan = false, imageApproval = false) {
  const account = await seedAccount()
  const db = fixtureClient()
  await db.connect()
  try {
    // Shared skills and project lists carry revocable context. Output stays private until
    // authorization at completion. Use a plain text agent for live streaming.
    await db.query(`INSERT INTO agent_skills(agent_id,skill_id,active)
      SELECT $1,id,false FROM skills WHERE owner_agent_id IS NULL AND deleted_at IS NULL
      ON CONFLICT(agent_id,skill_id) DO UPDATE SET active=false`, [account.agent_id])
    await db.query(`UPDATE connections SET active=false WHERE agent_id=$1
      AND service_id=(SELECT id FROM services WHERE code='project')`, [account.agent_id])
    // Both Work drivers use the same internal driver for ordinary conversation.
    await db.query('UPDATE agents SET agent_driver=$2 WHERE id=$1', [account.agent_id, workDriver])
    if (workTools) await db.query(`INSERT INTO connections(service_id,agent_id,active)
      SELECT id,$1,true FROM services WHERE code='work'`, [account.agent_id])
    const { rows: [model] } = await db.query(`UPDATE llms
      SET cost_per_input_token=10, cost_per_output_token=20
      WHERE code='synthetic-dispatch' RETURNING id`)
    // An untracked, tool-free PLAN step uses the internal text driver, which
    // can interrupt a single generation without restarting its Work attempt.
    if (plan) await db.query(`WITH survey AS (
      INSERT INTO llm_profiles(code,label,created_at,updated_at,text_low_llm_id,text_standard_llm_id,text_high_llm_id)
      VALUES ($1,'Browser plan',now(),now(),$2,$2,$2) RETURNING id)
      UPDATE agents SET profile_id=survey.id FROM survey WHERE agents.id=$3`,
      ['browser-plan-' + account.agent_id, model.id, account.agent_id])
    if (imageApproval) {
      await db.query(`INSERT INTO connections(service_id,agent_id,active)
        SELECT id,$1,true FROM services WHERE code='multimedia'`, [account.agent_id])
      await db.query(`WITH provider AS (
          INSERT INTO llm_providers(name,provider_type,base_url,api_key)
          VALUES ($1,'openai_compatible','http://agent-ui:9108/v1','synthetic') RETURNING id
        ), model AS (
          INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,input_text,output_text,output_image)
          SELECT id,$1,'gpt-image-1','Synthetic draw','image_generation',true,false,true FROM provider RETURNING id
        ), profile AS (
          INSERT INTO llm_profiles(code,label,created_at,updated_at,text_low_llm_id,text_standard_llm_id,image_llm_id)
          SELECT $1,'Browser media',now(),now(),p.text_low_llm_id,p.text_standard_llm_id,model.id
          FROM llm_profiles p CROSS JOIN model WHERE p.code='synthetic-survey' RETURNING id
        ) UPDATE agents SET profile_id=profile.id FROM profile WHERE agents.id=$2`,
        ['browser-image-' + account.agent_id, account.agent_id])
    }
    return { ...account, model_id: model.id }
  } finally {
    await db.end()
  }
}

export async function chatRounds(room) {
  const db = fixtureClient()
  await db.connect()
  try {
    const { rows } = await db.query(
      'SELECT id, status, attempt_count FROM conversation_rounds WHERE room_id=$1 ORDER BY created_at DESC',
      [room],
    )
    return rows
  } finally {
    await db.end()
  }
}

// The browser runner shares agent-ui's network namespace. Its survey provider
// has finished before Playwright starts and each isolated stack has one worker.
export const test = base.extend({
  progressiveChat: async ({}, use, testInfo) => {
    const { promise: released, resolve: release } = Promise.withResolvers()
    const { promise: workReleased, resolve: finishWork } = Promise.withResolvers()
    let receiptReady = false
    let failure
    let calls = 0
    let expectedCalls = 1
    let interrupted = false
    let tool
    let review
    let inspectWork = false
    let imageApproval
    let images = 0
    let recoverWork = false
    let questions = []
    let submittedWork
    let guided = false
    let closed = false
    let executionCalls = 0
    function proposal(name, args) {
      return { tool_calls: [{ index: 0, id: 'synthetic-' + name, type: 'function',
        function: { name, arguments: JSON.stringify(args) } }] }
    }
    const server = createServer(async (req, res) => {
      try {
        const path = req.url.split('?')[0]
        if (replyModelMetadata(req, res, path)) return
        if (req.method !== 'POST') throw new Error(`Unexpected provider request: ${req.method} ${path}`)
        let size = 0
        const chunks = []
        for await (const chunk of req) {
          size += chunk.length
          if (size > 1024 * 1024) throw new Error('Oversized synthetic prompt')
          chunks.push(chunk)
        }
        const { model, stream, messages, tools = [] } = JSON.parse(Buffer.concat(chunks))
        if (path === '/v1/images/generations') {
          if (!imageApproval?.png || model !== 'gpt-image-1' || ++images !== 1) {
            throw new Error('Unapproved or duplicate image generation')
          }
          res.writeHead(200, { 'Content-Type': 'application/json' })
          return res.end(JSON.stringify({ data: [{ b64_json: imageApproval.png }],
            usage: { input_tokens: 11, output_tokens: 7, total_tokens: 18 } }))
        }
        if (stream !== true) throw new Error('Unexpected stream mode')
        const id = 'chatcmpl-browser-' + ++calls
        if (path === '/v1/messages' && tool === 'work_run' && model === 'claude-sonnet-4-6') {
          if (questions.some(({ answer }) => !JSON.stringify(messages).includes(answer))) {
            throw new Error('Work execution is missing an answer')
          }
          if (imageApproval) {
            const name = 'mcp__galaris__image_generate'
            const exposed = tools.some(item => item.name === name)
            if (++executionCalls === 1) {
              if (!exposed) throw new Error('Missing image tool')
              if (imageApproval.revokeRead && !tools.some(t => t.name === 'mcp__galaris__work_get')) {
                throw new Error('Missing independent Work read permission')
              }
              return replyMessages(res, model, proposal(name, { prompt: 'A green tile.', destination: 'file://' }), id)
            }
            const result = messages.at(-1).content.find(item => item.type === 'tool_result')
            const { allow, always } = imageApproval
            if (exposed !== (allow || !always)) throw new Error('Incorrect catalogue after the decision')
            const receipt = typeof result?.content === 'string' ? result.content : result?.content?.[0]?.text
            if (result?.tool_use_id !== 'synthetic-' + name || Boolean(result.is_error) === allow ||
              !receipt?.includes(allow ? 'file://' : 'declined')) {
              throw new Error('Wrong image receipt after the decision')
            }
            return replyMessages(res, model, { content: allow ? 'Illustration enregistrée.' : 'Génération refusée.' }, id)
          }
          if (inspectWork) {
            if (++executionCalls === 1) {
              const names = tools.map(item => item.name)
              const name = 'mcp__galaris__file_read'
              if (!names.includes(name)) throw new Error('Expected file_read, found ' + names)
              return replyMessages(res, model, proposal(name, { uri: 'document://00000000-0000-4000-8000-000000000398', selector: 'Bearer synthetic-work-secret' }), id)
            }
            receiptReady = true
            const result = messages.at(-1).content.find(item => item.type === 'tool_result')
            if (!result?.is_error || result.content !== 'Invalid Document request.') throw new Error('Expected failed Work tool receipt')
            await workReleased
          }
          return replyMessages(res, model, { content: 'Résultat durable du travail.' }, id)
        }
        if (path !== '/v1/chat/completions' || model !== 'synthetic-dispatch') throw new Error('Unexpected survey model')
        const frame = (delta, finish_reason = null, usage) => 'data: ' + JSON.stringify({
          id, object: 'chat.completion.chunk', created: 1, model,
          choices: [{ index: 0, delta, finish_reason }], usage,
        }) + '\n\n'
        const usage = { prompt_tokens: 11, completion_tokens: 5, total_tokens: 16 }
        const finish = (delta, reason = 'stop') => res.end(frame(delta) + frame({}, reason, usage) + 'data: [DONE]\n\n')
        const available = tools.map(item => item.function.name)
        if (tool && calls === 1 && !available.includes(tool)) throw new Error('Missing tool ' + tool + ' in ' + available)
        res.writeHead(200, { 'Content-Type': 'text/event-stream', 'x-request-id': id })
        if (review) {
          const last = messages.at(-1)
          if (last.role !== 'tool') {
            if (!JSON.stringify(last.content).includes(review)) throw new Error('Missing human review')
            return finish({ role: 'assistant', ...proposal('process_pending', {}) }, 'tool_calls')
          }
          const result = JSON.parse(last.content)
          if (last.tool_call_id === 'synthetic-process_pending') {
            if (result.items?.length !== 1 || result.items[0].outputs !== null || !available.includes('process_respond')) {
              throw new Error('Expected one untyped human review')
            }
            const { reference } = result.items[0]
            return finish({ role: 'assistant', ...proposal('process_respond', { reference, output: { text: review } }) }, 'tool_calls')
          }
          if (last.tool_call_id !== 'synthetic-process_respond' || !result.applied || !result.completed) {
            throw new Error('Expected the Process to accept one human reply')
          }
          return finish({ role: 'assistant', content: 'Votre réponse a été enregistrée.' })
        }
        if (tool && calls > 1) {
          if (recoverWork && available.includes('final_result')) {
            return finish({ role: 'assistant', ...proposal('final_result', {
              brief: { objective: '<p>Summarize the synthetic report.</p>' },
              steps: [{ label: 'Synthetic recovery step', objective: '<p>Review synthetic recovery evidence.</p>',
                requirement_ids: ['demand'], effort: 'standard', tools: [], steps: [], item_count: 1,
                item_work: 'substantial', collection: null }],
            }) }, 'tool_calls')
          }
          if (recoverWork && !available.length && messages.at(-1).role !== 'tool') {
            if (++executionCalls === 1) {
              res.on('close', () => { closed = true })
              res.flushHeaders()
              return
            }
            if (executionCalls === 2) guided = JSON.stringify(messages).includes('interrupted the previous generation')
            return finish({ role: 'assistant', content: 'Synthetic guided recovery completed.' })
          }
          if (tool === 'work_run' && available.includes('final_result')) {
            const prompt = JSON.stringify(messages.at(-1).content)
            const next = questions.find(({ answer }) => !prompt.includes(answer))
            return finish({ role: 'assistant', ...proposal('final_result', {
              route: 'EXEC', effort: 'standard', language: 'fr',
              ...next ? { organization: 'clarify', clarification_questions: [next.question] } : { organization: 'direct' },
            }) }, 'tool_calls')
          }
          const receipt = messages.at(-1)
          if (receipt.role !== 'tool' || receipt.tool_call_id !== 'synthetic-' + tool) throw new Error('Missing tool receipt')
          if (tool === 'work_run') {
            const result = JSON.parse(receipt.content)
            if (!result.created || !result.id) throw new Error('No Work was created')
            submittedWork = result.id
          }
          return finish({ role: 'assistant', content: 'Réponse progressive terminée.' })
        }
        res.write(frame({ role: 'assistant', content: 'Réponse progressive' }))
        await released
        if (tool) {
          const args = tool === 'work_list' ? {} : {
            label: 'Synthetic browser Work', objective: '<p>Summarize the synthetic report.</p>', mode: recoverWork ? 'plan' : 'exec',
          }
          return finish(proposal(tool, args), 'tool_calls')
        }
        if (interrupted) {
          res.end('data: {"error":{"code":"overloaded_error","message":"fixture provider interrupted"}}\n\n')
          return
        }
        finish({ content: ' terminée.' })
      } catch (error) {
        failure ??= error
        if (!res.headersSent) res.writeHead(400)
        res.end()
      }
    })
    server.listen(9108, '0.0.0.0')
    await once(server, 'listening')
    try {
      await use({
        seed: seedProgressiveChat,
        reviewProcess(text) {
          tool = 'process_pending'
          review = text
          expectedCalls = 3
        },
        get submittedWork() { return submittedWork },
        seedWithTool(name, { inspect = false, recover = false, clarify = [], image = false } = {}) {
          tool = name
          questions = clarify
          inspectWork = inspect
          recoverWork = recover
          imageApproval = image
          return seedProgressiveChat('internal', true, recover, image)
        },
        async revokeWorkRead(agent) {
          const db = fixtureClient()
          await db.connect()
          try {
            const result = await db.query(`INSERT INTO connection_function_state
                (connection_id,capability_kind,function_name,enabled,state)
              SELECT c.id,'tool','work_get',false,'disabled'
                FROM connections c JOIN services s ON s.id=c.service_id
                WHERE c.agent_id=$1 AND c.active AND s.code='work'
              ON CONFLICT ON CONSTRAINT uq_connection_function DO UPDATE SET enabled=false,state='disabled'`,
            [agent])
            expect(result.rowCount).toBe(1)
          } finally {
            await db.end()
          }
        },
        async executedWork(agent) {
          const db = fixtureClient()
          await db.connect()
          try {
            const { rows } = await db.query(`SELECT w.id work_id,w.status,w.attempt_count attempts,w.cancel_requested,
              count(c.id)::int calls FROM work w JOIN llm_calls c ON c.work_id=w.id AND c.purpose='agent.exec'
              WHERE w.agent_id=$1 GROUP BY w.id`, [agent])
            if (rows.length > 1) throw new Error('Expected only one executing Work')
            return { ...rows[0], closed, guided }
          } finally {
            await db.end()
          }
        },
        finishWork,
        get receiptReady() { return receiptReady },
        release(count = 1) {
          expectedCalls = count
          release()
        },
        interrupt() {
          interrupted = true
          release()
        },
      })
      if (failure) throw failure
      if (testInfo.status === testInfo.expectedStatus) {
        if (imageApproval) expect(images, 'physical image count').toBe(imageApproval.allow && !imageApproval.revokeRead ? 1 : 0)
        expect(calls, 'physical generation count').toBe(interrupted ? 2 : expectedCalls)
      }
    } finally {
      release()
      finishWork()
      const closed = once(server, 'close')
      server.close()
      server.closeAllConnections()
      await closed
    }
  },
})
