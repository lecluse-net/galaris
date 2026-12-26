import { emptyGraph, type BpmnFlow, type BpmnGraph, type BpmnNode, type BpmnSignalDefinition, type BpmnSignalReference, type DiagramPoint, type NodeKind, type ProcessActor, type Synchronization } from './services/nativeProcessService'

export type ActivityKind = 'start' | 'end' | 'task' | 'human_task' | 'tool_call' | 'rest' | 'code' | 'python' | 'program'
  | 'call' | 'if' | 'inclusive' | 'complex' | 'parallel' | 'case_when' | 'synchronization'
  | 'for' | 'while' | 'foreach' | 'timer' | 'event_wait' | 'event_choice' | 'error_boundary'
export type BranchOutput = boolean | string
export type ProcessingMode = 'ai' | 'llm' | 'code' | 'human' | 'tool_call' | 'rest'
export const activityGroups: { key: string; kinds: ActivityKind[] }[] = [
  { key: 'tasks', kinds: ['task'] },
  { key: 'choices', kinds: ['synchronization', 'if', 'case_when'] },
  { key: 'startEnd', kinds: ['start', 'end'] },
  { key: 'waits', kinds: ['timer', 'event_wait'] },
  { key: 'loops', kinds: ['foreach'] },
  { key: 'calls', kinds: ['call'] },
]
export const nodeIcons: Record<NodeKind, string> = { start: 'play_arrow', end: 'stop', task: 'smart_toy', human_task: 'person',
  if: 'alt_route', inclusive: 'radio_button_unchecked', parallel: 'add', complex: 'emergency', subprocess: 'account_tree', for: 'repeat', while: 'loop', foreach: 'repeat', call: 'account_tree', tool_call: 'build', rest: 'http', code: 'code', python: 'terminal', program: 'code',
  timer: 'schedule', event_wait: 'mark_email_unread', message_throw: 'email', send_task: 'email', receive_task: 'mail_outline', event_choice: 'device_hub', error_boundary: 'error_outline', timer_boundary: 'schedule', message_boundary: 'mail_outline', event_none: 'radio_button_unchecked', link_throw: 'arrow_forward', link_catch: 'arrow_forward', signal_throw: 'change_history', signal_catch: 'change_history', signal_boundary: 'change_history', escalation_throw: 'navigation', escalation_boundary: 'navigation',
  compensation_throw: 'fast_rewind', compensation_boundary: 'fast_rewind', cancel_boundary: 'close', multiple_boundary: 'pentagon', multiple_throw: 'pentagon' }
export const waitKinds: readonly NodeKind[] = ['timer', 'event_wait', 'receive_task', 'signal_catch']
export const boundaryKinds: readonly NodeKind[] = ['error_boundary', 'timer_boundary', 'message_boundary', 'signal_boundary', 'escalation_boundary', 'compensation_boundary', 'cancel_boundary', 'multiple_boundary']
export const isAttachedEvent = (node: BpmnNode | undefined): boolean =>
  node != null && node.kind !== 'error_boundary' && boundaryKinds.includes(node.kind)
const errorSources: readonly NodeKind[] = ['rest', 'code', 'call']
const instanceActivities: readonly NodeKind[] = ['task', 'human_task', 'tool_call', 'rest', 'program', 'call', 'code', 'python', 'send_task', 'receive_task']
const identity = (prefix: string): string => prefix + '_' + crypto.randomUUID().replaceAll('-', '').slice(0, 12)
export const defaultDecisionCode = '# Example: return variable_2 != "pas mon projet"\nreturn True'
export const defaultTaskCode = '# Example: return {"variable_1": variable_1 + 1}\nreturn {}'

export function isMessageEvent(node: BpmnNode): boolean {
  return node.kind === 'message_throw' || node.kind === 'event_wait' && Boolean(node.message)
}

export function isSignalEvent(node: BpmnNode): boolean {
  return node.kind === 'signal_throw' || node.kind === 'signal_catch' || node.kind === 'signal_boundary'
    || node.start_event === 'signal' || node.end_event === 'signal'
}

export function isIntermediateEvent(node: BpmnNode): boolean {
  return node.kind === 'timer' || node.kind === 'event_none' || node.kind === 'link_throw' || node.kind === 'link_catch'
    || node.kind === 'escalation_throw' || node.kind === 'signal_throw' || node.kind === 'signal_catch'
    || node.kind === 'compensation_throw' || node.kind === 'multiple_throw' || isMessageEvent(node)
}

function linkDefinition(node: BpmnNode): BpmnNode['link_event'] {
  return node.link_event ?? node.throw_results?.find(result => 'link' in result)?.link
}

export function isThrowingLink(node: BpmnNode): boolean {
  return node.kind === 'link_throw' || node.kind === 'multiple_throw' && Boolean(linkDefinition(node))
}

export function activityNodeKind(activity: ActivityKind): NodeKind {
  if (activity === 'case_when') return 'if'
  if (activity === 'synchronization') return 'complex'
  return activity
}

export function activityLabelKey(kind: ActivityKind | NodeKind): string {
  if (kind === 'case_when') return 'nativeProcesses.caseWhen.name'
  if (kind === 'synchronization') return 'nativeProcesses.synchronization.name'
  return `nativeProcesses.kinds.${kind}`
}

export function eventSubprocessStart(node: BpmnNode): BpmnNode | undefined {
  return node.event_subprocess ? node.body?.nodes.find(entry => entry.kind === 'start') : undefined
}

export function eventSubprocessIcon(node: BpmnNode): string {
  const trigger = eventSubprocessStart(node)?.start_event
  return trigger === 'timer' ? 'schedule' : trigger === 'message' ? 'mail_outline' : trigger === 'signal' ? 'change_history' : 'bolt'
}

