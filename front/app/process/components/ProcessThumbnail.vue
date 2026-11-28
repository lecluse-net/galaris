<template>
  <div ref="root" class="process-thumbnail process-diagram-theme" :class="{ 'process-thumbnail--compact': compact }" :aria-label="title" role="img">
    <svg v-if="preview" :viewBox="bounds" aria-hidden="true">
      <g v-for="flow in edges" :key="flow.id">
        <path :d="flow.path" class="edge" :class="{ 'edge-return': flow.returning, 'edge-association': flow.association }" />
        <path v-if="flow.defaultMark" :d="flow.defaultMark" class="edge" />
        <path v-if="flow.conditionMark" d="M0 0 6 -3.5 12 0 6 3.5 Z" :transform="flow.conditionMark" class="edge activity-condition-marker" />
      </g>
      <g v-for="node in graph?.nodes" :key="node.id" :transform="`translate(${node.x},${node.y})`">
        <ForeachNodeSymbol v-if="node.kind === 'foreach'" :x="foreachLeft" :y="foreachTop" class="process-diagram-node foreach" />
        <CaseWhenNodeSymbol v-else-if="caseWhenOutputs(node)" :title="node.title || t('nativeProcesses.caseWhen.name')"
          :outputs="caseWhenOutputs(node)!" class="process-diagram-node case-when" show-ports />
        <g v-else-if="isAttachedEvent(node)" class="process-diagram-node" :class="node.kind">
          <circle cx="18" cy="18" r="17" class="node" :stroke-dasharray="node.cancel_activity === false ? '4 3' : undefined" />
          <circle cx="18" cy="18" r="14" fill="none" stroke="var(--node-accent)" :stroke-dasharray="node.cancel_activity === false ? '4 3' : undefined" />
          <path v-if="node.kind === 'timer_boundary'" d="M18 10V18L24 21" fill="none" stroke="var(--node-accent)" stroke-width="2" />
          <ProcessSignalMarker v-else-if="node.kind === 'signal_boundary'" :throwing="false" x="8" y="8" width="20" height="20" style="color: var(--node-accent)" />
          <ProcessEscalationMarker v-else-if="node.kind === 'escalation_boundary'" :throwing="false" x="8" y="8" width="20" height="20" style="color: var(--node-accent)" />
          <ProcessCompensationMarker v-else-if="node.kind === 'compensation_boundary'" x="8" y="8" width="20" height="20" style="color: var(--node-accent)" />
          <ProcessCancelMarker v-else-if="node.kind === 'cancel_boundary'" x="8" y="8" width="20" height="20" style="color: var(--node-accent)" />
          <ProcessMultipleMarker v-else-if="node.kind === 'multiple_boundary'" :parallel="node.parallel_multiple"
            x="8" y="8" width="20" height="20" style="color: var(--node-accent)" />
          <g v-else fill="none" stroke="var(--node-accent)" stroke-width="1.5">
            <rect x="10" y="13" width="16" height="10" rx="1" />
            <path d="M10 14L18 19L26 14" />
          </g>
        </g>
        <g v-else-if="eventCircle(node)" class="process-diagram-node" :class="node.kind">
          <circle cx="90" cy="36" r="31" class="node" :class="{ 'event-end-ring': node.kind === 'end' }"
            :stroke-dasharray="node.start_interrupting === false ? '4 3' : undefined" />
          <circle v-if="isIntermediateEvent(node)" cx="90" cy="36" r="27" fill="none" stroke="var(--node-accent)" />
          <ProcessLinkMarker v-if="node.link_event" :throwing="node.kind === 'link_throw'" x="76" y="22" width="28" height="28" style="color: var(--node-accent)" />
          <ProcessMultipleMarker v-else-if="node.kind === 'multiple_throw'" throwing x="76" y="22" width="28" height="28" style="color: var(--node-accent)" />
          <ProcessSignalMarker v-else-if="isSignalEvent(node)" :throwing="node.kind === 'signal_throw' || node.end_event === 'signal'" x="76" y="22" width="28" height="28" style="color: var(--node-accent)" />
          <ProcessEscalationMarker v-else-if="node.escalation_event" :throwing="node.kind === 'escalation_throw' || node.end_event === 'escalation'"
            x="76" y="22" width="28" height="28" style="color: var(--node-accent)" />
          <ProcessCompensationMarker v-else-if="node.compensation_event" :throwing="node.kind === 'compensation_throw' || node.end_event === 'compensation'" x="76" y="22" width="28" height="28" style="color: var(--node-accent)" />
          <ProcessCancelMarker v-else-if="node.cancel_event" throwing x="76" y="22" width="28" height="28" style="color: var(--node-accent)" />
          <g v-else-if="node.kind === 'timer' || node.start_event === 'timer'" fill="none" stroke="var(--node-accent)" stroke-width="2">
            <circle cx="90" cy="36" r="15" /><path d="M90 25V36L98 41" />
          </g>
          <template v-else-if="node.kind !== 'event_none'">
            <rect x="76" y="27" width="28" height="18" rx="2" :fill="sendsMessage(node) ? 'var(--node-accent)' : 'none'" stroke="var(--node-accent)" />
            <path d="M77 28L90 38L103 28" fill="none" :stroke="sendsMessage(node) ? 'var(--node-fill)' : 'var(--node-accent)'" />
          </template>
        </g>
        <g v-else-if="gatewayDiamond(node)" class="process-diagram-node" :class="node.synchronization ? 'parallel' : node.kind">
          <polygon points="90,4 122,36 90,68 58,36" class="node" />
          <path v-if="node.synchronization" d="M80 26L90 36M80 46L90 36H101M95 30L101 36L95 42" fill="none" stroke="var(--diagram-text)" stroke-width="3" />
          <path v-else-if="node.kind === 'parallel'" d="M90 23V49M77 36H103" stroke="var(--diagram-text)" stroke-width="3" />
          <ProcessEventGatewayMarker v-else-if="node.kind === 'event_choice'" :instantiating="node.instantiate" :parallel="node.parallel_event_gateway" x="76" y="22" width="28" height="28" />
          <circle v-else-if="node.kind === 'inclusive'" cx="90" cy="36" r="12" fill="none" stroke="var(--diagram-text)" stroke-width="3" />
          <ProcessComplexGatewayMarker v-else-if="node.kind === 'complex'" x="76" y="22" />
          <path v-else-if="node.exclusive_gateway?.marker_visible" d="M81 27L99 45M99 27L81 45" stroke="var(--diagram-text)" stroke-width="3" />
        </g>
        <rect v-else width="180" height="72" :rx="['start', 'end'].includes(node.kind) ? 36 : 10" class="node process-diagram-node" :class="node.kind"
          :stroke-dasharray="node.event_subprocess ? '1 3' : undefined" />
        <rect v-if="node.transaction" x="4" y="4" width="172" height="64" rx="7" fill="none"
          stroke="var(--node-accent)" stroke-width="1.25" class="process-diagram-node" :class="node.kind" />
        <g v-if="node.kind === 'send_task' || node.kind === 'receive_task'" class="process-diagram-node" :class="node.kind">
          <circle v-if="node.instantiate" cx="18.5" cy="15" r="11" fill="none" stroke="var(--node-accent)" />
          <rect x="10" y="9" width="17" height="12" rx="1" :fill="node.kind === 'send_task' ? 'var(--node-accent)' : 'none'" stroke="var(--node-accent)" />
          <path d="M11 10L18.5 16L26 10" fill="none" :stroke="node.kind === 'send_task' ? 'var(--node-fill)' : 'var(--node-accent)'" />
        </g>
        <g v-if="node.event_subprocess" stroke="var(--diagram-text)" fill="none">
          <circle cx="16" cy="16" r="8" :stroke-dasharray="eventSubprocessStart(node)?.start_interrupting === false ? '2 2' : undefined" />
          <path v-if="eventSubprocessStart(node)?.start_event === 'timer'" d="M16 11V16L20 18" />
          <g v-else-if="eventSubprocessStart(node)?.start_event === 'message'">
            <rect x="11.5" y="13" width="9" height="6" />
            <path d="M12 14L16 17L20 14" />
          </g>
          <ProcessSignalMarker v-else-if="eventSubprocessStart(node)?.start_event === 'signal'" :throwing="false" x="10" y="10" width="12" height="12" />
          <ProcessEscalationMarker v-else-if="eventSubprocessStart(node)?.start_event === 'escalation'" :throwing="false" x="10" y="10" width="12" height="12" />
          <ProcessCompensationMarker v-else-if="eventSubprocessStart(node)?.start_event === 'compensation'" x="10" y="10" width="12" height="12" />
          <path v-else d="M13 16L17 11L16 15H19L14 21L15 16Z" />
        </g>
        <circle v-if="node.end_event === 'terminate'" cx="90" :cy="node.title ? 24 : 36" r="9" fill="var(--diagram-text)" />
        <path v-else-if="node.end_event === 'error'" d="M83 34L95 18L92 31H98L86 46L89 34Z" fill="var(--diagram-text)" />
        <text v-if="!caseWhenOutputs(node) && (node.title || node.link_event?.name)" :x="isAttachedEvent(node) ? 18 : 90" :y="isAttachedEvent(node) ? 51 : conditionalGateway(node) ? -5 : gatewayDiamond(node) || eventCircle(node) ? 86 : node.kind === 'foreach' ? foreachTop + foreachSymbol.height + 22 : node.end_event ? 56 : 42" :class="{ 'foreach-title': node.kind === 'foreach' }" text-anchor="middle">{{ (node.title || node.link_event?.name || '').slice(0, 24) }}</text>
        <ProcessActivityMarker v-if="node.kind === 'subprocess' || loopMarker(node)" :embedded="Boolean(node.body)"
          :loop="loopMarker(node)" x="75" y="53" width="30" height="12" />
        <ProcessCompensationMarker v-if="node.is_for_compensation" :x="node.body || loopMarker(node) ? 102 : 81" y="51" width="18" height="16" />
        <circle v-if="actorColors[node.id]" :cx="isAttachedEvent(node) ? 29 : gatewayDiamond(node) || eventCircle(node) ? 112 : 168"
          cy="9" r="5" :fill="actorColors[node.id]" stroke="var(--diagram-preview-surface)" stroke-width="2" />
      </g>
    </svg>
    <q-icon v-else name="account_tree" size="48px" color="primary" />
    <q-badge v-if="run" class="process-thumbnail-run" color="primary"><q-icon name="play_arrow" size="20px" /><q-tooltip>{{ t('nativeProcesses.resources.run') }}</q-tooltip></q-badge>
  </div>
