import { createServer } from 'node:http'
import { randomUUID } from 'node:crypto'

const content = 'Réponse de démonstration Rust. Le fournisseur de ce pilote est simulé.'
const model = 'pilote-texte-local'
const usage = { prompt_tokens: 8, completion_tokens: 12, total_tokens: 20 }
function send(response, status, value) {
  response.writeHead(status, { 'content-type': 'application/json' }).end(JSON.stringify(value))
}
createServer(async (request, response) => {
  if (request.method === 'GET' && request.url === '/v1/models') {
    send(response, 200, { object: 'list', data: [{ id: model, object: 'model', owned_by: 'pilot' }] })
    return
  }
  if (request.method !== 'POST' || request.url !== '/v1/chat/completions') {
    send(response, 404, { error: { message: 'Route du fournisseur de démonstration inconnue.' } })
    return
  }
  try {
    const chunks = []
    let size = 0
    for await (const chunk of request) {
      size += chunk.length
      if (size > 1024 * 1024) {
        send(response, 413, { error: { message: 'Requête de démonstration trop grande.' } })
        return
      }
      chunks.push(chunk)
    }
    const body = JSON.parse(Buffer.concat(chunks).toString('utf8'))
    if (body.model !== model || !Array.isArray(body.messages)) {
      send(response, 400, { error: { message: 'Modèle de démonstration inconnu.' } })
      return
    }
    const base = { id: `chatcmpl-pilot-${randomUUID()}`, model, created: Math.floor(Date.now() / 1000) }
    if (body.stream === true) {
      response.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-cache' })
      const event = data => `data: ${JSON.stringify({ ...base, object: 'chat.completion.chunk', ...data })}\n\n`
      response.write(event({ choices: [{ index: 0, delta: { role: 'assistant', content }, finish_reason: null }] }))
      response.end(event({ choices: [{ index: 0, delta: {}, finish_reason: 'stop' }], usage }) + 'data: [DONE]\n\n')
    } else {
      send(response, 200, { ...base, object: 'chat.completion', usage,
        choices: [{ index: 0, message: { role: 'assistant', content }, finish_reason: 'stop' }] })
    }
  } catch {
    if (response.headersSent) response.end()
    else send(response, 400, { error: { message: 'Requête de démonstration invalide.' } })
  }
}).listen(8777, '0.0.0.0')
