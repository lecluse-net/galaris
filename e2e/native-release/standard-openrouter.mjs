import { createServer } from 'node:http'
import { answer, model, provider, question, readAnswer, readQuestion, topicRequestId, topicTitle } from './journey.mjs'

const { hostname, port } = new URL(provider)
const decisionModel = 'typesafe/jev-1.13'
const readCall = 'standard-documentation-catalogue'
const state = { responseCalls: 0, decisionCalls: 0, topicCalls: 0, voiceCalls: 0, documentationReceipts: 0, unexpected: 0 }
let release
const released = new Promise(resolve => { release = resolve })

function send(response, status, value) {
  response.writeHead(status, { 'content-type': 'application/json' })
  response.end(JSON.stringify(value))
}

function refusal(response, stage) {
  state.unexpected++
  console.log(JSON.stringify({ event: 'rejected', stage }))
  send(response, 422, { error: 'Unexpected protocol at the synthetic OpenRouter boundary' })
}

function responseStream(response, id, item, usage = { input_tokens: 14, output_tokens: 6, total_tokens: 20, cost: '0.000024' }) {
  const outcome = { id, model, object: 'response', status: 'completed', output: [item], usage }
  const added = item.type === 'message' ? { ...item, content: [] } : { ...item, arguments: '' }
  const frames = [
    { type: 'response.created', response: { ...outcome, status: 'in_progress', output: [], usage: null } },
    { type: 'response.output_item.added', output_index: 0, item: { ...added, status: 'in_progress' } },
  ]
  if (item.type === 'message') {
    const [content] = item.content
    const position = { item_id: item.id, output_index: 0, content_index: 0 }
    frames.push(
      { type: 'response.content_part.added', ...position, part: { ...content, text: '' } },
      { type: 'response.output_text.delta', ...position, delta: content.text },
      { type: 'response.output_text.done', ...position, text: content.text },
      { type: 'response.content_part.done', ...position, part: content },
    )
  } else {
    const position = { item_id: item.id, output_index: 0 }
    frames.push(
      { type: 'response.function_call_arguments.delta', ...position, delta: item.arguments },
      { type: 'response.function_call_arguments.done', ...position, arguments: item.arguments },
    )
  }
  frames.push({ type: 'response.output_item.done', output_index: 0, item }, { type: 'response.completed', response: outcome })
  response.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-store' })
  response.end(frames.map((frame, sequence_number) => `data: ${JSON.stringify({ ...frame, sequence_number })}\n\n`).join(''))
}

function textItem(id, text) {
  return { type: 'message', id, role: 'assistant', status: 'completed', content: [{ type: 'output_text', text, annotations: [] }] }
}

function decisions(response, body) {
  const preferred = { continuity: 'none', process: 'none', language: 'en', dispatch: 'EXEC:standard', organization: 'direct' }
  if (body.model !== decisionModel || !body.state?.trim() || !body.questions || !Object.keys(body.questions).length) {
    return refusal(response, 'decision-envelope')
  }
  const answers = {}
  for (const [name, definition] of Object.entries(body.questions)) {
    const choice = preferred[name]
    if (!choice || definition.type !== 'choice' || !definition.instructions || !Object.hasOwn(definition.criteria ?? {}, choice)) {
      return refusal(response, 'decision-choice')
    }
    answers[name] = { type: 'choice', choice }
  }
  console.log(JSON.stringify({ event: 'decision', model: decisionModel, questions: Object.keys(answers).sort() }))
  send(response, 200, { id: `synthetic-standard-decision-${state.decisionCalls}`, model: decisionModel,
    answers, usage: { input_tokens: 14, output_tokens: 2, cost: 0.00001 } })
}

function publicText(body) {
  return Array.isArray(body.input) ? JSON.stringify(body.input.filter(item => item.role === 'user').at(-1)?.content ?? '') : ''
}

const schemaMarker = '\n\nReturn a JSON object matching this schema:\n'

