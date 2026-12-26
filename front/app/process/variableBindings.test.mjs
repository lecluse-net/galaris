import assert from 'node:assert/strict'
import test from 'node:test'
import { loadTypescript } from '../../test-support/load-typescript.mjs'

const { variableUsage, setVariableUsage, updateProcessVariables, processInputs, processOutputs, allowsVariableDirection } = loadTypescript(new URL('./variableBindings.ts', import.meta.url), {})
const node = (id, extra = {}) => ({ id, kind: 'task', config: {}, body: null, ...extra })
function graph() {
  return { variables: [{ name: 'source', type: 'string', nullable: true }, { name: 'result', type: 'bool', nullable: true }],
    nodes: [node('work', { inputs: ['source'], outputs: ['result'] }),
      node('loop', { body: { nodes: [node('inside', { inputs: ['source'], outputs: ['source'] })], flows: [] } }),
      node('start', { kind: 'start', inputs: ['source'] }), node('end', { kind: 'end', outputs: ['result'] })], flows: [] }
}

test('both editing directions use the same references, including nested steps and process boundaries', () => {
  const original = graph(), before = structuredClone(original)
  assert.deepEqual(variableUsage(original, 'source', 'inputs'), ['["work"]', '["loop","inside"]', '["start"]'])
  assert.deepEqual(processInputs(original), ['source'])
  const updated = setVariableUsage(original, 'source', 'inputs', ['["loop"]'])
  assert.deepEqual(variableUsage(updated, 'source', 'inputs'), ['["loop"]'])
  assert.deepEqual(variableUsage(updated, 'source', 'outputs'), ['["loop","inside"]'])
  assert.deepEqual(updated.variables, before.variables)
  assert.deepEqual(original, before)
  assert.equal(setVariableUsage(original, 'undeclared', 'inputs', ['[]']), original)
})

test('a top-level Timer Start cannot take process inputs, while its nested counterpart can', () => {
  const original = graph()
  original.variables.push({ name: 'deadline', type: 'datetime', nullable: true })
  const timer = id => node(id, { kind: 'start', start_event: 'timer', config: { delay_seconds: 60 } })
  original.nodes.push(timer('scheduled'), node('handler', { kind: 'subprocess', event_subprocess: true,
    body: { nodes: [timer('scoped')], flows: [] } }))
  const updated = setVariableUsage(original, 'deadline', 'inputs', ['["scheduled"]', '["handler","scoped"]'])
  assert.deepEqual(processInputs(updated), ['source'])
  assert.deepEqual(variableUsage(updated, 'deadline', 'inputs'), ['["handler","scoped"]'])
})

for (const [kind, field] of [['signal_catch', 'signal_data'], ['escalation_boundary', 'escalation_data']]) {
  test(`renaming a variable updates the process output and the Property on ${kind}`, () => {
    const original = graph()
    const event = node('wait', { kind, outputs: ['result'], [field]: {
      variable: 'result', property_ref: 'payload', port_ref: 'port', item_ref: 'scalar', structure: 'boolean',
    } })
    original.nodes.push(event)
    const renamed = updateProcessVariables(original, [original.variables[0], { ...original.variables[1], name: 'released' }])
    const wait = renamed.nodes.find(item => item.id === event.id)
    assert.deepEqual(wait.outputs, ['released'])
    assert.deepEqual(wait[field], { ...event[field], variable: 'released' })
    assert.deepEqual(processOutputs(renamed), ['released'])
  })
}

