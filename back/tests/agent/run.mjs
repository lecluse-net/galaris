// Only the upstream Chat Completions and Messages APIs are simulated. The production
// server owns the dialogue, admission, approval, effect and continuations.
import assert from 'node:assert/strict'
import { once } from 'node:events'
import { readFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { exercise } from './browser.mjs'
import { replyMessages } from './messages.mjs'

function fixture() {
  try {
    return JSON.parse(readFileSync(0, 'utf8'))
  } catch {
    throw new Error('Invalid browser fixture')
  }
}

const reader = fixture()
const creation = { project_id: reader.project, title: 'Synthetic survey follow-up' }
const proposal = 'survey_proposal'
const work = 'Summarize the synthetic coastal survey.'
const context = 'Use one sentence for the coastal summary.'
let created

function tool(id, name, args) {
  return { tool_calls: [{ index: 0, id, type: 'function', function: { name, arguments: JSON.stringify(args) } }] }
}

const steps = [
  ['synthetic-dispatch', (messages, tools) => {
    const user = messages.at(-1)
    assert.equal(user.role, 'user')
    assert.ok(user.content.includes('Create a task in project ' + reader.project), 'missing task request')
    assert.ok(user.content.includes('galaris://task/' + reader.task), 'missing task context')
    assert.ok(tools.some(t => t.function.name === 'project_create'), 'creation unavailable')
    return tool(proposal, 'project_create', creation)
  }],
  ['synthetic-dispatch', messages => {
    const [assistant, receipt] = messages.slice(-2)
    assert.equal(assistant.role, 'assistant')
    assert.equal(assistant.tool_calls.length, 1)
    const [call] = assistant.tool_calls
    assert.equal(call.id, proposal)
    assert.equal(call.function.name, 'project_create')
    assert.deepEqual(JSON.parse(call.function.arguments), creation)
    assert.equal(receipt.role, 'tool')
    assert.equal(receipt.tool_call_id, proposal)
    created = JSON.parse(receipt.content).id
    assert.ok(Number.isSafeInteger(created) && created > 0 && created !== reader.task, 'missing project receipt')
    return { content: 'The synthetic task was created.' }
  }],
  ['claude-sonnet-4-6', (messages, tools) => {
    assert.ok(JSON.stringify(messages.at(-1).content).includes(work), 'missing Work objective')
    assert.equal(tools[0].name, 'final_result')
    return tool('prepare', 'final_result', { label: 'Coastal survey', objective: context, write_targets: [] })
  }],
  ['synthetic-dispatch', (messages, tools) => {
    assert.ok(messages.at(-1).content.includes(work), 'dispatcher lost the original request')
    assert.ok(tools[0].function.parameters.required.includes('route'), 'missing dispatcher schema')
    return tool('dispatch', 'final_result', {
      route: 'EXEC', effort: 'standard', organization: 'direct', language: 'en',
    })
  }],
  ['claude-sonnet-4-6', messages => {
    assert.ok(JSON.stringify(messages).includes(context), 'executor lost the prepared objective')
    return { content: 'The synthetic coastal survey is complete.' }
  }],
]

let count = 0
let failure
const server = createServer(async (request, response) => {
  try {
    assert.equal(request.method, 'POST')
    const path = request.url.split('?')[0]
    if (path === '/v1/messages/count_tokens') return response.end(JSON.stringify({ input_tokens: 7 }))
    const chunks = []
    let length = 0
    for await (const chunk of request) {
      length += chunk.length
      assert.ok(length <= 1024 * 1024, 'request exceeds 1 MiB')
      chunks.push(chunk)
    }
    const { model, stream, messages, tools = [] } = JSON.parse(Buffer.concat(chunks))
    assert.ok(count < steps.length, 'unexpected extra generation')
    const [expected, reply] = steps[count]
    assert.equal(model, expected)
    assert.equal(path, model === 'synthetic-dispatch' ? '/v1/chat/completions' : '/v1/messages')
    assert.equal(stream, true)
    const delta = reply(messages, tools)
    const id = 'synthetic-' + ++count
    if (path === '/v1/messages') return replyMessages(response, model, delta, id)
    const frame = (part, reason, usage) => 'data: ' + JSON.stringify({
      id, object: 'chat.completion.chunk', created: 1, model,
      choices: [{ index: 0, delta: part, finish_reason: reason }], usage,
    }) + '\n\n'
    response.writeHead(200, { 'Content-Type': 'text/event-stream' })
    response.write(frame({ role: 'assistant', ...delta }, null))
    response.end(frame({}, delta.tool_calls ? 'tool_calls' : 'stop', {
      prompt_tokens: 7, completion_tokens: 3, total_tokens: 10,
    }) + 'data: [DONE]\n\n')
  } catch {
    // Parser and assertion errors can include the raw request or tool arguments.
    failure ??= new Error('Rejected generation ' + (count + 1))
    response.writeHead(400).end()
  }
})

function check(expected) {
  if (failure) throw failure
  assert.equal(count, expected, 'physical generation count')
}

server.listen(9108, '0.0.0.0')
await once(server, 'listening')
let observed
try {
  observed = await exercise(reader, { check })
} catch (error) {
  throw failure ?? error
} finally {
  server.close()
  server.closeAllConnections()
  await once(server, 'close')
}
check(steps.length)
// Match the tool effect and browser deliveries to the same persisted rows.
console.log([created, observed.promptId, observed.answerId, observed.workId].join('|'))