export function canRemoveNode(graph: BpmnGraph, node: BpmnNode): boolean {
  if (linkDefinition(node) || node.is_for_compensation || graph.nodes.some(event => event.compensation_event?.activity === node.id)) return false
  if (node.kind === 'start' && graph.token_semantics === 'bpmn' && graph.nodes.some(entry => entry.start_event))
    return graph.nodes.some(entry => entry.id !== node.id && (entry.kind === 'start' || entry.instantiate))
  if (graph.token_semantics === 'bpmn' && !graph.nodes.some(entry => entry.start_event)) return true
  return node.kind !== 'start' && (node.kind !== 'end' || graph.nodes.filter(entry => entry.kind === 'end').length > 1)
}

export function conditionalGateway(node: BpmnNode | undefined): { default_flow?: string } | undefined {
  return node?.exclusive_gateway ?? node?.inclusive_gateway ?? node?.complex_gateway
}

export function hasActivityFlows(node: BpmnNode | undefined): boolean {
  return Boolean(node && (instanceActivities.includes(node.kind) || node.body && !node.event_subprocess))
}

export function defaultSequenceFlow(node: BpmnNode | undefined): string | undefined {
  return conditionalGateway(node)?.default_flow ?? node?.default_flow
}

export function caseWhenOutputs(node: BpmnNode | undefined): string[] | undefined {
  const outputs = node?.config.case_when
  return node?.exclusive_gateway && Array.isArray(outputs) && outputs.every(id => typeof id === 'string') ? outputs : undefined
}

export const caseWhenWidth = 112
export const caseWhenHeader = 40
export const caseWhenRow = 32
export const caseWhenFooter = 42
export const caseWhenHeight = (outputs: string[]): number => caseWhenHeader + outputs.length * caseWhenRow + caseWhenFooter

export function caseWhenPortPoint(outputs: string[], output?: string): DiagramPoint {
  if (output === 'else') return { x: caseWhenWidth / 2, y: caseWhenHeight(outputs) }
  return output === undefined ? { x: 0, y: 44 }
    : { x: caseWhenWidth, y: caseWhenHeader + (Math.max(0, outputs.indexOf(output)) + .5) * caseWhenRow }
}

export function caseWhenFlowId(node: BpmnNode, output: string): string | undefined {
  return output === 'else' ? node.exclusive_gateway?.default_flow : output
}

export function setCaseWhenOutputs(graph: BpmnGraph, node: BpmnNode, outputs: string[]): BpmnGraph {
  const linked = new Map(graph.flows.filter(flow => flow.source === node.id).map(flow => [flow.id, flow]))
  const ordered = outputs.flatMap(id => linked.get(id) ?? [])
  let index = 0
  return { ...graph, nodes: graph.nodes.map(entry => entry.id === node.id
    ? { ...entry, config: { ...entry.config, case_when: outputs } } : entry),
  flows: graph.flows.map(flow => flow.source === node.id && outputs.includes(flow.id) ? ordered[index++]! : flow) }
}

export function addCaseWhenOutput(graph: BpmnGraph, node: BpmnNode): BpmnGraph {
  return setCaseWhenOutputs(graph, node, [...(caseWhenOutputs(node) ?? []), identity('flow')])
}

function withCaseWhenElse(node: BpmnNode, id: string): BpmnNode {
  return { ...node, exclusive_gateway: { ...node.exclusive_gateway, default_flow: id } }
}

export function normalOutgoing(graph: BpmnGraph, source: string | null | undefined): BpmnFlow[] {
  return graph.flows.filter(flow => flow.source === source
    && !graph.nodes.some(node => node.id === flow.target && boundaryKinds.includes(node.kind)))
}

export function activityConditionOffset(graph: BpmnGraph, flow: BpmnFlow, height: number): number | null {
  const source = graph.nodes.find(node => node.id === flow.source)
  if (flow.condition === null || source?.default_flow === flow.id || !hasActivityFlows(source)) return null
  const conditions = normalOutgoing(graph, flow.source)
    .filter(path => path.condition !== null && path.id !== source?.default_flow)
  const index = conditions.findIndex(path => path.id === flow.id), upper = Math.ceil(conditions.length / 2)
  if (index < 0) return null
  return height * (index < upper
    ? .13 + .24 * (index + 1) / (upper + 1)
    : .63 + .24 * (index - upper + 1) / (conditions.length - upper + 1))
}

export function nodeKindLabelKey(node: BpmnNode): string {
  if (caseWhenOutputs(node)) return activityLabelKey('case_when')
  if (node.synchronization) return activityLabelKey('synchronization')
  if (node.event_subprocess) {
    const trigger = eventSubprocessStart(node)?.start_event
    return trigger === 'timer' ? 'nativeProcesses.timerSubprocess'
      : trigger === 'escalation' ? 'nativeProcesses.escalationSubprocess'
      : trigger === 'compensation' ? 'nativeProcesses.compensation.subprocess'
      : trigger === 'message' ? 'nativeProcesses.messageSubprocess' : trigger === 'signal' ? 'nativeProcesses.signalSubprocess' : 'nativeProcesses.errorSubprocess'
  }
  if (node.start_event === 'error') return 'nativeProcesses.errorStart'
  if (node.start_event === 'timer') return 'nativeProcesses.timerStart'
  if (node.start_event === 'message') return 'nativeProcesses.messageStart'
  if (node.start_event === 'signal') return 'nativeProcesses.signalStart'
  if (node.start_event === 'escalation') return 'nativeProcesses.escalationStart'
  if (node.start_event === 'compensation') return 'nativeProcesses.compensation.start'
  if (node.end_event === 'terminate') return 'nativeProcesses.terminateEnd'
  if (node.end_event === 'error') return 'nativeProcesses.errorEnd'
  if (node.end_event === 'message') return 'nativeProcesses.messageEnd'
  if (node.end_event === 'signal') return 'nativeProcesses.signalEnd'
  if (node.end_event === 'escalation') return 'nativeProcesses.escalationEnd'
  if (node.end_event === 'compensation') return 'nativeProcesses.compensation.end'
  if (node.end_event === 'cancel') return 'nativeProcesses.transaction.cancelEnd'
  if (node.transaction) return 'nativeProcesses.transaction.name'
  if (node.kind === 'receive_task' && node.instantiate) return 'nativeProcesses.instantiatingReceive'
  if (node.kind === 'multiple_boundary' && node.parallel_multiple) return 'nativeProcesses.kinds.parallel_multiple_boundary'
  if (node.kind === 'event_choice' && node.instantiate)
    return node.parallel_event_gateway ? 'nativeProcesses.parallelEventGateway' : 'nativeProcesses.instantiatingGateway'
  if (node.exclusive_gateway) return 'nativeProcesses.kinds.exclusive_gateway'
  if (node.multi_instance) {
    if (!node.body) return node.multi_instance.is_sequential === false
      ? 'nativeProcesses.multiInstance.parallelActivity' : 'nativeProcesses.multiInstance.sequentialActivity'
    return node.multi_instance.is_sequential === false ? 'nativeProcesses.multiInstance.parallelName' : 'nativeProcesses.multiInstance.sequentialName'
  }
  if (node.standard_loop) return node.body ? 'nativeProcesses.standardLoop.subprocess' : 'nativeProcesses.standardLoop.activity'
  return `nativeProcesses.kinds.${node.kind}`
}

