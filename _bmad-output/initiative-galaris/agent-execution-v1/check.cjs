// From the repository root, with the development frontend running:
// dir=_bmad-output/initiative-galaris/agent-execution-v1
// jq -n --slurpfile schema "$dir/schema.json" --slurpfile examples "$dir/examples.json" \
//   '{schema:$schema[0],examples:$examples[0]}' | docker compose exec -T frontend node -e "$(cat "$dir/check.cjs")"
const assert = require('node:assert/strict')
const Ajv = require('ajv')
const { schema, examples } = JSON.parse(require('node:fs').readFileSync(0, 'utf8'))
const validate = new Ajv({ format: 'full', schemaId: 'auto' }).compile(schema)
const copy = value => JSON.parse(JSON.stringify(value))

let accepted = 0
let rejected = 0
function check(frame) {
  assert.ok(validate(frame), JSON.stringify(validate.errors))
  accepted++
}
function reject(frame, change) {
  const invalid = copy(frame)
  change(invalid)
  assert.equal(validate(invalid), false, JSON.stringify(invalid))
  rejected++
}

// These checks exercise the example traces, not a running harness.
for (const trace of Object.values(examples)) {
  const requests = new Map()
  const receipts = new Map()
  const streams = new Map()
  const cursors = new Set()
  const replies = {
    submit: 'admission', command: 'receipt', respond: 'receipt',
    get: 'snapshot', observe: 'event',
  }
  const decisions = new Map()
  const blocks = new Map()
  const submitted = trace[0]
  let execution
  for (const frame of trace) {
    check(frame)
    const { type, request_id: key, execution_id: target } = frame
    if (type === 'admission') {
      execution = target
      assert.equal(frame.level, submitted.level)
    }
    if (target) assert.equal(target, execution)
    if (replies[type]) {
      if (requests.has(key)) assert.deepEqual(frame, requests.get(key))
      requests.set(key, frame)
      if (frame.after) assert.ok(cursors.has(frame.after))
      continue
    }
    const request = requests.get(key)
    assert.ok(request)
    if (type !== 'error') assert.equal(type, replies[request.type])
    if (type === 'receipt') {
      assert.equal(frame.action, request.action ?? request.type)
      if (receipts.has(key)) assert.deepEqual(frame, receipts.get(key))
      receipts.set(key, frame)
    }
    if (frame.cursor) cursors.add(frame.cursor)
    const event = frame.event
    if (!event?.producer) continue
    const { level, call_id, attempt_id } = event.producer
    const stream = [level, call_id, attempt_id].join('/')
    assert.equal(level, submitted.level)
    if (level === 'agent_run') {
      assert.equal(event.producer.origin, submitted.origin)
      if (event.message?.kind === 'dispatch') decisions.set(stream, event.message.decision)
      if (event.kind === 'result') assert.deepEqual(event.result.dispatch, decisions.get(stream))
    }
    const message = event.message
    if (message?.kind === 'text') {
      const key = stream + '/' + message.block_id
      const prior = blocks.get(key)
      assert.ok(!prior?.complete)
      if (prior) assert.equal(prior.format, message.format)
      const text = message.mode === 'delta' ? (prior?.text ?? '') + message.text : message.text
      blocks.set(key, { ...message, text })
    }
    if (trace === examples.conversation && event.kind === 'result') {
      assert.equal(blocks.get(stream + '/answer').text, event.result.parts[0].text)
    }
    const previous = streams.get(stream)
    assert.notEqual(previous?.kind, 'result')
    assert.equal(event.sequence, (previous?.sequence ?? 0) + 1)
    streams.set(stream, event)
  }
  for (const last of streams.values()) assert.equal(last.kind, 'result')
}