</template>
<script setup lang="ts">
import '../processDiagram.css'
import { computed, onBeforeUnmount, onMounted, shallowRef, useTemplateRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { queuePreview, solaireCss } from '@/core/util'
import { processResourceService, type ProcessResourcePreview } from '../services/processResourceService'
import { eventSubprocessStart, foreachRoutePoints, persistLayout, loopMarker, attachedEventPosition, attachedEventSize, conditionalGateway, sequenceFlowReturns, defaultSequenceFlow, activityConditionOffset, isAttachedEvent, isIntermediateEvent, isSignalEvent, caseWhenOutputs, caseWhenHeight, caseWhenPortPoint } from '../graphEditing'
import ForeachNodeSymbol, { foreachSymbol } from './ForeachNodeSymbol.vue'
import { automaticActivity, nodeActorKey, processActors } from '../graphEditing'
import CaseWhenNodeSymbol from './CaseWhenNodeSymbol.vue'
import ProcessActivityMarker from './ProcessActivityMarker.vue'
import ProcessEventGatewayMarker from './ProcessEventGatewayMarker.vue'
import ProcessComplexGatewayMarker from './ProcessComplexGatewayMarker.vue'
import ProcessEscalationMarker from './ProcessEscalationMarker.vue'
import ProcessCompensationMarker from './ProcessCompensationMarker.vue'
import ProcessCancelMarker from './ProcessCancelMarker.vue'
import ProcessMultipleMarker from './ProcessMultipleMarker.vue'
import ProcessLinkMarker from './ProcessLinkMarker.vue'
import ProcessSignalMarker from './ProcessSignalMarker.vue'
const { uri, agentId = null, title, compact = false } = defineProps<{ uri: string; agentId?: number | null; title: string; compact?: boolean }>()
const { t } = useI18n()
const root = useTemplateRef<HTMLElement>('root')
const preview = shallowRef<ProcessResourcePreview | null>(null)
const run = computed(() => uri.startsWith('galaris://processes/runs/'))
const graph = computed(() => {
  if (!preview.value) return null
  const layout = persistLayout(preview.value.graph)
  const events = layout.nodes.filter(isAttachedEvent)
  return { ...layout, nodes: [...layout.nodes.filter(node => !isAttachedEvent(node)), ...events.map(node => ({
    ...node, ...attachedEventPosition(layout, node, owner => owner, 180, 72),
  }))] }
})
const foreachLeft = 90 - foreachSymbol.width / 2
const actorColors = computed(() => {
  if (!graph.value) return {}
  const actors = new Map(processActors(graph.value).map(actor => [actor.id, actor]))
  return Object.fromEntries(graph.value.nodes.filter(node => !automaticActivity(node)).map(node => [
    node.id, solaireCss[actors.get(nodeActorKey(node))?.color ?? 'gray'].accent,
  ]))
})
const foreachTop = 36 - foreachSymbol.sidePortY
function nodeBottom(node: Parameters<typeof isIntermediateEvent>[0]): number {
  const cases = caseWhenOutputs(node)
  return node.y + (cases ? caseWhenHeight(cases) : 72)
}
const returnBaseline = computed(() => Math.max(72, ...(graph.value?.nodes ?? []).map(nodeBottom)) + 18)
const standardReturns = computed(() => graph.value ? sequenceFlowReturns(graph.value) : new Set<string>())
const bounds = computed(() => {
  const nodes = graph.value?.nodes ?? []
  const left = Math.min(0, ...nodes.map(node => node.x)) - 20
  const top = Math.min(0, ...nodes.map(node => node.y + (node.kind === 'foreach' ? foreachTop - 18 : 0))) - 20
  const bottom = Math.max(standardReturns.value.size || graph.value?.flows.some(flow => flow.loop_return) ? returnBaseline.value + 12 : 100,
    ...nodes.map(node => nodeBottom(node) + 20))
  return `${left} ${top} ${Math.max(200, ...nodes.map(node => node.x + 200)) - left} ${bottom - top}`
})
const eventCircle = (node: Parameters<typeof isIntermediateEvent>[0]) => isIntermediateEvent(node) || node.start_event === 'timer' || node.start_event === 'message' || node.start_event === 'signal' || node.end_event === 'message' || node.end_event === 'signal' || Boolean(node.escalation_event || node.compensation_event || node.cancel_event)
const sendsMessage = (node: Parameters<typeof isIntermediateEvent>[0]) => node.kind === 'message_throw' || node.end_event === 'message'
const gatewayDiamond = (node: Parameters<typeof isIntermediateEvent>[0]) => node.kind === 'parallel' || node.kind === 'event_choice' || Boolean(conditionalGateway(node))
const edges = computed(() => (graph.value?.flows ?? []).flatMap(flow => {
  const workflow = graph.value
  if (!workflow) return []
  const start = workflow.nodes.find(node => node.id === flow.source), end = workflow.nodes.find(node => node.id === flow.target)
  if (!start || !end || isAttachedEvent(end)) return []
  const each = flow.foreach_branch === 'each'
  const sourceGateway = conditionalGateway(start)
  const defaultFlow = defaultSequenceFlow(start) === flow.id
  const startCases = caseWhenOutputs(start), endCases = caseWhenOutputs(end)
  const caseExit = startCases && caseWhenPortPoint(startCases, defaultFlow ? 'else' : flow.id)
  const caseEntry = endCases && caseWhenPortPoint(endCases)
  const offset = activityConditionOffset(workflow, flow, 72)
  const x1 = start.x + (caseExit?.x ?? (start.kind === 'foreach' ? foreachLeft + (each ? foreachSymbol.eachPortX : foreachSymbol.donePortX)
    : isAttachedEvent(start) ? attachedEventSize : defaultFlow ? 90 : gatewayDiamond(start) || eventCircle(start) ? 122 : 180))
  const y1 = start.y + (caseExit?.y ?? (each ? foreachTop + foreachSymbol.eachPortY : isAttachedEvent(start) ? attachedEventSize / 2
    : defaultFlow ? sourceGateway ? 68 : 72 : offset ?? 36))
  const x2 = end.x + (caseEntry?.x ?? (end.kind === 'foreach' ? foreachLeft + foreachSymbol.inputPortX : gatewayDiamond(end) || eventCircle(end) ? 58 : 0))
  const y2 = end.y + (caseEntry?.y ?? 36)
  const baseline = Math.max(y1 + 18, y2)
  const returning = Boolean(flow.loop_return || standardReturns.value.has(flow.id))
  const path = returning
    ? `M${x1} ${y1} H${x1 + (defaultFlow ? 0 : 12)} V${returnBaseline.value} H${x2 - 12} V${y2} H${x2}`
    : each ? `M${foreachRoutePoints({ x: x1, y: y1 }, { x: x2, y: y2 }).map(point => `${point.x} ${point.y}`).join(' L')}`
    : defaultFlow ? `M${x1} ${y1} V${baseline} H${x2 - 12} V${y2} H${x2}`
    : `M${x1} ${y1} L${x2} ${y2}`
  const angle = returning ? 0 : Math.atan2(y2 - y1, x2 - x1) * 180 / Math.PI
  const conditionMark = offset !== null ? `translate(${x1} ${y1}) rotate(${angle})` : ''
  return [{ id: flow.id, path, returning: Boolean(flow.loop_return), association: flow.compensation_association,
    defaultMark: defaultFlow ? `M${x1 - 5} ${y1 + 7} l10 4` : '', conditionMark }]
}))
let observer: IntersectionObserver | undefined, request: AbortController | undefined, visible = false
function load(): void {
  request?.abort(); preview.value = null
  if (!visible) return
  const controller = new AbortController(); request = controller
  void queuePreview(() => processResourceService.preview(uri, agentId, controller.signal, true), controller.signal)
    .then(value => { if (!controller.signal.aborted) preview.value = value })
    .catch(() => { /* Opening remains available when the miniature is unavailable. */ })
}
watch(() => [uri, agentId], load)
onMounted(() => {
  observer = new IntersectionObserver(entries => {
    const next = entries.some(entry => entry.isIntersecting)
    if (next !== visible) { visible = next; load() }
  }, { rootMargin: '100px' })
  if (root.value) observer.observe(root.value)
})
onBeforeUnmount(() => { request?.abort(); observer?.disconnect() })
</script>
<style scoped>
.process-thumbnail { position: relative; width: 100%; height: 100%; min-height: 86px; display: grid; place-items: center; background: var(--diagram-preview-surface); }
.process-thumbnail > svg { width: 100%; height: 100%; }
.process-thumbnail--compact { height: auto; min-height: 0; }
.process-thumbnail--compact > svg { height: auto; max-height: 100px; }
.edge { fill: none; stroke: var(--diagram-line); stroke-width: 1.8; }
.edge.activity-condition-marker { fill: var(--diagram-preview-surface); }
.edge-return { stroke-dasharray: 6 4; }
.edge-association { stroke-dasharray: 2 4; }
.node { fill: var(--node-fill); stroke: var(--node-accent); stroke-width: var(--node-border-width); }
.node.event-end-ring { stroke-width: 3.5px; }
text { fill: var(--diagram-text); font-size: 15px; font-weight: 700; }
.foreach-title { font-weight: normal; }
.process-thumbnail-run { position: absolute; bottom: 4px; right: 4px; }
</style>
