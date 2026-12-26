import type { BpmnGraph, BpmnNode, MultiInstance, NodeKind, ProcessVariable } from './services/nativeProcessService'

export type VariableDirection = 'inputs' | 'outputs'
export interface VariableConsumer { key: string; path: string[]; node: BpmnNode }

const inputReferences = { human_prompt_variable: 'string', correlation_variable: 'string', date_variable: 'datetime' } as const
const foreachReferences = { array_variable: 'array', item_variable: null } as const

function collectionName(expression: string): string {
  const value = expression.trim()
  if (value.startsWith('[')) return ''
  return value.startsWith('data.') && value.endsWith('.value') ? value.slice(5, -6)
    : value.replace(/^(?:input\.|data\.|\$)/, '')
}

export function isInstanceCountVariable(variable: ProcessVariable): boolean {
  return variable.type === 'int' && /^[A-Za-z_][A-Za-z0-9_.-]*$/.test(variable.name)
}

export function allowsVariableDirection(kind: NodeKind, direction: VariableDirection, multiInstance?: MultiInstance, name?: string): boolean {
  if (kind === 'event_none' || kind === 'link_throw' || kind === 'link_catch' || kind === 'signal_throw' || kind === 'signal_catch' || kind === 'signal_boundary' || kind === 'escalation_throw' || kind === 'escalation_boundary') return false
  if (kind === 'subprocess' || kind === 'inclusive' || kind === 'complex' || kind === 'foreach' || kind === 'multiple_throw' || kind === 'for' && multiInstance) return false
  if (direction === 'outputs' && multiInstance && 'item_variable' in multiInstance && name === multiInstance.item_variable) return false
  if (multiInstance?.output && name === multiInstance.output[direction === 'inputs' ? 'item_variable' : 'array_variable']) return false
  return direction === 'inputs' ? !['end', 'event_choice', 'error_boundary'].includes(kind)
    : !['start', 'if', 'timer', 'event_wait', 'message_throw', 'send_task', 'receive_task', 'event_choice', 'error_boundary', 'timer_boundary', 'message_boundary'].includes(kind)
}

export function allowsNodeVariableDirection(node: BpmnNode, direction: VariableDirection, name?: string, nested = false): boolean {
  if (node.compensation_event || node.cancel_event) return false
  if (node.start_event === 'escalation') return false
  if (node.start_event === 'timer' && !nested) return false
  const decisionCase = Array.isArray(node.config.case_when)
  return (!node.exclusive_gateway || decisionCase) && !node.end_event && !node.instantiate && node.start_event !== 'error' && node.start_event !== 'message' && node.start_event !== 'signal' && !(node.body && node.standard_loop)
    && allowsVariableDirection(node.kind, direction, node.multi_instance, name)
}

function eventDataField(node: BpmnNode): 'message_data' | 'signal_data' | 'escalation_data' {
  return node.message_data ? 'message_data' : node.signal_data ? 'signal_data' : 'escalation_data'
}

function eventDataVariables(binding: BpmnNode['message_data']): string[] {
  return binding?.transformation?.properties.map(property => property.variable) ?? (binding?.variable ? [binding.variable] : [])
}

export function withVariableBindings(node: BpmnNode, direction: VariableDirection, values: string[]): BpmnNode {
  const bound = eventDataVariables(node[eventDataField(node)])
  const sendsEvent = node.kind === 'send_task' || node.kind === 'message_throw' || node.kind === 'signal_throw' || node.kind === 'escalation_throw'
    || node.end_event === 'message' || node.end_event === 'signal' || node.end_event === 'escalation'
  if (direction === (sendsEvent ? 'inputs' : 'outputs')) values = [...new Set([...values, ...bound])]
  if (direction === 'inputs' && node.throw_results)
    values = [...new Set([...values, ...node.throw_results.flatMap(result => eventDataVariables(result.data))])]
  const config = { ...node.config }
  if (direction === 'inputs' && node.kind === 'for' && typeof config.items === 'string') {
    const name = collectionName(config.items)
    if (name && !values.includes(name)) config.items = ''
  }
  if (direction === 'inputs') for (const key of Object.keys(inputReferences)) {
    const value = config[key]
    if (typeof value !== 'string' || values.includes(value)) continue
    if (key === 'date_variable') config[key] = null
    else delete config[key]
  }
  return { ...node, [direction]: values, config }
}

export function processInputs(graph: BpmnGraph): string[] {
  return [...new Set(graph.nodes.flatMap(node => node.kind === 'start' ? node.inputs ?? [] : []))]
}

export function processOutputs(graph: BpmnGraph): string[] {
  return [...new Set(graph.nodes.flatMap(node => node.kind === 'end' ? node.outputs ?? []
    : node.event_subprocess && node.body ? processOutputs(node.body) : []))]
}

export function variableConsumers(graph: BpmnGraph): VariableConsumer[] {
  const consumers: VariableConsumer[] = []
  function visit(body: BpmnGraph, path: string[]): void {
    for (const node of body.nodes) {
      const location = [...path, node.id]
      consumers.push({ key: JSON.stringify(location), path: location, node })
      if (node.body) visit(node.body, location)
    }
  }
  visit(graph, [])
  return consumers
}

