import { createServer } from 'node:http'
import { answer, model, provider, question, requestId } from './journey.mjs'

const { hostname, port } = new URL(provider)
const state = { calls: 0, accepted: 0, completed: 0 }
let release
const released = new Promise(resolve => { release = resolve })

function send(response, status, value) {
  response.writeHead(status, { 'content-type': 'application/json' })
  response.end(JSON.stringify(value))
}

function stream() {
  const content = { type: 'output_text', text: answer }
  const item = { id: 'first-native-chat-answer', type: 'message', role: 'assistant', status: 'completed', content: [content] }
  const terminal = { id: requestId, object: 'response', status: 'completed', model, output: [item], usage: {
    input_tokens: 12, output_tokens: 3, total_tokens: 15, cost: '0.000023',
    input_tokens_details: { cached_tokens: 2, cache_write_tokens: 1 }, output_tokens_details: { reasoning_tokens: 1 },
  } }
  const position = { item_id: item.id, output_index: 0, content_index: 0 }
  return [
    { type: 'response.created', response: { ...terminal, status: 'in_progress', output: [], usage: null } },
    { type: 'response.output_item.added', output_index: 0, item: { ...item, status: 'in_progress', content: [] } },
    { type: 'response.content_part.added', ...position, part: { ...content, text: '' } },
    { type: 'response.output_text.delta', ...position, delta: answer },
    { type: 'response.output_text.done', ...position, text: answer },
    { type: 'response.content_part.done', ...position, part: content },
    { type: 'response.output_item.done', output_index: 0, item },
    { type: 'response.completed', response: terminal },
  ].map((event, sequence_number) => `data: ${JSON.stringify({ ...event, sequence_number })}\n\n`).join('')
}

async function handle(request, response) {
  if (request.method === 'GET' && request.url === '/fixture/state') {
    send(response, 200, state)
    return
  }
  if (request.method === 'POST' && request.url === '/fixture/release') {
    release()
    response.writeHead(204).end()
    return
  }
  state.calls++
  if (request.method !== 'POST' || request.url !== '/api/v1/responses') {
    send(response, 404, { error: 'Unexpected synthetic provider route' })
    return
  }
  if (state.calls !== 1) {
    send(response, 409, { error: 'Synthetic provider detected a duplicate request' })
    return
  }
  const bodyChunks = []
  let bytes = 0
  for await (const chunk of request) {
    bytes += chunk.length
    if (bytes > 256_000) {
      send(response, 413, { error: 'Synthetic provider body too large' })
      return
    }
    bodyChunks.push(chunk)
  }
  const body = JSON.parse(Buffer.concat(bodyChunks).toString('utf8'))
  const input = Array.isArray(body.input) && body.input.length === 1 ? body.input[0] : null
  if (request.headers.authorization !== 'Bearer synthetic-native-release-openrouter-key'
    || Object.keys(body).sort().join(',') !== 'input,instructions,model,reasoning,store,stream,temperature'
    || body.model !== model || body.stream !== true || body.store !== false || body.temperature !== 0
    || JSON.stringify(body.reasoning) !== '{"effort":"low"}' || !body.instructions?.trim()
    || !input || Object.keys(input).sort().join(',') !== 'content,role' || input.role !== 'user' || input.content !== question) {
    send(response, 422, { error: 'Unexpected synthetic provider request contract' })
    return
  }
  state.accepted++
  console.log(JSON.stringify({ event: 'accepted', requestId, model }))
  await released
  if (response.destroyed) return
  response.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-store' })
  response.end(stream(), () => {
    state.completed++
    console.log(JSON.stringify({ event: 'completed', requestId }))
  })
}

createServer((request, response) => {
  handle(request, response).catch(() => {
    if (!response.headersSent) send(response, 400, { error: 'Invalid synthetic provider request' })
    else response.destroy()
  })
}).listen(Number(port), hostname)