function topicDraft(response, body, prompt) {
  if (++state.topicCalls !== 1) return refusal(response, 'duplicate-topic-classification')
  const [instruction, schemaText] = prompt.split(schemaMarker)
  const schema = JSON.parse(schemaText ?? '{}')
  const sourceLine = instruction.split('\n').find(line => line.startsWith('{"index":0,"current_message":true'))
  const source = JSON.parse(sourceLine ?? 'null')
  if (Object.keys(body).sort().join(',') !== 'input,model,reasoning,store,stream,temperature'
    || body.store !== false || body.temperature !== 0 || body.reasoning?.effort !== 'none'
    || body.input.length !== 2 || body.input[0].role !== 'system' || !body.input[0].content?.trim()
    || body.input[1].role !== 'user' || body.input[1].content !== prompt
    || !instruction.includes('Existing thematic dossiers (JSON):\n[]')
    || !instruction.includes('Creation stage:') || source?.role !== 'user' || source?.text !== question
    || schema.title !== '_TopicCreationDecision' || schema.type !== 'object' || schema.additionalProperties !== false
    || JSON.stringify(schema.required) !== '["title"]') {
    return refusal(response, 'topic-creation-envelope')
  }
  const draft = { title: ` ${topicTitle} `, description: ' Botany observed in an imaginary greenhouse. ',
    keywords: [' greenhouse ', 'botany', 'greenhouse'], confidence: 0.8, reason: ' The current message concerns plants. ' }
  console.log(JSON.stringify({ event: 'topic-creation', model: body.model, requestId: topicRequestId }))
  responseStream(response, topicRequestId, textItem('standard-topic-draft', JSON.stringify(draft)),
    { input_tokens: 41, output_tokens: 8, total_tokens: 49, cost: '0.000019' })
}

async function handle(request, response) {
  if (request.method === 'GET' && request.url === '/fixture/state') return send(response, 200, state)
  if (request.method === 'POST' && request.url === '/fixture/release') {
    release()
    return response.writeHead(204).end()
  }
  if (request.method !== 'POST' || request.headers.authorization !== 'Bearer synthetic-native-release-openrouter-key') {
    return refusal(response, 'transport')
  }
  const chunks = []
  let bytes = 0
  for await (const chunk of request) {
    bytes += chunk.length
    if (bytes > 1_000_000) return refusal(response, 'oversize')
    chunks.push(chunk)
  }
  const body = JSON.parse(Buffer.concat(chunks).toString('utf8'))
  if (/\/(audio|realtime)(\/|$)/.test(request.url) || body.modalities?.includes('audio') || body.audio) {
    state.voiceCalls++
    return refusal(response, 'voice-is-out-of-scope')
  }
  if (request.url === '/api/alpha/decisions') {
    state.decisionCalls++
    return decisions(response, body)
  }
  if (request.url !== '/api/v1/responses') return refusal(response, 'route')
  if (body.model !== model || body.stream !== true || !Array.isArray(body.input)) return refusal(response, 'responses-envelope')
  const topicPrompt = body.input.find(item => item.role === 'user' && typeof item.content === 'string'
    && (item.content.includes('Creation stage:') || item.content.includes('"_TopicCreationDecision"')))?.content
  if (topicPrompt) return topicDraft(response, body, topicPrompt)
  if (body.store !== false || body.reasoning?.effort !== 'low') return refusal(response, 'assistant-text-effort')
  const turn = ++state.responseCalls
  console.log(JSON.stringify({ event: 'responses', turn, model: body.model }))
  if (turn === 1 && publicText(body).includes(question)) {
    await released
    if (!response.destroyed) responseStream(response, 'standard-first-reply', textItem('direct-output', answer))
    return
  }
  if (turn === 2 && publicText(body).includes(readQuestion)) {
    const tool = body.tools?.find(tool => tool.type === 'function' && tool.name === 'documentation_catalog')
    if (!tool) return refusal(response, 'documentation-tool-not-advertised')
    return responseStream(response, 'standard-documentation-read', {
      type: 'function_call', id: 'tool-output', call_id: readCall, status: 'completed', name: tool.name, arguments: '{}',
    })
  }
  if (turn === 3) {
    const outputs = body.input.filter(item => item.type === 'function_call_output' && item.call_id === readCall)
    if (outputs.length !== 1) return refusal(response, 'missing-tool-result')
    const raw = JSON.parse(outputs[0].output)
    const result = raw.result ?? raw
    if (result.uri !== 'galaris://documentation/' || !(result.pages > 0)) return refusal(response, 'invalid-tool-result')
    state.documentationReceipts++
    return responseStream(response, 'standard-documentation-reply', textItem('documentation-output', readAnswer))
  }
  return refusal(response, 'unexpected-turn')
}

createServer((request, response) => {
  handle(request, response).catch(() => {
    if (!response.headersSent) refusal(response, 'malformed-json')
    else response.destroy()
  })
}).listen(Number(port), hostname)
