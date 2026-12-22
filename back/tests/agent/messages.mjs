// Catalogue refresh and token counting can run during a human wait.
// Neither is a generation or a turn in the simulated conversation.
export function replyModelMetadata(req, res, path) {
  let payload
  if (req.method === 'GET' && path === '/v1/models') {
    payload = { object: 'list', data: [] }
  } else if (req.method === 'POST' && path === '/v1/messages/count_tokens') {
    payload = { input_tokens: 7 }
  } else {
    return false
  }
  res.writeHead(200, { 'Content-Type': 'application/json' })
  res.end(JSON.stringify(payload))
  return true
}

// The isolated profile uses Messages for its standard model, including the
// embedded Work executor. Only the upstream response is synthetic.
export function replyMessages(response, model, delta, id) {
  const tool = delta.tool_calls?.[0]
  const events = [
    { type: 'message_start', message: { type: 'message', id, role: 'assistant', model,
      content: [], stop_reason: null, stop_sequence: null, usage: { input_tokens: 7, output_tokens: 0 } } },
    { type: 'content_block_start', index: 0, content_block: tool
      ? { type: 'tool_use', id: tool.id, name: tool.function.name, input: {} }
      : { type: 'text', text: '' } },
    { type: 'content_block_delta', index: 0, delta: tool
      ? { type: 'input_json_delta', partial_json: tool.function.arguments }
      : { type: 'text_delta', text: delta.content } },
    { type: 'content_block_stop', index: 0 },
    { type: 'message_delta', delta: { stop_reason: tool ? 'tool_use' : 'end_turn', stop_sequence: null },
      usage: { output_tokens: 3 } },
    { type: 'message_stop' },
  ]
  response.writeHead(200, { 'Content-Type': 'text/event-stream' })
  response.end(events.map(event => 'event: ' + event.type + '\ndata: ' + JSON.stringify(event) + '\n\n').join(''))
}