export function processingMode(node: BpmnNode): ProcessingMode {
  if (node.kind === 'tool_call' || node.kind === 'rest') return node.kind
  if (node.kind === 'human_task' || node.kind === 'if' && node.config.mode === 'human') return 'human'
  if (node.kind === 'code' || node.kind === 'python' || node.kind === 'if' && node.config.mode === 'code') return 'code'
  return node.config.ai_mode === 'llm' ? 'llm' : 'ai'
}

export const launchingActor = '_launching_agent'
export const managerActor = '_agent_manager'
const conversationActor = '_conversation_participant'
export const relativeActors: ProcessActor[] = [
  { id: launchingActor, name: 'launchingAgent', kind: 'agent', agent_id: null, user_id: null, color: 'blue' },
  { id: managerActor, name: 'agentManager', kind: 'human', agent_id: null, user_id: null, color: 'violet' },
  { id: conversationActor, name: 'conversationParticipant', kind: 'human', agent_id: null, user_id: null, color: 'green' },
]

export function processActors(graph: BpmnGraph): ProcessActor[] {
  return [...relativeActors, ...(graph.actors ?? []).filter(actor => !relativeActors.some(relative => relative.id === actor.id))]
}

function mergeActors(inherited: ProcessActor[], local: ProcessActor[] = []): ProcessActor[] {
  return [...new Map([...inherited, ...local].map(actor => [actor.id, actor])).values()]
}

export function scopedProcessActors(root: BpmnGraph, path: string[]): BpmnGraph {
  let graph = root
  let actors = graph.actors ?? []
  for (const id of path) {
    const body = graph.nodes.find(node => node.id === id)?.body
    if (!body) break
    graph = body
    actors = mergeActors(actors, body.actors)
  }
  return { ...graph, actors }
}

export function unifyProcessActors(root: BpmnGraph): BpmnGraph {
  const shared = [...(root.actors ?? [])]
  function usesPerformer(graph: BpmnGraph): boolean {
    return graph.nodes.some(node => node.human_performer || node.global_task?.performer || node.body && usesPerformer(node.body))
  }
  function visit(graph: BpmnGraph, inherited: Map<string, string>, rootScope = false): BpmnGraph {
    const keys = new Map(inherited)
    const local: ProcessActor[] = []
    for (const role of rootScope ? [] : graph.actors ?? []) {
      const existing = shared.find(actor => actor.id === role.id)
      if (!existing) shared.push(role)
      else if (existing.kind !== role.kind || existing.name !== role.name || existing.agent_id !== role.agent_id
        || existing.user_id !== role.user_id || existing.color !== role.color) {
        if (usesPerformer(graph)) {
          // XPath performers can select the original role ID from a runtime value.
          local.push(role)
          keys.delete(role.id)
          continue
        }
        let suffix = 2
        const prefix = role.id.slice(0, 240)
        while (shared.some(actor => actor.id === `${prefix}_${suffix}`)) suffix++
        const id = `${prefix}_${suffix}`
        shared.push({ ...role, id })
        keys.set(role.id, id)
        continue
      }
      keys.delete(role.id)
    }
    return { ...graph, actors: rootScope ? shared : local, nodes: graph.nodes.map(node => {
      const role = typeof node.config.actor === 'string' ? keys.get(node.config.actor) : undefined
      return { ...node, config: role ? { ...node.config, actor: role } : node.config,
        body: node.body ? visit(node.body, keys) : node.body }
    }) }
  }
  return visit(root, new Map(), true)
}

export function automaticActivity(node: BpmnNode): boolean {
  return ['tool_call', 'rest', 'code', 'python', 'program'].includes(node.kind)
    || ['for', 'while', 'foreach'].includes(node.kind) && !node.multi_instance && !node.standard_loop
    || node.kind === 'if' && node.config.mode === 'code'
    || ['globalScriptTask', 'globalBusinessRuleTask'].includes(node.global_task?.kind ?? '')
}

export function requiredActorKind(node: BpmnNode): ProcessActor['kind'] | undefined {
  if (node.kind === 'human_task' || node.global_task?.kind === 'globalUserTask' || node.kind === 'if' && node.config.mode === 'human') return 'human'
  if (node.kind === 'task' && node.config.ai_mode !== 'llm'
    || node.kind === 'if' && node.config.mode === 'ai' && node.config.ai_mode !== 'llm'
    || ['call', 'send_task', 'receive_task'].includes(node.kind)) return 'agent'
  return undefined
}