const { approval, standalone } = examples
const submit = approval[0]
const wait = approval.find(x => x.event?.result?.outcome === 'waiting')
const respond = approval.find(x => x.type === 'respond')
const terminal = approval.find(x => x.event?.result?.outcome === 'completed')
const physical = standalone.find(x => x.event?.kind === 'result')
assert.equal(wait.event.result.waits[0].wait_id, respond.wait_id)
assert.equal(wait.event.producer.call_id, terminal.event.producer.call_id)
assert.notEqual(wait.event.producer.attempt_id, terminal.event.producer.attempt_id)
assert.equal(wait.event.result.waits[0].operation_id, terminal.event.result.effects[0].operation_id)
assert.equal(approval.filter(x => x.type === 'respond').length, 2)
assert.equal(approval.filter(x => x.type === 'receipt').length, 2)
reject(submit, x => { x.version = 2 })
reject(submit, x => { x.authority = 'admin' })
reject(submit, x => { x.request_id = 'invalid' })
reject(submit, x => { delete x.content.llm })
reject(submit, x => { delete x.content.tools })
reject(submit, x => { x.content.prompts.pop() })
reject(submit, x => { x.content.llm.id = 0 })
reject(submit, x => { x.limits.model_calls = -1 })
reject(respond, x => { delete x.expected_revision })
reject(respond, x => { x.answer.arguments = {} })
reject(respond, x => { x.answer.decision = 'maybe' })
reject(wait, x => { x.event.result.waits = [] })
reject(wait, x => { delete x.event.producer.attempt_id })
reject(wait, x => { x.event.sequence = 0 })
reject(terminal, x => { delete x.event.result.effects[0].receipt_ref })
reject(terminal, x => { x.event.result.usage.cost_usd = '0' })
reject(terminal, x => { x.event.result.outcome = 'failed' })
reject(physical, x => { x.event.result.effects = terminal.event.result.effects })
reject(physical, x => { delete x.event.result.model_id })
reject(standalone[0], x => { x.limits.tool_calls = 1 })
// Content availability is independent of tool proposals and technical completion.
reject(terminal, x => { x.event.result.waits = wait.event.result.waits })
reject(terminal, x => { x.event.result.completeness = 'none' })
reject(terminal, x => { delete x.event.result.parts })
reject(terminal, x => { x.event.result.effects = wait.event.result.effects })
reject(wait, x => { x.event.result.structured_output = false })
reject(physical, x => { x.event.result.completeness = 'none' })
reject(approval.find(x => x.type === 'snapshot'), x => {
  x.status.state = 'completed'
})
const proposalOnly = copy(physical)
delete proposalOnly.event.result.structured_output
proposalOnly.event.result.completeness = 'none'
proposalOnly.event.result.proposals = [approval.find(x => x.event?.message?.proposal).event.message.proposal]
check(proposalOnly)
const partial = copy(terminal)
Object.assign(partial.event.result, {
  outcome: 'failed', completeness: 'partial',
  problem: { code: 'deadline', message: 'Deadline reached.', recovery: 'none' },
})
check(partial)

const { work, conversation } = examples
const dispatch = trace => trace.find(x => x.event?.message?.kind === 'dispatch')
const conclusion = trace => trace.find(x => x.event?.kind === 'result')
reject(work[0], x => { x.content.llm = { id: 1 } })
reject(work[0], x => { delete x.agent_id })
reject(submit, x => { x.agent_id = 42 })
reject(dispatch(conversation), x => { x.event.message.decision.route = 'plan' })
reject(dispatch(work), x => { x.event.message.decision = { route: 'end', source: 'policy' } })
reject(dispatch(work), x => { x.event.producer = terminal.event.producer })
reject(conclusion(work), x => { delete x.event.result.dispatch })
reject(conclusion(conversation), x => { x.event.result.dispatch.route = 'plan' })
reject(physical, x => { x.event.result.dispatch = dispatch(work).event.message.decision })
reject(conversation.find(x => x.event?.message?.kind === 'text'), x => { delete x.event.message.format })
const noReply = copy(conclusion(conversation))
noReply.event.result.dispatch = { route: 'end', source: 'policy' }
noReply.event.result.completeness = 'none'
delete noReply.event.result.parts
check(noReply)
reject(conclusion(conversation), x => { x.event.result.dispatch = noReply.event.result.dispatch })
reject(terminal, x => { x.event.result.effects[0].status = 'unknown' })
console.log(`${accepted} valid frames, ${rejected} invalid frames rejected, ${Object.keys(examples).length} example traces checked`)