test('renaming a shared Property preserves the name in a BPMN transformation', () => {
  const original = graph()
  const item = { item_ref: 'text', structure: 'string' }
  const binding = { ...item, variable: 'source', property_ref: 'payload', port_ref: 'sendPort' }
  original.nodes.push(node('plain', { kind: 'send_task', inputs: ['source'], message_data: binding }))
  const expression = "string(getProcessProperty('source'))"
  original.nodes.push(node('transformed', { kind: 'send_task', inputs: ['source'], message_data: {
    ...binding, port_ref: 'otherPort', transformation: { expression, properties: [{ ref: 'payload', name: 'source', variable: 'source', item }] },
  } }))
  const renamed = updateProcessVariables(original, [{ ...original.variables[0], name: 'label' }, original.variables[1]])
  const [plain, transformed] = renamed.nodes.slice(-2)
  assert.deepEqual(plain.message_data, { ...binding, variable: 'label', property_name: 'source' })
  assert.equal(transformed.message_data.variable, 'label')
  assert.equal(transformed.message_data.transformation.expression, expression)
  assert.deepEqual(transformed.message_data.transformation.properties, [{ ref: 'payload', name: 'source', variable: 'label', item }])
  assert.deepEqual(transformed.inputs, ['label'])
})

test('updates to the variable registry preserve all Multiple Throw associations', () => {
  const original = graph()
  const item = { item_ref: 'text', structure: 'string' }
  const binding = { ...item, variable: 'source', property_ref: 'payload', port_ref: 'messagePort' }
  const expression = "string(getProcessProperty('source'))"
  const transform = { expression, properties: [{ ref: 'payload', name: 'source', variable: 'source', item }] }
  const results = [
    { message: { reference: { namespace: 'urn:synthetic', id: 'Note' } }, data: binding },
    { signal: { reference: { namespace: 'urn:synthetic', id: 'Audit' } },
      data: { ...item, variable: 'source', port_ref: 'signalPort', transformation: transform } },
    { compensation: { activity: 'work' } },
  ]
  original.nodes.push(node('notify', { kind: 'multiple_throw', inputs: ['source'], throw_results: results }))
  const usage = setVariableUsage(original, 'source', 'inputs', [])
  assert.deepEqual(usage.nodes.at(-1).inputs, ['source'])
  const renamed = updateProcessVariables(usage, [{ ...original.variables[0], name: 'label' }, original.variables[1]])
  const event = renamed.nodes.at(-1)
  assert.deepEqual(event.inputs, ['label'])
  assert.deepEqual(event.throw_results[0].data, { ...binding, variable: 'label', property_name: 'source' })
  assert.deepEqual(event.throw_results[1].data.transformation,
    { expression, properties: [{ ref: 'payload', name: 'source', variable: 'label', item }] })
  assert.deepEqual(event.throw_results[2], results[2])
})

test('renaming and deleting variables updates all references without changing other directions or declarations', () => {
  const original = graph()
  original.nodes[0].config.human_prompt_variable = 'source'
  const renamed = updateProcessVariables(original, [{ ...original.variables[0], name: 'renamed' }, original.variables[1]])
  assert.deepEqual(variableUsage(renamed, 'renamed', 'inputs'), ['["work"]', '["loop","inside"]', '["start"]'])
  assert.deepEqual(variableUsage(renamed, 'source', 'inputs'), [])
  assert.deepEqual(renamed.nodes[1].body.nodes[0].outputs, ['renamed'])
  assert.equal(renamed.nodes[0].config.human_prompt_variable, 'renamed')
  const reordered = updateProcessVariables(renamed, [...renamed.variables].reverse())
  assert.deepEqual(variableUsage(reordered, 'renamed', 'inputs'), variableUsage(renamed, 'renamed', 'inputs'))
  const removed = updateProcessVariables(reordered, reordered.variables.filter(variable => variable.name !== 'renamed'))
  assert.deepEqual(processInputs(removed), [])
  assert.deepEqual(removed.nodes[1].body.nodes[0].outputs, [])
  assert.deepEqual(processOutputs(removed), ['result'])
  assert.deepEqual(removed.variables, [original.variables[1]])
  assert.equal(removed.nodes[0].config.human_prompt_variable, undefined)
})