export function nodeActorKey(node: BpmnNode): string {
  return typeof node.config.actor === 'string' && node.config.actor
    ? node.config.actor : requiredActorKind(node) === 'human' ? conversationActor : launchingActor
}

export function canAssignActivityActor(node: BpmnNode, key: string, graph: BpmnGraph): boolean {
  const actor = processActors(graph).find(actor => actor.id === key)
  const required = requiredActorKind(node)
  return !automaticActivity(node) && Boolean(actor && (!required || required === actor.kind))
}

export function assignActivityActor(node: BpmnNode, key: string, graph: BpmnGraph): BpmnNode {
  return canAssignActivityActor(node, key, graph) ? { ...node, config: { ...node.config, actor: key } } : node
}

export function subprocessBody(graph: BpmnGraph, id: string): BpmnGraph {
  const body = emptyGraph()
  return { ...body, schema_version: graph.schema_version, token_semantics: graph.token_semantics,
    nodes: body.nodes.map(node => ({ ...node, id: id + '_' + node.id })),
    flows: body.flows.map(flow => ({ ...flow, id: id + '_' + flow.id, source: id + '_' + flow.source, target: id + '_' + flow.target })) }
}

export function createActivity(activity: ActivityKind, graph: BpmnGraph, actorKey?: string): BpmnNode {
  const kind = activityNodeKind(activity)
  const id = identity(kind)
  const body = kind === 'for' || kind === 'while' ? subprocessBody(graph, id) : null
  const config: Record<string, unknown> = kind === 'task' || kind === 'human_task' ? { prompt: '' } : activity === 'for' ? { items: 'input.items' } : kind === 'while' ? { condition: 'false' } : {}
  if (kind === 'code' || kind === 'python') Object.assign(config, { code: defaultTaskCode, dataset_code: true })
  if (kind === 'timer') config.delay_seconds = 60
  if (activity === 'parallel') config.join_mode = 'all'
  if (activity === 'case_when') config.case_when = [identity('flow'), identity('flow')]
  const node: BpmnNode = { id, kind, title: '', config, body, x: 0, y: 0 }
  if (!automaticActivity(node)) config.actor = actorKey && canAssignActivityActor(node, actorKey, graph) ? actorKey : nodeActorKey(node)
  return { ...node,
    ...(activity === 'synchronization' ? { synchronization: { mode: 'predecessors' } } : {}),
    ...(activity === 'case_when' ? { exclusive_gateway: {} } : {}),
    ...(activity === 'inclusive' ? { inclusive_gateway: {} } : {}),
    ...(kind === 'complex' ? { complex_gateway: {} } : {}) }
}

export function configureSynchronization(node: BpmnNode, minimum?: number): BpmnNode {
  const synchronization: Synchronization = { mode: 'predecessors', minimum }
  const next = { ...node, synchronization, complex_gateway: {} }
  delete next.inclusive_gateway
  return { ...next, kind: 'complex' }
}

export function loopMarker(node: BpmnNode): 'standard' | 'parallel' | 'sequential' | undefined {
  if (node.standard_loop) return 'standard'
  if (node.multi_instance) return node.multi_instance.is_sequential === false ? 'parallel' : 'sequential'
  return undefined
}

export function hasErrorBoundary(graph: BpmnGraph, source: BpmnNode): boolean {
  return graph.flows.some(flow => flow.source === source.id && graph.nodes.some(node => node.id === flow.target && node.kind === 'error_boundary'))
}

export function canAttachErrorBoundary(graph: BpmnGraph, source: BpmnNode): boolean {
  return !source.event_subprocess && graph.schema_version === 'galaris.bpmn/v2'
    && Boolean(source.body || errorSources.includes(source.kind) && !source.multi_instance && !source.standard_loop)
    && hasNormalContinuation(graph, source)
}

function hasNormalContinuation(graph: BpmnGraph, source: BpmnNode): boolean {
  return graph.flows.some(flow => flow.source === source.id
    && graph.nodes.some(node => node.id === flow.target && !boundaryKinds.includes(node.kind)))
}

export function completionNotification(node?: BpmnNode) {
  const notification = node?.multi_instance?.notification
  return notification?.behavior === 'One' || notification?.behavior === 'None' ? notification : undefined
}

export function signalChoiceKey(reference: BpmnSignalReference): string {
  return JSON.stringify([reference.namespace, reference.id])
}

export function signalChoices(declarations: BpmnSignalDefinition[]): { value: string; label: string }[] {
  const names = new Map<string, number>()
  for (const signal of declarations) {
    const name = signal.name || signal.reference.id
    names.set(name, (names.get(name) ?? 0) + 1)
  }
  return declarations.map(signal => {
    const { id, namespace } = signal.reference
    const name = signal.name || id
    return { value: signalChoiceKey(signal.reference), label: names.get(name) === 1 ? name : `${name} · ${id} · ${namespace}` }
  })
}

export function canCatchDefaultCompletionSignal(graph: BpmnGraph, boundary: BpmnNode): boolean {
  if (boundary.kind !== 'signal_boundary') return false
  const attachment = graph.flows.find(flow => flow.target === boundary.id)
  const notification = completionNotification(graph.nodes.find(node => node.id === attachment?.source))
  return Boolean(notification && !notification.signal)
}

export function hasInvalidCompletionSignal(graph: BpmnGraph): boolean {
  return graph.nodes.some(node => node.completion_signal && !canCatchDefaultCompletionSignal(graph, node)
    || node.body && hasInvalidCompletionSignal(node.body))
}

export function attachErrorBoundary(graph: BpmnGraph, source: BpmnNode): { graph: BpmnGraph; id: string } {
  const event = createActivity('error_boundary', graph)
  const attachment = { id: identity('flow'), source: source.id, target: event.id, condition: null }
  return { graph: { ...graph, nodes: [...graph.nodes, event], flows: [...graph.flows, attachment] }, id: event.id }
}

