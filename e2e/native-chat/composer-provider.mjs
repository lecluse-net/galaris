import { createServer } from 'node:http'
import { documentAttachment, png, sha256 } from './document-attachment-fixture.mjs'

const MODEL = 'gpt-4o-synthetic-browser-composer'
const withDocument = process.env.NATIVE_CHAT_PROFILE === 'document-attachment'
const ANSWER = withDocument ? documentAttachment.answer : 'The synthetic station recorded one blue petal.'
const PORT = 19090
const state = { calls: 0, model: null, toolCount: null }
let release
const allowed = new Promise(resolve => { release = resolve })

function json(response, value, status = 200) {
  response.writeHead(status, { 'content-type': 'application/json' })
  response.end(JSON.stringify(value))
}

function responseStream() {
  const content = { type: 'output_text', text: ANSWER }
  const message = {
    id: 'synthetic-browser-composer-message', type: 'message', role: 'assistant',
    status: 'completed', content: [content],
  }
  const terminal = {
    id: 'resp-synthetic-browser-composer', object: 'response', status: 'completed', model: MODEL,
    output: [message], usage: { input_tokens: 10, output_tokens: 7, total_tokens: 17 },
  }
  const position = { item_id: message.id, output_index: 0, content_index: 0 }
  return [
    { type: 'response.created', response: { ...terminal, status: 'in_progress', output: [], usage: null } },
    { type: 'response.output_item.added', output_index: 0, item: { ...message, status: 'in_progress', content: [] } },
    { type: 'response.content_part.added', ...position, part: { ...content, text: '' } },
    { type: 'response.output_text.delta', ...position, delta: ANSWER },
    { type: 'response.output_text.done', ...position, text: ANSWER },
    { type: 'response.content_part.done', ...position, part: content },
    { type: 'response.output_item.done', output_index: 0, item: message },
    { type: 'response.completed', response: terminal },
  ].map((event, sequence_number) => `data: ${JSON.stringify({ ...event, sequence_number })}\n\n`).join('')
}

function validDocumentImage(input) {
  if (!Array.isArray(input)) return false
  const images = input.flatMap(message => Array.isArray(message.content) ? message.content : [])
    .filter(part => part.type === 'input_image')
  const current = input.at(-1)
  const content = Array.isArray(current?.content) ? current.content : []
  const [text, image] = content
  const encoded = image?.type === 'input_image' && /^data:image\/png;base64,([A-Za-z0-9+/]+={0,2})$/.exec(image.image_url)?.[1]
  state.imageCount = images.length
  state.imageSha256 = encoded ? sha256(Buffer.from(encoded, 'base64')) : null
  return current?.role === 'user' && content.length === 2
    && text?.type === 'input_text' && text.text === documentAttachment.question
    && state.imageCount === 1 && state.imageSha256 === sha256(png)
}

async function handle(request, response) {
  if (request.method === 'GET' && request.url === '/fixture/ready') {
    json(response, { ready: true })
  } else if (request.method === 'GET' && request.url === '/fixture/state') {
    json(response, state)
  } else if (request.method === 'POST' && request.url === '/fixture/release') {
    release()
    response.writeHead(204)
    response.end()
  } else if (request.method === 'POST' && request.url === '/v1/responses') {
    const chunks = []
    let bytes = 0
    for await (const chunk of request) {
      bytes += chunk.length
      if (bytes > 256_000) {
        json(response, { error: 'Synthetic request too large' }, 413)
        return
      }
      chunks.push(chunk)
    }
    const body = JSON.parse(Buffer.concat(chunks).toString('utf8'))
    state.calls += 1
    state.model = body.model
    state.toolCount = body.tools?.length ?? 0
    if (body.model !== MODEL || body.stream !== true || body.store !== false || state.toolCount
      || (withDocument && !validDocumentImage(body.input))) {
      json(response, { error: 'Unexpected synthetic Composer request' }, 422)
      return
    }
    await allowed
    response.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-store' })
    response.end(responseStream())
  } else {
    json(response, { error: 'Unknown synthetic endpoint' }, 404)
  }
}

createServer((request, response) => {
  handle(request, response).catch(() => {
    if (!response.headersSent) json(response, { error: 'Synthetic fixture rejected a request' }, 400)
    else response.destroy()
  })
}).listen(PORT, '127.0.0.1')
