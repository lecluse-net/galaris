import { createServer } from 'node:http'

const transcripts = ['record blue petals', 'record blue petals in the laboratory.']
const calls = []
const snapshots = transcripts.map(() => Promise.withResolvers())

function json(response, value, status = 200) {
  response.writeHead(status, { 'content-type': 'application/json' })
  response.end(JSON.stringify(value))
}

async function handle(request, response) {
  if (request.method === 'GET' && request.url === '/fixture/ready') {
    json(response, { ready: true })
  } else if (request.method === 'GET' && request.url === '/fixture/state') {
    json(response, calls)
  } else if (request.method === 'POST' && /^\/fixture\/release\/[12]$/.test(request.url)) {
    snapshots[Number(request.url.at(-1)) - 1].resolve()
    response.writeHead(204)
    response.end()
  } else if (request.method === 'POST' && request.url === '/api/v1/audio/transcriptions') {
    const chunks = []
    let length = 0
    for await (const chunk of request) {
      length += chunk.length
      if (length > 2_000_000) return json(response, { error: 'Unexpected synthetic audio size' }, 413)
      chunks.push(chunk)
    }
    const body = JSON.parse(Buffer.concat(chunks).toString('utf8'))
    const audio = typeof body.input_audio?.data === 'string' ? Buffer.from(body.input_audio.data, 'base64') : Buffer.alloc(0)
    const index = calls.length
    calls.push({ model: body.model, language: body.language, format: body.input_audio?.format, bytes: audio.length })
    if (index >= snapshots.length || request.headers.authorization !== 'Bearer synthetic-goal-microphone-provider-key'
      || body.model !== 'openai/whisper-large-v3' || body.language !== 'en'
      || body.input_audio?.format !== 'webm' || audio.subarray(0, 4).toString('hex') !== '1a45dfa3') {
      return json(response, { error: 'Unexpected synthetic transcription request' }, 422)
    }
    await snapshots[index].promise
    response.setHeader('x-request-id', `synthetic-goal-microphone-${index + 1}`)
    json(response, { text: transcripts[index], echo: body.input_audio.data,
      usage: { prompt_tokens: 2, completion_tokens: 3, total_tokens: 5, input_audio: body.input_audio.data } })
  } else {
    json(response, { error: 'Unknown synthetic endpoint' }, 404)
  }
}

createServer((request, response) => {
  handle(request, response).catch(() => {
    if (!response.headersSent) json(response, { error: 'Synthetic fixture rejected a request' }, 400)
    else response.destroy()
  })
}).listen(19091, '127.0.0.1')