export function variableUsage(graph: BpmnGraph, name: string, direction: VariableDirection): string[] {
  return variableConsumers(graph).filter(consumer => allowsNodeVariableDirection(consumer.node, direction, name, consumer.path.length > 1)
    && (consumer.node[direction] ?? []).includes(name)).map(consumer => consumer.key)
}

export function setVariableUsage(graph: BpmnGraph, name: string, direction: VariableDirection, keys: string[]): BpmnGraph {
  if (!graph.variables?.some(variable => variable.name === name)) return graph
  function visit(body: BpmnGraph, path: string[]): BpmnGraph {
    const nodes = body.nodes.map(node => {
      const location = [...path, node.id], names = node[direction] ?? []
      const selected = allowsNodeVariableDirection(node, direction, name, path.length > 0) && keys.includes(JSON.stringify(location))
      const values = selected ? names.includes(name) ? names : [...names, name] : names.filter(value => value !== name)
      return { ...withVariableBindings(node, direction, values),
        body: node.body ? visit(node.body, location) : null }
    })
    return { ...body, nodes }
  }
  return visit(graph, [])
}

export function updateProcessVariables(graph: BpmnGraph, variables: ProcessVariable[]): BpmnGraph {
  const previous = graph.variables ?? []
  const renamed = previous.length === variables.length && previous.filter((variable, index) => variable.name !== variables[index]?.name).length === 1
    ? previous.findIndex((variable, index) => variable.name !== variables[index]?.name) : -1
  const names = new Set(variables.map(variable => variable.name))
  const propertyRefs = new Set(variableConsumers(graph).flatMap(({ node }) =>
    [node[eventDataField(node)], ...(node.throw_results ?? []).map(result => result.data)]
      .flatMap(binding => binding?.transformation?.properties.map(property => property.ref) ?? [])))
  function references(values: string[] = []): string[] {
    return [...new Set(values.map(value => renamed >= 0 && value === previous[renamed]!.name ? variables[renamed]!.name : value).filter(value => names.has(value)))]
  }
  function compatibleReference(value: string, type: ProcessVariable['type'] | null): string | undefined {
    const [name] = references([value])
    return variables.some(variable => variable.name === name && (type === null || variable.type === type)) ? name : undefined
  }
  function renameEventData(binding: BpmnNode['message_data']): BpmnNode['message_data'] {
    if (!binding) return undefined
    if (binding.transformation) {
      const properties = binding.transformation.properties.map(property => (
        { ...property, variable: compatibleReference(property.variable, null) ?? property.variable }
      ))
      return { ...binding, variable: properties[0]?.variable, transformation: { ...binding.transformation, properties } }
    }
    const variable = binding.variable && compatibleReference(binding.variable, null)
    if (!variable) return undefined
    const propertyName = binding.property_name
      ?? (binding.property_ref && propertyRefs.has(binding.property_ref) ? binding.variable : undefined)
    return { ...binding, variable, ...(propertyName ? { property_name: propertyName !== variable ? propertyName : undefined } : {}) }
  }
  function visit(body: BpmnGraph): BpmnGraph {
    return { ...body, nodes: body.nodes.map(node => {
      const config = { ...node.config }
      if (node.kind === 'for' && typeof config.items === 'string') {
        const name = collectionName(config.items)
        if (name) {
          const array = compatibleReference(name, 'array')
          if (array !== name) config.items = array ? 'input.' + array : ''
        }
      }
      for (const [key, type] of Object.entries(node.kind === 'foreach' || node.kind === 'for' ? foreachReferences : inputReferences)) {
        const value = config[key]
        if (typeof value !== 'string') continue
        const name = compatibleReference(value, type)
        if (name !== undefined) config[key] = name
        else if (key === 'date_variable') config[key] = null
        else delete config[key]
      }
      const settings = node.multi_instance
      let multiInstance = settings
      if (settings && 'array_variable' in settings) {
        multiInstance = { ...settings, array_variable: compatibleReference(settings.array_variable, 'array') ?? '',
          item_variable: compatibleReference(settings.item_variable, null) ?? '' }
      } else if (settings && 'count_variable' in settings) {
        const name = compatibleReference(settings.count_variable, 'int')
        multiInstance = { ...settings,
          count_variable: variables.find(variable => variable.name === name && isInstanceCountVariable(variable))?.name ?? '' }
      }
      if (multiInstance?.output) {
        const array = compatibleReference(multiInstance.output.array_variable, 'array')
        const item = compatibleReference(multiInstance.output.item_variable, null)
        multiInstance = { ...multiInstance, output: array ? { array_variable: array,
          item_variable: item && variables.some(variable => variable.name === item && variable.type !== 'array') ? item : '' } : undefined }
      }
      const field = eventDataField(node)
      const eventData = renameEventData(node[field])
      return { ...node, config, inputs: references(node.inputs), outputs: references(node.outputs),
        ...(eventData ? { [field]: eventData } : {}),
        ...(node.throw_results ? { throw_results: node.throw_results.map(result =>
          result.data ? { ...result, data: renameEventData(result.data) ?? result.data } : result) } : {}),
        ...(multiInstance ? { multi_instance: multiInstance } : {}),
        body: node.body ? visit(node.body) : null }
    }) }
  }
  return { ...visit(graph), variables }
}