export function flowOutcome(flow: BpmnFlow): boolean {
  return flow.foreach_branch ? flow.foreach_branch === 'done' : flow.condition !== null
}

function outputFields(kind: NodeKind, outcome?: boolean): Pick<BpmnFlow, 'condition' | 'foreach_branch'> {
  return kind === 'foreach' ? { condition: null, foreach_branch: outcome === false ? 'each' : 'done' }
    : { condition: outcome === true ? 'decision' : null }
}

export function retargetFlow(flow: BpmnFlow, target: string): BpmnFlow {
  const { called_start_event_id: _called, waypoints: _waypoints, ...rest } = flow
  return { ...rest, target }
}

function calledStartBinding(flows: BpmnFlow[]): Pick<BpmnFlow, 'called_start_event_id'> {
  const value = flows[0]?.called_start_event_id
  return value && flows.every(flow => flow.called_start_event_id === value) ? { called_start_event_id: value } : {}
}

function linkMembers(graph: BpmnGraph, node: BpmnNode): BpmnNode[] {
  const name = linkDefinition(node)?.name
  return name === undefined ? [] : graph.nodes.filter(candidate => linkDefinition(candidate)?.name === name)
}

export function canRenameLink(graph: BpmnGraph, node: BpmnNode): boolean {
  const members = linkMembers(graph, node)
  return members.length > 0 && members.every(member => !linkDefinition(member)?.shared)
}

export function renameLink(graph: BpmnGraph, node: BpmnNode, value: string): BpmnGraph | undefined {
  const name = value.trim(), old = linkDefinition(node)?.name
  if (!name || !canRenameLink(graph, node) || name !== old && graph.nodes.some(candidate => linkDefinition(candidate)?.name === name)) return undefined
  if (name === old) return graph
  return { ...graph, nodes: graph.nodes.map(candidate => {
    if (linkDefinition(candidate)?.name !== old) return candidate
    if (candidate.link_event) return { ...candidate, link_event: { ...candidate.link_event, name } }
    return { ...candidate, throw_results: candidate.throw_results?.map(result => 'link' in result
      ? { ...result, link: { ...result.link, name } } : result) }
  }) }
}

function linkedSequenceFlows(graph: BpmnGraph, node: BpmnNode): { head: BpmnFlow; tail: BpmnFlow; ids: Set<string> } | undefined {
  const members = linkMembers(graph, node)
  if (members.length !== 2 || members.some(member => linkDefinition(member)?.shared)) return undefined
  const departure = members.find(member => member.kind === 'link_throw')
  const arrival = members.find(member => member.kind === 'link_catch')
  if (!departure || !arrival) return undefined
  const incoming = graph.flows.filter(flow => flow.target === departure.id)
  const outgoing = graph.flows.filter(flow => flow.source === arrival.id)
  const head = incoming[0], tail = outgoing[0]
  if (!head || !tail || incoming.length !== 1 || outgoing.length !== 1 || head.id === tail.id || head.loop_return || tail.loop_return) return undefined
  return { head, tail, ids: new Set([departure.id, arrival.id]) }
}

export function canRestoreLinkFlow(graph: BpmnGraph, node: BpmnNode): boolean {
  return linkedSequenceFlows(graph, node) !== undefined
}

export function restoreLinkFlow(graph: BpmnGraph, node: BpmnNode): { graph: BpmnGraph; id: string } | undefined {
  const pair = linkedSequenceFlows(graph, node)
  if (!pair) return undefined
  const { head, tail, ids } = pair
  const direct = { ...retargetFlow(head, tail.target), ...calledStartBinding([tail]) }
  const flows = graph.flows.filter(flow => flow.id !== tail.id).map(flow => flow.id === head.id ? direct : flow)
  return { graph: { ...graph, nodes: graph.nodes.filter(candidate => !ids.has(candidate.id)), flows }, id: direct.id }
}

export function insertActivity(graph: BpmnGraph, anchor: string, side: 'input' | 'output', kind: ActivityKind, branch = false, output?: BranchOutput): { graph: BpmnGraph; id: string } {
  const parent = graph.nodes.find(node => node.id === anchor)!
  const node = createActivity(kind, graph, String(parent.config.actor ?? ''))
  const outcome = typeof output === 'boolean' ? output : undefined
  const caseFlow = typeof output === 'string' ? caseWhenFlowId(parent, output) : undefined
  if (node.kind === 'start' && side === 'input') {
    const flow = { id: identity('flow'), source: node.id, target: anchor, condition: null }
    return { graph: { ...graph, nodes: [...graph.nodes, node], flows: [...graph.flows, flow] }, id: node.id }
  }
  const adjacent = graph.flows.filter(flow => !flow.loop_return && (side === 'output' ? flow.source === anchor
    && !graph.nodes.some(item => item.id === flow.target && boundaryKinds.includes(item.kind))
    && (typeof output === 'string' ? flow.id === caseFlow : outcome === undefined || flowOutcome(flow) === outcome) : flow.target === anchor))
  if (side === 'input' && !branch && adjacent.length > 1) {
    const binding = calledStartBinding(adjacent)
    const continuation = identity('flow')
    return { graph: { ...graph, nodes: [...graph.nodes, caseWhenOutputs(node) ? withCaseWhenElse(node, continuation) : node],
      flows: [...graph.flows.map(flow => flow.target === anchor && !flow.loop_return ? retargetFlow(flow, node.id) : flow),
      { id: continuation, source: node.id, target: anchor, ...outputFields(node.kind), ...binding },
      ...(node.kind === 'if' && node.config.mode ? [{ id: identity('flow'), source: node.id, target: anchor, condition: 'decision', ...binding }] : [])] }, id: node.id }
  }
  const splice = !branch && adjacent.length === 1 && node.kind !== 'end' ? adjacent[0] : undefined
  if (!splice && side === 'output' && typeof output === 'string')
    return { graph: connectActivities({ ...graph, nodes: [...graph.nodes, node] }, anchor, node.id, output), id: node.id }
  const flows = graph.flows.map(flow => flow.id === splice?.id ? retargetFlow(flow, node.id) : flow)
  const continuation = identity('flow'), source = splice || side === 'input' ? node.id : anchor
  flows.push({ id: continuation, source,
    target: splice ? splice.target : side === 'output' ? node.id : anchor,
    ...(!splice && side === 'output' ? outputFields(parent.kind, outcome) : outputFields(node.kind)),
    ...calledStartBinding(splice ? [splice] : []) })
  if (node.kind === 'if' && node.config.mode && splice) flows.push({ id: identity('flow'), source: node.id, target: splice.target, condition: 'decision',
    ...calledStartBinding([splice]) })
  return { graph: { ...graph, nodes: [...graph.nodes, caseWhenOutputs(node) && source === node.id ? withCaseWhenElse(node, continuation) : node], flows }, id: node.id }
}