test('control-node directions cannot be assigned from the variable even with forged selections', () => {
  const value = graph()
  value.nodes.push(node('if', { kind: 'if' }), node('end', { kind: 'end' }))
  for (const [kind, direction] of [['start', 'outputs'], ['if', 'outputs'], ['end', 'inputs']]) {
    assert.equal(allowsVariableDirection(kind, direction), false)
    const updated = setVariableUsage(value, 'source', direction, [`["${kind}"]`])
    assert.deepEqual(updated.nodes.find(node => node.id === kind)[direction], [])
  }
  const updated = setVariableUsage(value, 'source', 'inputs', ['["start"]', '[]'])
  assert.deepEqual(processInputs(updated), ['source'])
  assert.equal(Object.hasOwn(updated, 'inputs'), false)
})

test('updating declarations keeps parallel execution and follows compatible cardinality references', () => {
  const original = graph()
  original.variables.push({ name: 'batches', type: 'array', nullable: false }, { name: 'count', type: 'int', nullable: false })
  original.nodes[0].multi_instance = { count_variable: 'count', is_sequential: false }
  original.nodes[1].multi_instance = { array_variable: 'batches', item_variable: 'source', is_sequential: false }
  const renamed = updateProcessVariables(original, original.variables.map(variable => variable.name === 'count'
    ? { ...variable, name: 'instance_count' } : variable))
  assert.deepEqual(renamed.nodes[0].multi_instance, { count_variable: 'instance_count', is_sequential: false })
  assert.deepEqual(renamed.nodes[1].multi_instance, original.nodes[1].multi_instance)
  const retyped = updateProcessVariables(renamed, renamed.variables.map(variable => variable.name === 'instance_count'
    ? { ...variable, type: 'float' } : variable))
  assert.deepEqual(retyped.nodes[0].multi_instance, { count_variable: '', is_sequential: false })
})

test('a task output alone never makes a variable a process output or adds a generic process use', () => {
  const value = graph()
  value.nodes.find(node => node.id === 'end').outputs = []
  assert.deepEqual(processOutputs(value), [])
  assert.deepEqual(variableUsage(value, 'result', 'outputs'), ['["work"]'])
  const selected = setVariableUsage(value, 'result', 'outputs', ['["work"]', '["end"]', '[]'])
  assert.deepEqual(processOutputs(selected), ['result'])
  assert.deepEqual(variableUsage(selected, 'result', 'outputs'), ['["work"]', '["end"]'])
  assert.equal(Object.hasOwn(selected, 'outputs'), false)
})

test('renaming a declared list preserves its existing loop binding', () => {
  const loop = node('cycle', { kind: 'for', inputs: ['counter', 'rows'], config: { items: 'data.rows.value', item_variable: 'current' } })
  const variables = [{ name: 'counter', type: 'int' }, { name: 'rows', type: 'array' }, { name: 'current', type: 'int' }]
  const source = { variables, nodes: [loop], flows: [] }
  const renamed = updateProcessVariables(source, variables.map(v => v.name === 'rows' ? { ...v, name: 'batches' } : v))
  assert.deepEqual(renamed.nodes[0].inputs, ['counter', 'batches'])
  assert.equal(renamed.nodes[0].config.items, 'input.batches')
  assert.equal(updateProcessVariables(source, variables.slice(2)).nodes[0].config.items, '')
  assert.equal(loop.config.items, 'data.rows.value')
})

test('a condition can use selected inputs on a case node without changing ordinary routing', () => {
  const value = graph()
  value.nodes.push(node('route', { kind: 'if', exclusive_gateway: {}, config: { case_when: ['one', 'two'] } }))
  value.nodes.push(node('ordinary', { kind: 'if', exclusive_gateway: {} }))
  const updated = setVariableUsage(value, 'result', 'inputs', ['["route"]', '["ordinary"]'])
  assert.deepEqual(variableUsage(updated, 'result', 'inputs'), ['["route"]'])
})
