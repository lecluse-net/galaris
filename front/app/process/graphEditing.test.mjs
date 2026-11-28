import assert from 'node:assert/strict'
import test from 'node:test'
import { loadTypescript } from '../../test-support/load-typescript.mjs'

const { createActivity, canAssignActivityActor, assignActivityActor, processingMode, insertActivity, connectActivities,
  canRemoveNode, renameLink, restoreLinkFlow,
  expandBranchWaits, collapseBranchWaits } = loadTypescript(new URL('./graphEditing.ts', import.meta.url), {
  './services/nativeProcessService': {},
})
const graph = { schema_version: 'galaris.bpmn/v2', nodes: [], flows: [], actors: [
  { id: 'ai', name: 'Synthetic AI', kind: 'agent' }, { id: 'person', name: 'Synthetic human', kind: 'human' },
] }

test('an instantiating Receive Task is a process entry with an editable continuation', () => {
  const start = { id: 'start', kind: 'start', config: {} }
  const receive = { id: 'receive', kind: 'receive_task', instantiate: true, config: {} }
  const end = { id: 'end', kind: 'end', config: {} }
  const workflow = { ...graph, token_semantics: 'bpmn', nodes: [start, receive, end] }
  assert.deepEqual(connectActivities(workflow, receive.id, end.id).flows.map(flow => [flow.source, flow.target]), [['receive', 'end']])
})

test('a new task uses a compatible agent and a new IF leaves its processing open', () => {
  const task = createActivity('task', graph, 'person')
  assert.equal(processingMode(task), 'ai')
  assert.equal(task.config.actor, '_launching_agent')
  const decision = createActivity('if', graph, 'person')
  assert.equal(decision.config.mode, undefined)
  assert.equal(decision.config.actor, 'person')
})

test('a direct event branch preserves its trigger, routing and called entry across conversion', () => {
  const choice = createActivity('event_choice', graph), destination = { ...createActivity('task', graph), kind: 'call' }
  const timer = createActivity('timer', graph)
  const direct = { id: 'branch', source: choice.id, target: destination.id, condition: null,
    called_start_event_id: 'scheduled', waypoints: [{ x: 300, y: 200 }, { x: 500, y: 200 }],
    branch_wait: { node: timer, continuation_id: 'continue_after_time' } }
  const draft = { ...graph, nodes: [choice, destination], flows: [direct] }
  const encoded = JSON.parse(JSON.stringify(expandBranchWaits(draft)))
  assert.deepEqual(encoded.flows.map(flow => [flow.source, flow.target]), [[choice.id, timer.id], [timer.id, destination.id]])
  assert.deepEqual(collapseBranchWaits(encoded), draft)
})

test('moving an activity preserves its execution type, instructions and variable bindings', () => {
  for (const [kind, config] of [['task', { ai_mode: 'llm' }], ['if', { mode: 'ai', ai_mode: 'llm' }]]) {
    const activity = createActivity(kind, graph, 'ai')
    Object.assign(activity.config, config)
    const node = { ...activity, inputs: ['source'], outputs: activity.kind === 'if' ? [] : ['result'] }
    for (const actor of ['person', '_launching_agent', 'ai']) {
      const moved = assignActivityActor(node, actor, graph)
      assert.deepEqual(moved, { ...node, config: { ...node.config, actor } })
      assert.equal(processingMode(moved), processingMode(node))
    }
  }
  for (const [kind, forbidden] of [['task', 'person'], ['human_task', 'ai']]) {
    const node = createActivity(kind, graph)
    assert.equal(assignActivityActor(node, forbidden, graph), node)
    if (kind === 'human_task') assert.equal(assignActivityActor(node, '', graph), node)
  }
})

test('relative actors fill new tasks and automatic work needs no actor', () => {
  const task = createActivity('task', graph)
  assert.equal(task.config.actor, '_launching_agent')
  assert.equal(createActivity('human_task', graph).config.actor, '_conversation_participant')
  assert.equal(canAssignActivityActor(task, '_agent_manager', graph), false)
  for (const kind of ['python', 'code', 'program', 'rest', 'tool_call']) {
    const node = createActivity(kind, graph, 'ai')
    assert.equal(node.config.actor, undefined)
    assert.equal(assignActivityActor(node, 'ai', graph), node)
  }
})

test('a called start follows the new incoming flow if an activity is inserted before the call', () => {
  const source = createActivity('if', graph), call = createActivity('call', graph)
  source.config.mode = 'code'
  const flow = { id: 'call_path', source: source.id, target: call.id, condition: 'decision', called_start_event_id: 'alternate_start' }
  const { graph: edited, id } = insertActivity({ ...graph, token_semantics: 'bpmn', nodes: [source, call], flows: [flow] },
    call.id, 'input', 'code')
  assert.equal(edited.flows.find(link => link.target === id).called_start_event_id, undefined)
  assert.equal(edited.flows.find(link => link.target === call.id).called_start_event_id, 'alternate_start')
})

test('a Multiple Throw Link keeps its emissions and uses the matching catch as its continuation', () => {
  const source = createActivity('start', graph), end = createActivity('end', graph)
  const direct = { id: 'direct', source: source.id, target: end.id, condition: null }
  const signal = { signal: { reference: { namespace: 'urn:synthetic', id: 'Audit' } } }
  const link = { name: 'Review' }
  const multiple = { ...end, id: 'emit', kind: 'multiple_throw', throw_results: [{ link }, signal] }
  const arrival = { ...end, id: 'receive', kind: 'link_catch', link_event: link }
  const linked = { ...graph, token_semantics: 'bpmn', nodes: [source, multiple, arrival, end],
    flows: [{ ...direct, target: multiple.id }, { ...direct, id: 'finish', source: arrival.id }] }
  assert.equal(canRemoveNode(linked, multiple), false)
  assert.equal(restoreLinkFlow(linked, arrival), undefined)
  const renamed = renameLink(linked, arrival, 'Continue after audit')
  assert.deepEqual(renamed.nodes.find(node => node.id === multiple.id).throw_results,
    [{ link: { name: 'Continue after audit' } }, signal])
  assert.equal(renamed.nodes.find(node => node.id === arrival.id).link_event.name, 'Continue after audit')
})

test('reconnecting a decision branch to a new destination clears its old called start', () => {
  const source = createActivity('if', graph), call = createActivity('call', graph), next = createActivity('code', graph)
  source.config.mode = 'code'
  const flow = { id: 'call_path', source: source.id, target: call.id, condition: 'decision', called_start_event_id: 'alternate_start' }
  const edited = connectActivities({ ...graph, token_semantics: 'bpmn', nodes: [source, call, next], flows: [flow] }, source.id, next.id, true)
  const path = edited.flows.find(link => link.id === flow.id)
  assert.equal(path.target, next.id)
  assert.equal(path.called_start_event_id, undefined)
})