function loopReturnContinuation(graph: BpmnGraph, source: string, target: string): BpmnFlow | null | undefined {
  const test = graph.nodes.find(node => node.id === target)
  if (graph.schema_version !== 'galaris.bpmn/v2' || test?.kind !== 'if' || test.exclusive_gateway ||
      graph.nodes.some(node => node.id === source && ['start', 'end', 'if', 'foreach', 'event_choice'].includes(node.kind)) ||
      graph.flows.some(flow => flow.target === target && flow.loop_return)) return undefined
  const branches = graph.flows.filter(flow => flow.source === target)
  const positive = branches.find(flow => flow.condition !== null)
  const negative = branches.find(flow => flow.condition === null)
  if (branches.length !== 2 || !positive || !negative) return undefined
  const outgoing = graph.flows.filter(flow => flow.source === source)
  if (outgoing.length > 1 || outgoing.some(flow => flow.loop_return || flow.target !== negative.target)) return undefined
  const body = new Set<string>(), pending = [positive.target]
  while (pending.length) {
    const id = pending.pop()!
    if (body.has(id)) continue
    if (id === target) return undefined
    body.add(id)
    if (id !== source) {
      const next = graph.flows.filter(flow => flow.source === id)
      if (!next.length) return undefined
      pending.push(...next.map(flow => flow.target))
    }
  }
  if (!body.has(source) || graph.flows.some(flow => flow.id !== positive.id && body.has(flow.target) && !body.has(flow.source))) return undefined
  return outgoing[0] ?? null
}

export function connectActivities(graph: BpmnGraph, source: string, target: string, output?: BranchOutput): BpmnGraph {
  const from = graph.nodes.find(node => node.id === source)
  if (!from || !graph.nodes.some(node => node.id === target)) return graph
  const cases = caseWhenOutputs(from)
  if (cases || typeof output === 'string') {
    if (!cases || typeof output !== 'string' || output !== 'else' && !cases.includes(output)) return graph
    const id = caseWhenFlowId(from, output)
    const existing = graph.flows.find(flow => flow.source === source && flow.id === id)
    if (existing) return existing.target === target ? graph : { ...graph, flows: graph.flows.map(flow => flow.id === id ? retargetFlow(flow, target) : flow) }
    const link = { id: id ?? identity('flow'), source, target, condition: null }
    const next = { ...graph, flows: [...graph.flows, link] }
    if (output === 'else') return { ...next, nodes: graph.nodes.map(node => node.id === source ? withCaseWhenElse(node, link.id) : node) }
    return setCaseWhenOutputs(next, from, cases)
  }
  const outcome = output
  if (outcome !== undefined) {
    const existing = graph.flows.find(flow => flow.source === source && flowOutcome(flow) === outcome)
    if (existing) return existing.target === target ? graph : { ...graph, flows: graph.flows.map(flow => flow.id === existing.id ? retargetFlow(flow, target) : flow) }
  } else if (graph.flows.some(flow => flow.source === source && flow.target === target)) return graph
  if (outcome === undefined && graph.token_semantics !== 'bpmn') {
    const continuation = loopReturnContinuation(graph, source, target)
    if (continuation !== undefined) {
      const flow: BpmnFlow = { id: continuation?.id ?? identity('flow'), source, target, condition: null,
        loop_return: { amount: 0, unit: 'seconds' } }
      return { ...graph, flows: continuation ? graph.flows.map(link => link.id === continuation.id ? flow : link) : [...graph.flows, flow] }
    }
  }
  return { ...graph, flows: [...graph.flows, { id: identity('flow'), source, target, ...outputFields(from.kind, outcome) }] }
}

// The editor carries the trigger on the link. The saved definition stores it as an intermediate catch.
export function expandBranchWaits(graph: BpmnGraph): BpmnGraph {
  const nodes = graph.nodes.map(node => node.body ? { ...node, body: expandBranchWaits(node.body) } : node)
  const flows = graph.flows.flatMap(flow => {
    const { branch_wait: branch, ...link } = flow
    if (!branch) return [flow]
    const { called_start_event_id, waypoints, ...head } = link
    nodes.push({ ...branch.node, config: { ...branch.node.config, branch_flow: flow.id, branch_waypoints: waypoints } })
    return [{ ...head, target: branch.node.id },
      { id: branch.continuation_id, source: branch.node.id, target: flow.target, condition: null, called_start_event_id }]
  })
  return { ...graph, nodes, flows }
}

export function collapseBranchWaits(graph: BpmnGraph): BpmnGraph {
  const branches = new Map<string, BpmnFlow>(), hidden = new Set<string>(), continuations = new Set<string>()
  const gateways = new Set(graph.nodes.filter(node => node.kind === 'event_choice').map(node => node.id))
  for (const node of graph.nodes) {
    const { branch_flow, branch_waypoints, ...config } = node.config
    if (typeof branch_flow !== 'string' || !waitKinds.includes(node.kind)) continue
    const incoming = graph.flows.filter(flow => flow.target === node.id)
    const outgoing = graph.flows.filter(flow => flow.source === node.id)
    const head = incoming[0], tail = outgoing[0]
    if (!head || !tail || incoming.length !== 1 || outgoing.length !== 1 || head.id !== branch_flow || !gateways.has(head.source)
        || tail.condition !== null || tail.loop_return || tail.foreach_branch || tail.compensation_association) continue
    branches.set(head.id, { ...head, target: tail.target, called_start_event_id: tail.called_start_event_id,
      waypoints: Array.isArray(branch_waypoints) ? branch_waypoints as DiagramPoint[] : undefined,
      branch_wait: { node: { ...node, config }, continuation_id: tail.id } })
    hidden.add(node.id)
    continuations.add(tail.id)
  }
  return {
    ...graph,
    nodes: graph.nodes.filter(node => !hidden.has(node.id))
      .map(node => node.body ? { ...node, body: collapseBranchWaits(node.body) } : node),
    flows: graph.flows.filter(flow => !continuations.has(flow.id)).map(flow => branches.get(flow.id) ?? flow),
  }
}

// Saved coordinates use the original diagram origin.
export const savedDiagramOffset = 240
export const nodeStartX = savedDiagramOffset + 50
export const attachedEventSize = 36
export const diagramGridStep = 10
export const flowGridStep = 5
export const defaultActivityWidth = 200
export const snapDiagramCoordinate = (coordinate: number, step = diagramGridStep): number =>
  Math.round(coordinate / step) * step

export function resizedActivityWidth(width: number): number {
  return Math.max(170, Math.min(600, snapDiagramCoordinate(width)))
}

export function compactWaypoints(points: DiagramPoint[]): DiagramPoint[] {
  const result: DiagramPoint[] = []
  for (const point of points) {
    const last = result.at(-1), previous = result.at(-2)
    if (last && point.x === last.x && point.y === last.y) continue
    if (previous && last && (previous.x === last.x && last.x === point.x && (last.y - previous.y) * (point.y - last.y) > 0
        || previous.y === last.y && last.y === point.y && (last.x - previous.x) * (point.x - last.x) > 0)) result.pop()
    result.push(point)
  }
  return result
}

export function dockWaypoints(points: DiagramPoint[], source: DiagramPoint, target: DiagramPoint): DiagramPoint[] {
  const first = points[0]!, second = points[1]!, last = points.at(-1)!, beforeLast = points.at(-2)!
  const startAxis = first.x === second.x ? 'x' : 'y'
  const endAxis = last.x === beforeLast.x ? 'x' : 'y'
  if (points.length === 2) {
    const along = startAxis === 'x' ? 'y' : 'x'
    const middle = (source[along] + target[along]) / 2
    return compactWaypoints([source, { ...source, [along]: middle }, { ...target, [along]: middle }, target])
  }
  const inner = points.slice(1, -1)
  inner[0] = { ...inner[0]!, [startAxis]: source[startAxis] }
  inner[inner.length - 1] = { ...inner.at(-1)!, [endAxis]: target[endAxis] }
  return compactWaypoints([source, ...inner, target])
}

export function moveDiagramSegment(points: DiagramPoint[], segment: number, coordinate: number): DiagramPoint[] {
  const start = points[segment]!, finish = points[segment + 1]!
  const axis = start.x === finish.x ? 'x' : 'y', along = axis === 'x' ? 'y' : 'x'
  if (coordinate === start[axis]) return points
  const distance = finish[along] - start[along]
  const inset = Math.sign(distance) * Math.min(16, Math.abs(distance) / 3)
  const leading = segment === 0, trailing = segment === points.length - 2
  const a = leading ? { ...start, [along]: start[along] + inset } : start
  const b = trailing ? { ...finish, [along]: finish[along] - inset } : finish
  return compactWaypoints([
    ...points.slice(0, segment), ...(leading ? [start, a] : []),
    { ...a, [axis]: coordinate }, { ...b, [axis]: coordinate },
    ...(trailing ? [b, finish] : []), ...points.slice(segment + 2),
  ])
}

export function attachedEventPosition(graph: BpmnGraph, node: BpmnNode, position: (owner: BpmnNode) => { x: number; y: number },
  width: number | ((owner: BpmnNode) => number), height: number): { x: number; y: number } | undefined {
  if (!isAttachedEvent(node)) return undefined
  const attachment = graph.flows.find(flow => flow.target === node.id)
  const owner = graph.nodes.find(candidate => candidate.id === attachment?.source && !boundaryKinds.includes(candidate.kind))
  if (!owner) return undefined
  const timers = graph.flows.filter(flow => flow.source === owner.id
    && graph.nodes.some(candidate => candidate.id === flow.target && isAttachedEvent(candidate)))
  const index = timers.findIndex(flow => flow.target === node.id)
  const point = position(owner)
  const offset = timers.length === 1 ? 0.75 : (index + 1) / (timers.length + 1)
  return { x: point.x + (typeof width === 'number' ? width : width(owner)) * offset - attachedEventSize / 2,
    y: point.y + height - attachedEventSize / 2 }
}

export function foreachRoutePoints(source: { x: number; y: number }, target: { x: number; y: number }) {
  const top = source.y - 18
  const turn = target.x - 18
  return [source, { x: source.x, y: top }, { x: turn, y: top }, { x: turn, y: target.y }, target]
}

function graphRoots(graph: BpmnGraph): Set<string> {
  const starts = graph.nodes.filter(node => node.kind === 'start')
  const targets = new Set(graph.flows.map(flow => flow.target))
  return new Set((starts.length ? [...starts, ...graph.nodes.filter(node => node.instantiate)]
    : graph.nodes.filter(node => !node.event_subprocess && node.kind !== 'link_catch' && !boundaryKinds.includes(node.kind) && !targets.has(node.id)))
    .map(node => node.id))
}

function linkTargets(graph: BpmnGraph): Map<string, string> {
  const catches = new Map(graph.nodes.filter(node => node.kind === 'link_catch' && node.link_event)
    .map(node => [node.link_event!.name, node.id]))
  const links = new Map<string, string>()
  for (const node of graph.nodes) {
    const link = linkDefinition(node)
    const target = isThrowingLink(node) && link && catches.get(link.name)
    if (target) links.set(node.id, target)
  }
  return links
}

function layoutEdges(graph: BpmnGraph): Pick<BpmnFlow, 'id' | 'source' | 'target'>[] {
  return [...graph.flows.filter(flow => !flow.loop_return),
    ...Array.from(linkTargets(graph), ([source, target]) => ({ id: source, source, target }))]
}

function backEdges(graph: BpmnGraph, edges: ReturnType<typeof layoutEdges>): Set<string> {
  const returns = new Set<string>()
  if (graph.token_semantics !== 'bpmn') return returns
  const outgoing = new Map<string, ReturnType<typeof layoutEdges>>()
  for (const flow of edges) {
    const siblings = outgoing.get(flow.source)
    if (siblings) siblings.push(flow)
    else outgoing.set(flow.source, [flow])
  }
  const seen = new Set<string>()
  const active = new Set<string>()
  for (const entry of graphRoots(graph)) {
    if (seen.has(entry)) continue
    const stack = [{ node: entry, edges: (outgoing.get(entry) ?? []).values() }]
    seen.add(entry); active.add(entry)
    while (stack.length) {
      const current = stack[stack.length - 1]!
      const next = current.edges.next()
      if (next.done) {
        stack.pop()
        active.delete(current.node)
        continue
      }
      const flow = next.value
      if (active.has(flow.target)) returns.add(flow.id)
      else if (!seen.has(flow.target)) {
        seen.add(flow.target)
        active.add(flow.target)
        stack.push({ node: flow.target, edges: (outgoing.get(flow.target) ?? []).values() })
      }
    }
  }
  return returns
}

export function sequenceFlowReturns(graph: BpmnGraph): Set<string> {
  const returns = backEdges(graph, layoutEdges(graph))
  return new Set(graph.flows.filter(flow => returns.has(flow.id)).map(flow => flow.id))
}

export function graphLayout(graph: BpmnGraph): { positions: Record<string, { x: number; y: number }>; height: number } {
  const depths = new Map<string, number>()
  const roots = graphRoots(graph)
  const edges = layoutEdges(graph)
  const returns = backEdges(graph, edges)
  // Bounded relaxation also makes malformed, disconnected drafts editable.
  for (const id of roots) depths.set(id, 0)
  for (let pass = 0; pass < graph.nodes.length; pass++) {
    let changed = false
    for (const flow of edges) {
      if (returns.has(flow.id)) continue
      const depth = depths.get(flow.source)
      if (depth !== undefined && !roots.has(flow.target) && (depths.get(flow.target) ?? -1) < depth + 1) {
        depths.set(flow.target, Math.min(graph.nodes.length, depth + 1)); changed = true
      }
    }
    if (!changed) break
  }
  const buckets = new Map<number, number>()
  const eachTargets = new Set(graph.flows.filter(flow => flow.foreach_branch === 'each').map(flow => flow.target))
  const orderedNodes = graph.nodes.map((node, index) => ({ node, index }))
    .sort((a, b) => Number(eachTargets.has(b.node.id)) - Number(eachTargets.has(a.node.id)))
  const slots = orderedNodes.map(({ node, index }) => {
    const depth = depths.get(node.id) ?? index
    const slot = buckets.get(depth) ?? 0
    const cases = caseWhenOutputs(node)
    buckets.set(depth, slot + (cases ? caseWhenHeight(cases) + 32 : 112))
    return { node, depth, slot }
  })
  const height = Math.max(168, ...Array.from(buckets.values(), height => height + 56), ...slots.map(({ node, slot }) => {
    const cases = caseWhenOutputs(node)
    const nodeHeight = cases ? caseWhenHeight(cases) + 22
      : ['start', 'end', 'if', 'inclusive', 'complex', 'parallel', 'event_choice', 'foreach'].includes(node.kind) ? 116 : 88
    return (node.y > 0 ? node.y : 48 + slot) + nodeHeight + 4
  }))
  const columnWidths = new Map<number, number>()
  for (const { node, depth } of slots)
    columnWidths.set(depth, Math.max(columnWidths.get(depth) ?? defaultActivityWidth, node.diagram_width ?? defaultActivityWidth))
  const columns = [nodeStartX]
  const lastColumn = Math.max(0, ...columnWidths.keys())
  for (let depth = 0; depth < lastColumn; depth++)
    columns.push(columns[depth]! + (columnWidths.get(depth) ?? defaultActivityWidth) + 80)
  return { height, positions: Object.fromEntries(slots.map(({ node, depth, slot }) => [node.id,
    { x: snapDiagramCoordinate(columns[depth]!),
      y: snapDiagramCoordinate((height - (buckets.get(depth) ?? 112)) / 2 + slot + 12) }])) }
}

export function persistLayout(graph: BpmnGraph): BpmnGraph {
  const layout = graphLayout(graph), saved = graph.nodes.filter(node => node.x > 0)
  const offset = saved.length ? Math.max(0, nodeStartX - Math.min(...saved.map(node => node.x))) : 0
  return { ...graph,
    flows: offset ? graph.flows.map(flow => flow.waypoints ? { ...flow, waypoints: flow.waypoints.map(point => ({ ...point, x: point.x + offset })) } : flow) : graph.flows,
    nodes: graph.nodes.map(node => ({ ...node,
    x: node.x > 0 ? node.x + offset : layout.positions[node.id]!.x,
    y: node.y <= 0 ? layout.positions[node.id]!.y : node.y,
    body: node.body ? persistLayout(node.body) : null })) }
}
