<template>
  <section class="diagram-editor process-diagram-theme" :class="{ fullscreen: isFullscreen, readonly }" :aria-label="t('nativeProcesses.diagram')">
    <div class="diagram-toolbar">
      <div v-if="showGuide || $slots['toolbar-leading']" class="diagram-toolbar-context">
        <slot name="toolbar-leading" />
        <div v-if="showGuide" class="diagram-guide"><q-icon name="touch_app" size="18px" />{{ t(readonly ? 'nativeProcesses.diagramReadHint' : 'nativeProcesses.handleHint') }}</div>
      </div>
      <div class="row items-center q-gutter-sm">
        <slot name="toolbar-actions" />
        <q-btn v-if="!readonly" outline color="warning" icon="auto_fix_high" :label="t('nativeProcesses.arrange')" @click="arrange" />
        <GraphViewControls>
          <q-btn outline round dense color="primary" icon="add" :aria-label="t('nativeProcesses.zoomIn')" :disable="zoom >= 1.5" @click="zoom = Math.min(1.5, zoom + .1)">
            <q-tooltip>{{ t('nativeProcesses.zoomIn') }}</q-tooltip>
          </q-btn>
          <q-btn outline round dense color="primary" icon="remove" :aria-label="t('nativeProcesses.zoomOut')" :disable="zoom <= .2" @click="zoom = Math.max(.2, zoom - .1)">
            <q-tooltip>{{ t('nativeProcesses.zoomOut') }}</q-tooltip>
          </q-btn>
          <q-btn outline round dense color="primary" icon="fit_screen" :aria-label="t('nativeProcesses.fitDiagram')" @click="fit">
            <q-tooltip>{{ t('nativeProcesses.fitDiagram') }}</q-tooltip>
          </q-btn>
          <q-btn outline  dense color="primary" :label="`${Math.round(zoom * 100)}%`" :aria-label="t('nativeProcesses.resetZoom')" @click="zoom = 1">
            <q-tooltip>{{ t('nativeProcesses.resetZoom') }}</q-tooltip>
          </q-btn>
          <q-btn flat round dense color="primary" :icon="isFullscreen ? 'fullscreen_exit' : 'fullscreen'" :aria-label="t(isFullscreen ? 'nativeProcesses.exitFullscreen' : 'nativeProcesses.fullscreen')"
            :aria-pressed="isFullscreen" :loading="fullscreenBusy" @click="toggleFullscreen">
            <q-tooltip>{{ t(isFullscreen ? 'nativeProcesses.exitFullscreen' : 'nativeProcesses.fullscreen') }}</q-tooltip>
          </q-btn>
        </GraphViewControls>
      </div>
    </div>
    <slot name="toolbar-notices" />
    <div class="diagram-content">
    <div class="diagram-main">
    <div ref="scroll" class="bpmn-scroll" :class="{ 'bpmn-scroll--embedded': embedded }"
      :tabindex="embedded ? 0 : undefined" :role="embedded ? 'group' : undefined" :aria-label="embedded ? t('nativeProcesses.diagram') : undefined"
      @pointerdown="embedded && $event.stopPropagation()" @keydown="embedded && $event.stopPropagation()"
      @keydown.esc="cancelDrag()">
      <div class="diagram-scale" :style="{ width: `${width * zoom}px`, height: `${height * zoom}px` }">
        <div class="diagram-board" :style="{ width: `${width}px`, height: `${height}px`, transform: `scale(${zoom})` }" @pointermove="move" @pointerup="stop" @pointercancel="cancelDrag">
          <svg class="flow-surface" :width="width" :height="height" :viewBox="`0 0 ${width} ${height}`" aria-hidden="true">
            <defs>
              <marker :id="arrowId" viewBox="0 0 10 10" markerWidth="8" markerHeight="8" refX="10" refY="5" orient="auto"><path d="M0 0 L10 5 L0 10 Z" /></marker>
              <marker :id="`${arrowId}-association`" viewBox="0 0 10 10" markerWidth="8" markerHeight="8" refX="9" refY="5" orient="auto"><path class="association-arrow" d="M1 1L9 5L1 9" /></marker>
            </defs>
            <g v-for="flow in visibleFlows" :key="flow.id" class="flow" :class="{ 'flow-selected': selectedFlow === flow.id, 'flow-return': flow.loop_return, 'flow-association': flow.compensation_association }">
              <path class="flow-line" :d="flowPath(flow)" :marker-end="`url(#${arrowId}${flow.compensation_association ? '-association' : ''})`" />
              <path v-if="!readonly" class="flow-hit" :data-route-flow="flow.id" :d="flowPath(flow)"
                @pointerdown.stop="beginRoute($event, flow)" @lostpointercapture="cancelGeometry" />
              <path v-if="isDefaultFlow(flow)" class="flow-line" :d="defaultFlowMarker(flow)" />
              <path v-else-if="isActivityCondition(flow)" class="flow-line activity-condition-marker" :d="activityConditionMarker(flow)" />
            </g>
            <path v-if="linkDrag?.moved" class="flow-line connection-preview" :d="connectionPreviewPath" :marker-end="`url(#${arrowId})`" />
          </svg>
          <button v-for="flow in visibleFlows" :key="flow.id" class="flow-label" :class="{ conditional: !caseWhenNodes.has(flow.source) && (flow.condition || isDefaultFlow(flow) || isBinaryFlow(flow) || flow.loop_return || flow.branch_wait || flow.foreach_branch === 'done'), selected: selectedFlow === flow.id }"
            :style="flowLabelStyles[flow.id]" :aria-label="flow.compensation_association ? t('nativeProcesses.compensation.association') : flow.loop_return ? t('nativeProcesses.loopReturn.name') : t('nativeProcesses.flow', { source: flow.source, target: flow.target })"
            :data-flow-label="flow.id" :aria-keyshortcuts="!readonly && !flow.compensation_association ? 'Delete' : undefined"
            :aria-description="flow.branch_wait ? nodeActors[flow.branch_wait.node.id]?.label : undefined"
            @click="emit('flow', flow.id)" @keydown="flowKey($event, flow)">
            <span v-if="flow.branch_wait" class="flow-actor-dot" :title="nodeActors[flow.branch_wait.node.id]?.label"
              :style="{ backgroundColor: nodeActors[flow.branch_wait.node.id]?.color }" />
            {{ flowLabel(flow) }}
            <q-menu v-if="selectedFlow === flow.id && $slots.inspector" :model-value="true" no-parent-event anchor="bottom middle" self="top middle" :offset="[0, 12]"
              class="process-context-form" max-height="min(420px, 60vh)" role="dialog" :aria-label="t('nativeProcesses.flowSettings')"
              @update:model-value="value => { if (!value) emit('dismiss', 'flow', flow.id) }">
              <slot name="inspector" />
            </q-menu>
          </button>
          <div v-for="node in modelValue.nodes" :key="node.id" class="node-wrap process-diagram-node" :class="[diagramKind(node), statusClass(node), { 'intermediate-event': isIntermediateEvent(node), selected: selected === node.id, dragging: drag?.id === node.id && drag.moved }]"
            :data-process-node="node.id" :style="{ left: `${position(node).x}px`, top: `${position(node).y}px`, ...nodeSizeStyle(node) }">
            <button class="node-card" :class="{ 'connect-target': linkDrag?.moved && canConnect(node, linkDrag.side) }" :aria-label="`${nodeTitle(node)} · ${node.id}`"
              :aria-description="nodeActors[node.id]?.label" :aria-pressed="selected === node.id" :aria-current="node.kind !== 'start' && ['running', 'waiting'].includes(statuses[node.id] ?? '') ? 'step' : undefined"
              @pointerdown="begin($event, node.id)" @lostpointercapture="cancelDrag" @keydown="key($event, node.id)" @click="selectNode($event, node.id)">
              <ForeachNodeSymbol v-if="node.kind === 'foreach'" />
              <CaseWhenNodeSymbol v-else-if="caseWhenOutputs(node)" :title="nodeTitle(node)" :outputs="caseWhenOutputs(node)!" :show-ports="readonly" />
              <template v-else>
                <ProcessNodeFrame :radius="isEvent(node) ? 32 : isGateway(node) ? 0 : 10" :dotted="node.event_subprocess"
                  :transaction="Boolean(node.transaction)" :boundary="isAttachedEvent(node)" :intermediate="isIntermediateEvent(node)" :dashed="node.start_interrupting === false || node.cancel_activity === false" />
                <span v-if="node.event_subprocess" class="event-subprocess-trigger" :class="{ 'non-interrupting': eventSubprocessStart(node)?.start_interrupting === false }">
                  <ProcessEscalationMarker v-if="eventSubprocessStart(node)?.start_event === 'escalation'" :throwing="false" width="12" height="12" />
                  <ProcessCompensationMarker v-else-if="eventSubprocessStart(node)?.start_event === 'compensation'" width="12" height="12" />
                  <q-icon v-else :name="eventSubprocessIcon(node)" size="12px" />
                </span>
                <ProcessEventGatewayMarker v-if="node.kind === 'event_choice'" :instantiating="node.instantiate" :parallel="node.parallel_event_gateway" class="node-symbol" />
                <ProcessComplexGatewayMarker v-else-if="node.kind === 'complex' && !node.synchronization" class="node-symbol" />
                <ProcessMultipleMarker v-else-if="node.kind === 'multiple_boundary'" :parallel="node.parallel_multiple"
                  width="20" height="20" class="node-symbol" />
                <ProcessMultipleMarker v-else-if="node.kind === 'multiple_throw'" throwing width="28" height="28" class="node-symbol" />
                <ProcessLinkMarker v-else-if="node.link_event" :throwing="node.kind === 'link_throw'" width="28" height="28" class="node-symbol" />
                <ProcessSignalMarker v-else-if="isSignalEvent(node)" :throwing="node.kind === 'signal_throw' || node.end_event === 'signal'" :width="isAttachedEvent(node) ? 20 : 28" :height="isAttachedEvent(node) ? 20 : 28" class="node-symbol" />
                <ProcessEscalationMarker v-else-if="node.escalation_event" :throwing="node.kind === 'escalation_throw' || node.end_event === 'escalation'"
                  :width="isAttachedEvent(node) ? 20 : 28" :height="isAttachedEvent(node) ? 20 : 28" class="node-symbol" />
                <ProcessCompensationMarker v-else-if="node.compensation_event" :throwing="node.kind === 'compensation_throw' || node.end_event === 'compensation'"
                  :width="isAttachedEvent(node) ? 20 : 28" :height="isAttachedEvent(node) ? 20 : 28" class="node-symbol" />
                <ProcessCancelMarker v-else-if="node.cancel_event" :throwing="node.end_event === 'cancel'"
                  :width="isAttachedEvent(node) ? 20 : 28" :height="isAttachedEvent(node) ? 20 : 28" class="node-symbol" />
                <span v-else-if="nodeIcon(node) && !markedSubprocess(node)" class="node-symbol" :class="{ 'terminate-symbol': node.end_event, 'instantiating-receive-symbol': node.instantiate }"><q-icon :name="nodeIcon(node)" :size="isAttachedEvent(node) ? '20px' : isEvent(node) ? '28px' : isGateway(node) ? '22px' : '14px'" /></span>
              </template>
              <span v-if="!isEvent(node) && !isGateway(node) && (!markedSubprocess(node) || node.title)" class="node-copy">
                <strong>{{ node.title || t('nativeProcesses.untitledActivity') }}</strong>
                <span v-if="!structureOnly && !markedSubprocess(node)" class="node-kind">{{ activityTypeLabel(node) }}</span>
              </span>
              <ProcessActivityMarker v-if="markedSubprocess(node) || loopMarker(node)" :embedded="Boolean(node.body)"
                :loop="loopMarker(node)" class="node-activity-marker" />
              <span v-else-if="node.body" class="body-indicator"><q-icon name="add_box" size="16px" /></span>
              <ProcessCompensationMarker v-if="node.is_for_compensation" class="node-activity-marker compensation-activity-marker" width="18" height="16" />
              <span v-if="nodeActors[node.id]" class="node-actor-dot" aria-hidden="true"
                :title="nodeActors[node.id]?.label" :style="{ backgroundColor: nodeActors[node.id]?.color }" />
              <q-menu v-if="selected === node.id && $slots.inspector && !drag?.moved" :model-value="true" no-parent-event anchor="bottom middle" self="top middle" :offset="[0, 12]"
                class="process-context-form process-activity-form" :max-height="readonly ? 'min(520px, 70vh)' : 'min(420px, 60vh)'" role="dialog" :aria-label="inspectorLabel || t('nativeProcesses.activitySettings')"
                @update:model-value="value => { if (!value) emit('dismiss', 'node', node.id) }">
                <slot name="inspector" />
              </q-menu>
            </button>
            <div v-if="hasDiagramTitle(node)" class="event-title">{{ nodeTitle(node) }}</div>
            <ProcessRunStatusBadge v-if="node.kind !== 'start' && statuses[node.id]" class="node-badge" :status="statuses[node.id]!" variant="diagram" />
            <q-btn v-if="!readonly && selected === node.id && resizable(node)" flat dense round color="primary" icon="drag_indicator"
              class="resize-activity" :aria-label="t('nativeProcesses.resizeActivity', { title: nodeTitle(node) })"
              @pointerdown.stop="beginResize($event, node)" @lostpointercapture="cancelGeometry" @keydown.stop="resizeKey($event, node)" />
            <template v-if="!readonly">
              <button v-for="port in ports(node)" :key="`${port.side}-${port.outcome}`"
                class="port" :class="[port.side, { 'output-true': port.outcome === true, 'output-false': port.outcome === false }]" :aria-label="portLabel(node, port)"
                :style="portStyle(node, port.side, port.outcome)" :data-flow-port="port.side" :data-flow-outcome="port.outcome"
                @pointerdown.stop="beginLink($event, node.id, port.side, port.outcome)" @lostpointercapture="cancelLink"
                @click.capture="portClick" @keydown.stop @keydown.esc.prevent="cancelDrag()">
                <span v-if="typeof port.outcome === 'boolean' && !(node.kind === 'foreach' && port.outcome === false) && !adjacent(node.id, port.side, port.outcome).length" class="port-outcome">{{ t(branchLabel(node.kind, port.outcome)) }}</span>
                <q-menu v-if="!(node.kind === 'event_choice' && node.instantiate)" :model-value="openHandle === handleKey(node, port)" anchor="bottom middle" self="top middle" class="handle-menu"
                  @update:model-value="updateHandleMenu(handleKey(node, port), $event)">
                  <q-list style="min-width: 240px">
                    <template v-if="port.side === 'input' || !adjacent(node.id, port.side, port.outcome).some(flow => flow.loop_return)">
                      <q-item-label v-if="port.side === 'output'" header>{{ t(node.kind === 'event_choice' ? 'nativeProcesses.addBranch' : 'nativeProcesses.continueFlow') }}</q-item-label>
                      <ProcessActivityMenuItems :typed="typedGraph"
                        :allow-start="port.side === 'input' && canInsertStart(node)"
                        :allow-end="port.side === 'output' && !adjacent(node.id, port.side, port.outcome).length"
                        @select="kind => add(node.id, port.side, kind, port.side === 'output' && node.kind === 'event_choice', port.outcome)" />
                    <template v-if="port.side === 'output' && port.outcome === undefined && adjacent(node.id, port.side).length && node.kind !== 'event_choice'">
                      <q-item v-if="!node.synchronization" clickable><q-item-section avatar><q-icon name="call_split" /></q-item-section><q-item-section>{{ t('nativeProcesses.addBranch') }}</q-item-section>
                        <ContextSubmenu><q-list><ProcessActivityMenuItems :typed="typedGraph"
                          @select="kind => add(node.id, port.side, kind, true)" /></q-list></ContextSubmenu>
                      </q-item>
                    </template>
                    <q-item v-if="port.side === 'output' && canAttachErrorBoundary(modelValue, node)" clickable v-close-popup @click="addErrorBoundary(node)">
                      <q-item-section avatar><q-icon :name="nodeIcons.error_boundary" /></q-item-section>
                      <q-item-section>{{ t('nativeProcesses.addErrorBoundary') }}</q-item-section>
                    </q-item>
                    </template>
                    <q-item v-for="flow in adjacent(node.id, port.side, port.outcome).filter(flow => flow.loop_return)" :key="flow.id" clickable v-close-popup @click="emit('flow', flow.id)">
                      <q-item-section avatar><q-icon name="edit" /></q-item-section>
                      <q-item-section>{{ t('nativeProcesses.loopReturn.name') }}</q-item-section>
                    </q-item>
                  </q-list>
                </q-menu>
              </button>
            </template>
            <div v-if="overlays[node.id]" class="overlay" :style="{ top: `${overlayTop(node)}px` }">{{ overlays[node.id] }}</div>
          </div>
        </div>
      </div>
    </div>
    </div>
    </div>
    <Teleport to="body">
      <div v-if="drag?.moved && draggedNode" class="node-wrap drag-preview selected process-diagram-theme process-diagram-node" :class="[diagramKind(draggedNode), statusClass(draggedNode), { 'intermediate-event': isIntermediateEvent(draggedNode) }]" :style="dragPreviewStyle" aria-hidden="true">
        <div class="node-card">
          <ForeachNodeSymbol v-if="draggedNode.kind === 'foreach'" />
          <CaseWhenNodeSymbol v-else-if="caseWhenOutputs(draggedNode)" :title="nodeTitle(draggedNode)" :outputs="caseWhenOutputs(draggedNode)!" />
          <template v-else>
            <ProcessNodeFrame :radius="isEvent(draggedNode) ? 32 : isGateway(draggedNode) ? 0 : 10" :dotted="draggedNode.event_subprocess"
              :transaction="Boolean(draggedNode.transaction)" :boundary="isAttachedEvent(draggedNode)"
              :intermediate="isIntermediateEvent(draggedNode)" :dashed="draggedNode.start_interrupting === false || draggedNode.cancel_activity === false" />
            <span v-if="draggedNode.event_subprocess" class="event-subprocess-trigger" :class="{ 'non-interrupting': eventSubprocessStart(draggedNode)?.start_interrupting === false }">
              <ProcessEscalationMarker v-if="eventSubprocessStart(draggedNode)?.start_event === 'escalation'" :throwing="false" width="12" height="12" />
              <ProcessCompensationMarker v-else-if="eventSubprocessStart(draggedNode)?.start_event === 'compensation'" width="12" height="12" />
              <q-icon v-else :name="eventSubprocessIcon(draggedNode)" size="12px" />
            </span>
            <ProcessEventGatewayMarker v-if="draggedNode.kind === 'event_choice'" :instantiating="draggedNode.instantiate" :parallel="draggedNode.parallel_event_gateway" class="node-symbol" />
            <ProcessComplexGatewayMarker v-else-if="draggedNode.kind === 'complex' && !draggedNode.synchronization" class="node-symbol" />
            <ProcessMultipleMarker v-else-if="draggedNode.kind === 'multiple_boundary'" :parallel="draggedNode.parallel_multiple"
              width="20" height="20" class="node-symbol" />
            <ProcessMultipleMarker v-else-if="draggedNode.kind === 'multiple_throw'" throwing width="28" height="28" class="node-symbol" />
            <ProcessLinkMarker v-else-if="draggedNode.link_event" :throwing="draggedNode.kind === 'link_throw'" width="28" height="28" class="node-symbol" />
            <ProcessSignalMarker v-else-if="isSignalEvent(draggedNode)" :throwing="draggedNode.kind === 'signal_throw' || draggedNode.end_event === 'signal'" width="28" height="28" class="node-symbol" />
            <ProcessEscalationMarker v-else-if="draggedNode.escalation_event" :throwing="draggedNode.kind === 'escalation_throw' || draggedNode.end_event === 'escalation'" width="28" height="28" class="node-symbol" />
            <ProcessCompensationMarker v-else-if="draggedNode.compensation_event" :throwing="draggedNode.kind === 'compensation_throw' || draggedNode.end_event === 'compensation'" width="28" height="28" class="node-symbol" />
            <ProcessCancelMarker v-else-if="draggedNode.cancel_event" :throwing="draggedNode.end_event === 'cancel'" width="28" height="28" class="node-symbol" />
            <span v-else-if="nodeIcon(draggedNode) && !markedSubprocess(draggedNode)" class="node-symbol" :class="{ 'terminate-symbol': draggedNode.end_event, 'instantiating-receive-symbol': draggedNode.instantiate }"><q-icon :name="nodeIcon(draggedNode)" :size="isEvent(draggedNode) ? '28px' : isGateway(draggedNode) ? '22px' : '14px'" /></span>
          </template>
          <span v-if="!isEvent(draggedNode) && !isGateway(draggedNode) && (!markedSubprocess(draggedNode) || draggedNode.title)" class="node-copy">
            <strong>{{ draggedNode.title || t('nativeProcesses.untitledActivity') }}</strong>
            <span v-if="!markedSubprocess(draggedNode)" class="node-kind">{{ activityTypeLabel(draggedNode) }}</span>
          </span>
          <ProcessActivityMarker v-if="markedSubprocess(draggedNode) || loopMarker(draggedNode)" :embedded="Boolean(draggedNode.body)"
            :loop="loopMarker(draggedNode)" class="node-activity-marker" />
          <span v-else-if="draggedNode.body" class="body-indicator"><q-icon name="add_box" size="16px" /></span>
        </div>
        <div v-if="hasDiagramTitle(draggedNode)" class="event-title">{{ nodeTitle(draggedNode) }}</div>
        <ProcessRunStatusBadge v-if="draggedNode.kind !== 'start' && statuses[draggedNode.id]" class="node-badge" :status="statuses[draggedNode.id]!" variant="diagram" />
        <template v-if="!readonly">
          <span v-for="port in ports(draggedNode)" :key="`${port.side}-${port.outcome}`" class="port"
            :class="[port.side, { 'output-true': port.outcome === true, 'output-false': port.outcome === false }]" :style="portStyle(draggedNode, port.side, port.outcome)" />
        </template>
      </div>
    </Teleport>
  </section>
</template>

<script setup lang="ts">
import '../processDiagram.css'
import { computed, ref, shallowRef, useId, watch, onMounted, onBeforeUnmount } from 'vue'
import { useI18n } from 'vue-i18n'
import { ContextSubmenu, GraphViewControls } from '@/core/util'
import ProcessRunStatusBadge from './ProcessRunStatusBadge.vue'
import type { BpmnGraph, BpmnNode, BpmnFlow, DiagramPoint } from '../services/nativeProcessService'
import { activityLabelKey, eventSubprocessIcon, eventSubprocessStart, nodeKindLabelKey, nodeIcons, graphLayout, insertActivity, connectActivities, automaticActivity, nodeActorKey, processActors, relativeActors, canAttachErrorBoundary, attachErrorBoundary, boundaryKinds, flowOutcome, foreachRoutePoints, savedDiagramOffset, nodeStartX, loopMarker, attachedEventPosition, attachedEventSize, conditionalGateway, sequenceFlowReturns, defaultSequenceFlow, hasActivityFlows, activityConditionOffset, canRemoveNode, isAttachedEvent, isIntermediateEvent, isSignalEvent, isThrowingLink,
  compactWaypoints, defaultActivityWidth, diagramGridStep, flowGridStep, dockWaypoints, moveDiagramSegment, resizedActivityWidth, snapDiagramCoordinate,
  caseWhenOutputs, caseWhenWidth, caseWhenHeight, caseWhenPortPoint, caseWhenFlowId,
  type ActivityKind, type BranchOutput } from '../graphEditing'
import ProcessActivityMenuItems from './ProcessActivityMenuItems.vue'
import ForeachNodeSymbol, { foreachSymbol } from './ForeachNodeSymbol.vue'
import CaseWhenNodeSymbol from './CaseWhenNodeSymbol.vue'
import ProcessActivityMarker from './ProcessActivityMarker.vue'
import ProcessEventGatewayMarker from './ProcessEventGatewayMarker.vue'
import ProcessComplexGatewayMarker from './ProcessComplexGatewayMarker.vue'
import ProcessLinkMarker from './ProcessLinkMarker.vue'
import ProcessSignalMarker from './ProcessSignalMarker.vue'
import ProcessEscalationMarker from './ProcessEscalationMarker.vue'
import ProcessCompensationMarker from './ProcessCompensationMarker.vue'
import ProcessCancelMarker from './ProcessCancelMarker.vue'
import ProcessMultipleMarker from './ProcessMultipleMarker.vue'
import ProcessNodeFrame from './ProcessNodeFrame.vue'
import { solaireCss } from '@/core/util'
const props = withDefaults(defineProps<{ modelValue: BpmnGraph; readonly?: boolean; showGuide?: boolean; autoFit?: boolean; embedded?: boolean; allowMultipleStarts?: boolean; inspectorLabel?: string; selected?: string | null; selectedFlow?: string | null;
  structureOnly?: boolean; statuses?: Record<string, string>; overlays?: Record<string, string> }>(), { readonly: false, showGuide: true, selected: null, selectedFlow: null, statuses: () => ({}), overlays: () => ({}) })
const emit = defineEmits<{ 'update:modelValue': [graph: BpmnGraph]; select: [id: string]; flow: [id: string]; remove: [id: string]; removeFlow: [id: string]; dismiss: [kind: 'node' | 'flow', id: string] }>()
const { t } = useI18n()
const nodeActors = computed(() => {
  if (props.structureOnly) return {}
  const actors = new Map(processActors(props.modelValue).map(actor => [actor.id, actor]))
  const nodes = [...props.modelValue.nodes, ...props.modelValue.flows.flatMap(flow => flow.branch_wait ? [flow.branch_wait.node] : [])]
  return Object.fromEntries(nodes.filter(node => !automaticActivity(node)).map(node => {
    const actor = actors.get(nodeActorKey(node))
    const performer = node.human_performer || (!node.config.actor && node.global_task?.performer)
    const label = performer
      ? t('nativeProcesses.bpmnPerformer') : actor && relativeActors.includes(actor)
        ? t(`nativeProcesses.${actor.name}`) : actor?.name
    return [node.id, { label: t('nativeProcesses.actorBadge', { name: label ?? nodeActorKey(node) }),
      color: solaireCss[performer ? 'gray' : actor?.color ?? 'gray'].accent }]
  }))
})
const arrowId = `bpmn-arrow-${useId()}`
const scroll = ref<HTMLDivElement>(), zoom = ref(1)
const viewportWidth = ref(0)
let viewportObserver: ResizeObserver | undefined
const isFullscreen = ref(false), fullscreenBusy = ref(false)
let previousBodyOverflow: string | null = null, ownsNativeFullscreen = false, disposed = false
const linkDrag = shallowRef<(Port & { id: string; pointer: number; element: HTMLElement;
  origin: DiagramPoint; point: DiagramPoint; target: string | null; targetOutcome?: BranchOutput; moved: boolean }) | null>(null)
let blockedPortClick: { element: HTMLElement; until: number } | null = null
let draggedCard: HTMLElement | null = null
const drag = shallowRef<{ id: string; dx: number; dy: number; pointer: number; element: HTMLElement; origin: { x: number; y: number }; preview: { x: number; y: number }; moved: boolean } | null>(null)
type GeometryDrag = { id: string; origin: DiagramPoint; pointer: number; element: Element } & (
  { kind: 'width'; initial: number; preview: number }
  | { kind: 'route'; segment: number; initial: DiagramPoint[]; preview: DiagramPoint[] })
const geometryDrag = shallowRef<GeometryDrag | null>(null)
const layout = computed(() => graphLayout(props.modelValue))
const horizontalOffset = computed(() => { const saved = props.modelValue.nodes.filter(node => node.x > 0); return saved.length ? Math.max(0, nodeStartX - Math.min(...saved.map(node => node.x))) : 0 })
const visibleFlows = computed(() => props.modelValue.flows.filter(flow => !props.modelValue.nodes
  .some(node => node.id === flow.target && isAttachedEvent(node))))
const caseWhenNodes = computed(() => new Set(props.modelValue.nodes.filter(caseWhenOutputs).map(node => node.id)))
const openHandle = ref<string | null>(null)
const nodeTitle = (node: BpmnNode): string => node.title || node.link_event?.name || t(nodeKindLabelKey(node))
const isEvent = (node: BpmnNode): boolean => node.kind === 'start' || node.kind === 'end' || isAttachedEvent(node) || isIntermediateEvent(node)
const nodeIcon = (node: BpmnNode): string => props.structureOnly && !isEvent(node) && !isGateway(node) ? ''
  : node.synchronization ? 'call_merge'
  : node.exclusive_gateway ? (node.exclusive_gateway.marker_visible ? 'close' : '') : node.end_event === 'terminate' ? 'circle'
  : node.end_event === 'error' || node.start_event === 'error' ? 'bolt'
  : node.end_event === 'message' ? 'email'
  : node.start_event === 'timer' ? 'schedule' : node.start_event === 'message' || node.message && node.kind === 'event_wait' ? 'mail_outline'
  : node.kind === 'event_none' ? '' : nodeIcons[node.kind]
const hasBranchPorts = (node: BpmnNode): boolean => node.kind === 'if' && !node.exclusive_gateway || node.kind === 'foreach'
const isGateway = (node: BpmnNode): boolean => ['if', 'inclusive', 'complex', 'parallel', 'event_choice', 'foreach'].includes(node.kind)
const diagramKind = (node: BpmnNode): string => caseWhenOutputs(node) ? 'case-when' : node.synchronization ? 'parallel' : node.kind
const resizable = (node: BpmnNode): boolean => !isEvent(node) && !isGateway(node)
const markedSubprocess = (node: BpmnNode): boolean => Boolean(node.body && (node.kind === 'subprocess' || loopMarker(node)))
const hasDiagramTitle = (node: BpmnNode): boolean =>
  !caseWhenOutputs(node) && (isEvent(node) || isGateway(node)) && (Boolean(node.title || node.exclusive_gateway) || !isAttachedEvent(node) && !['if', 'foreach'].includes(node.kind))
const portRadius = 5
const portSize = `${2 * portRadius}px`
const foreachPadding = 9.6
const foreachWidth = foreachSymbol.width + 2 * foreachPadding
const foreachTop = 44 - foreachSymbol.sidePortY
const foreachTopCss = `${foreachTop}px`
const foreachTitleTopCss = `${foreachTop + foreachSymbol.height + 5}px`
const foreachEachY = foreachTop + foreachSymbol.eachPortY
const foreachMinY = Math.ceil(26 + portRadius - foreachEachY)
const nodeWidth = (node: BpmnNode): number => isAttachedEvent(node) ? attachedEventSize
  : caseWhenOutputs(node) ? caseWhenWidth : node.kind === 'foreach' ? foreachWidth : isEvent(node) ? 72 : isGateway(node) ? 88
    : geometryDrag.value?.kind === 'width' && geometryDrag.value.id === node.id ? geometryDrag.value.preview
      : node.diagram_width ?? defaultActivityWidth
function nodeSizeStyle(node: BpmnNode) {
  const cases = caseWhenOutputs(node)
  return { width: `${nodeWidth(node)}px`, ...(cases ? { height: `${caseWhenHeight(cases)}px` } : {}) }
}
const draggedNode = computed(() => props.modelValue.nodes.find(node => node.id === drag.value?.id))
const dragPreviewStyle = computed(() => {
  const current = drag.value, node = draggedNode.value, viewport = scroll.value
  if (!current || !node || !viewport) return {}
  const bounds = viewport.getBoundingClientRect()
  return {
    left: `${bounds.left + current.preview.x * zoom.value - viewport.scrollLeft}px`,
    top: `${bounds.top + current.preview.y * zoom.value - viewport.scrollTop}px`,
    ...nodeSizeStyle(node), transform: `scale(${zoom.value})`,
    '--diagram-surface': getComputedStyle(viewport).getPropertyValue('--diagram-surface'),
  }
})
function savedPosition(node: BpmnNode): { x: number; y: number } {
  const attached = attachedEventPosition(props.modelValue, node, savedPosition, nodeWidth, 88)
  if (attached) return attached
  const auto = layout.value.positions[node.id]!
  const y = node.y <= 0 ? auto.y : node.y
  return { x: (node.x > 0 ? node.x + horizontalOffset.value : auto.x) - savedDiagramOffset,
    y: node.kind === 'foreach' ? Math.max(foreachMinY, y) : y }
}
function position(node: BpmnNode): { x: number; y: number } {
  const attached = attachedEventPosition(props.modelValue, node, position, nodeWidth, 88)
  return attached ?? (drag.value?.id === node.id && drag.value.moved ? drag.value.preview : savedPosition(node))
}
const customPoints = computed(() => visibleFlows.value.flatMap(flow => customFlowPoints(flow) ?? []))
const contentWidth = computed(() => Math.max(0, ...props.modelValue.nodes.map(node => position(node).x + nodeWidth(node) + 48),
  ...customPoints.value.map(point => point.x + 40)))
const width = computed(() => Math.max(contentWidth.value, viewportWidth.value / zoom.value))
const height = computed(() => Math.max(layout.value.height, ...props.modelValue.nodes.map(node => position(node).y + overlayTop(node) + 16),
  ...customPoints.value.map(point => point.y + 40), ...props.modelValue.nodes
  .filter(node => props.overlays[node.id])
  .map(node => savedPosition(node).y + overlayTop(node) + 16),
  ...props.modelValue.nodes.filter(isAttachedEvent).map(node => savedPosition(node).y + 67),
  ...Array.from(loopRoutes.value.values(), route => route.bottom + 36)))
function overlayTop(node: BpmnNode): number {
  const cases = caseWhenOutputs(node)
  if (cases) return caseWhenHeight(cases) + 14
  if (node.kind === 'foreach') return 124
  return isGateway(node) ? 118 : 88 + (['running', 'waiting'].includes(props.statuses[node.id] ?? '') ? 8 : 2)
}
function endpoint(id: string): { x: number; y: number; width: number } {
  const node = props.modelValue.nodes.find(item => item.id === id)
  return node ? { ...position(node), width: nodeWidth(node) } : { x: 0, y: 0, width: 0 }
}
function branchPortPoint(node: BpmnNode, side: 'input' | 'output', outcome?: BranchOutput): DiagramPoint {
  const cases = caseWhenOutputs(node)
  if (cases) return caseWhenPortPoint(cases, typeof outcome === 'string' ? outcome : undefined)
  const vertical = side === 'output' && outcome === false
  if (node.kind === 'foreach') return vertical ? { x: foreachPadding + foreachSymbol.eachPortX, y: foreachEachY }
    : { x: foreachPadding + (side === 'output' ? foreachSymbol.donePortX : foreachSymbol.inputPortX), y: 44 }
  const radius = 58 / Math.SQRT2
  return vertical ? { x: 44, y: 44 + radius } : { x: 44 + (side === 'output' ? radius : -radius), y: 44 }
}
function portStyle(node: BpmnNode, side: 'input' | 'output', outcome?: BranchOutput): { left: string; top: string; right: string } | undefined {
  if (!isGateway(node)) return undefined
  const point = branchPortPoint(node, side, outcome)
  return { left: `${point.x - 12}px`, top: `${point.y}px`, right: 'auto' }
}
function connectionPoint(id: string, side: 'input' | 'output', outcome?: BranchOutput): DiagramPoint {
  const node = props.modelValue.nodes.find(item => item.id === id)
  if (!node) return { x: 0, y: 0 }
  const point = position(node), width = nodeWidth(node), output = side === 'output'
  if (isGateway(node)) {
    const port = branchPortPoint(node, side, outcome), gap = props.readonly || conditionalGateway(node) && outcome === false ? 0 : portRadius
    if (output && (outcome === false || outcome === 'else')) return { x: point.x + port.x, y: point.y + port.y + (node.kind === 'foreach' ? -gap : gap) }
    return { x: point.x + port.x + (output ? gap : -gap), y: point.y + port.y }
  }
  const offsetY = isAttachedEvent(node) ? attachedEventSize / 2 : 44
  let offsetX = output ? width : 0
  if (!props.readonly) offsetX += output ? portRadius : -portRadius
  else if (isEvent(node) && !isAttachedEvent(node)) offsetX += output ? -4 : 4
  return { x: point.x + offsetX, y: point.y + offsetY }
}
const loopTests = computed(() => new Set(props.modelValue.flows.filter(flow => flow.loop_return).map(flow => flow.target)))
const standardReturns = computed(() => sequenceFlowReturns(props.modelValue))
const loopRoutes = computed(() => new Map(props.modelValue.flows.filter(flow => flow.loop_return || standardReturns.value.has(flow.id) ||
  flow.condition === null && loopTests.value.has(flow.source)).map(flow => {
  const standard = standardReturns.value.has(flow.id), returning = !!flow.loop_return || standard
  const a = standard ? flowStart(flow) : connectionPoint(flow.source, 'output', returning ? undefined : false)
  const b = connectionPoint(flow.target, 'input')
  const left = Math.max(8, b.x - (returning ? 26 : 7))
  const right = a.x + (returning && !(standard && hasBottomExit(flow)) ? isActivityCondition(flow) ? 18 : 7 : 0)
  const bottom = Math.max(a.y + 40, b.y + 40, ...props.modelValue.nodes.flatMap(node => {
    const point = position(node)
    return point.x <= Math.max(left, right) && point.x + nodeWidth(node) >= Math.min(left, right)
      ? [point.y + overlayTop(node) + 12] : []
  })) + (returning ? 28 : 0)
  const points = [a, { x: right, y: a.y }, { x: right, y: bottom }, { x: left, y: bottom }, { x: left, y: b.y }, b]
  return [flow.id, { points, left, right, bottom }]
})))
function roundedFlowPath(points: DiagramPoint[]): string {
  const first = points[0], last = points.at(-1)
  if (!first || !last) return ''

  let path = `M${first.x} ${first.y}`
  for (let index = 1; index < points.length - 1; index++) {
    const previous = points[index - 1]!, corner = points[index]!, next = points[index + 1]!
    const incomingX = corner.x - previous.x, incomingY = corner.y - previous.y
    const outgoingX = next.x - corner.x, outgoingY = next.y - corner.y
    if (incomingX * outgoingY === incomingY * outgoingX) {
      path += ` L${corner.x} ${corner.y}`
      continue
    }

    const incomingLength = Math.hypot(incomingX, incomingY), outgoingLength = Math.hypot(outgoingX, outgoingY)
    const radius = Math.min(8, incomingLength / 2, outgoingLength / 2)
    const entryX = corner.x - incomingX * radius / incomingLength, entryY = corner.y - incomingY * radius / incomingLength
    const exitX = corner.x + outgoingX * radius / outgoingLength, exitY = corner.y + outgoingY * radius / outgoingLength
    path += ` L${entryX} ${entryY} Q${corner.x} ${corner.y} ${exitX} ${exitY}`
  }
  return `${path} L${last.x} ${last.y}`
}
function flowPath(flow: BpmnFlow): string {
  const custom = customFlowPoints(flow)
  if (custom) return roundedFlowPath(custom)
  const route = loopRoutes.value.get(flow.id)
  if (route) return `M${route.points.map(point => `${point.x} ${point.y}`).join(' L')}`
  const a = flowStart(flow), b = connectionPoint(flow.target, 'input')
  if (flow.foreach_branch === 'each') return `M${foreachRoutePoints(a, b).map(point => `${point.x} ${point.y}`).join(' L')}`
  if (hasBottomExit(flow)) {
    const bottom = Math.max(a.y + 36, b.y), mid = b.x > a.x + 48 ? (a.x + b.x) / 2 : a.x + 36
    const start = `M${a.x} ${a.y} V${bottom - 8} Q${a.x} ${bottom} ${a.x + 8} ${bottom}`
    if (bottom === b.y) return `${start} H${b.x}`
    const radius = Math.min(8, (bottom - b.y) / 2)
    return `${start} H${mid - radius} Q${mid} ${bottom} ${mid} ${bottom - radius} V${b.y + radius} Q${mid} ${b.y} ${mid + (b.x > mid ? radius : -radius)} ${b.y} H${b.x}`
  }
  const start = a.x, end = b.x, y1 = a.y, y2 = b.y
  if (Math.abs(y1 - y2) < 1 && end > start) return `M${start} ${y1} H${end}`
  const mid = end > start + 48 ? (start + end) / 2 : start + 36
  return `M${start} ${y1} H${mid - 8} Q${mid} ${y1} ${mid} ${y1 + (y2 > y1 ? 8 : -8)} V${y2 + (y2 > y1 ? -8 : 8)} Q${mid} ${y2} ${mid + (end > mid ? 8 : -8)} ${y2} H${end}`
}
function customFlowPoints(flow: BpmnFlow): DiagramPoint[] | undefined {
  const current = geometryDrag.value
  if (current?.kind === 'route' && current.id === flow.id && current.preview !== current.initial) return current.preview
  if (!flow.waypoints) return
  const offset = horizontalOffset.value - savedDiagramOffset
  return dockWaypoints(flow.waypoints.map(point => ({ x: point.x + offset, y: point.y })),
    flowStart(flow), connectionPoint(flow.target, 'input'))
}
function flowPoints(flow: BpmnFlow): DiagramPoint[] {
  const custom = customFlowPoints(flow) ?? loopRoutes.value.get(flow.id)?.points
  if (custom) return compactWaypoints(custom)
  const a = flowStart(flow), b = connectionPoint(flow.target, 'input')
  if (flow.source === flow.target) {
    const bottom = Math.max(a.y, b.y) + 68, right = a.x + 28, left = b.x - 28
    return [a, { x: right, y: a.y }, { x: right, y: bottom }, { x: left, y: bottom }, { x: left, y: b.y }, b]
  }
  if (flow.foreach_branch === 'each') return compactWaypoints(foreachRoutePoints(a, b))
  const bottom = Math.max(a.y + 36, b.y), mid = b.x > a.x + 48 ? (a.x + b.x) / 2 : a.x + 36
  if (hasBottomExit(flow)) return compactWaypoints(bottom === b.y ? [a, { x: a.x, y: bottom }, b]
    : [a, { x: a.x, y: bottom }, { x: mid, y: bottom }, { x: mid, y: b.y }, b])
  if (a.y === b.y && b.x > a.x) return [a, b]
  return compactWaypoints([a, { x: mid, y: a.y }, { x: mid, y: b.y }, b])
}
function isDefaultFlow(flow: BpmnFlow): boolean {
  return props.modelValue.nodes.some(node => node.id === flow.source && defaultSequenceFlow(node) === flow.id)
}
function isActivityCondition(flow: BpmnFlow): boolean {
  return activityConditionOffset(props.modelValue, flow, 88) !== null
}
function flowStart(flow: BpmnFlow): { x: number; y: number } {
  const source = props.modelValue.nodes.find(node => node.id === flow.source)
  if (caseWhenOutputs(source)) return connectionPoint(flow.source, 'output', isDefaultFlow(flow) ? 'else' : flow.id)
  if (source?.default_flow === flow.id) {
    const point = position(source)
    return { x: point.x + nodeWidth(source) / 2, y: point.y + 88 }
  }
  const offset = activityConditionOffset(props.modelValue, flow, 88)
  if (source && offset !== null) {
    const point = position(source)
    return { x: point.x + nodeWidth(source), y: point.y + offset }
  }
  const gateway = conditionalGateway(source)
  const outcome = gateway
    ? (gateway.default_flow === flow.id ? false : undefined)
    : source && hasBranchPorts(source) ? flowOutcome(flow) : undefined
  return connectionPoint(flow.source, 'output', outcome)
}
function hasBottomExit(flow: BpmnFlow): boolean {
  const source = props.modelValue.nodes.find(node => node.id === flow.source)
  const gateway = conditionalGateway(source)
  return gateway || hasActivityFlows(source) ? defaultSequenceFlow(source) === flow.id : source?.kind === 'if' && !flowOutcome(flow)
}
function defaultFlowMarker(flow: BpmnFlow): string {
  const { x, y } = flowStart(flow)
  return `M${x - 6} ${y + 11} l12 5`
}
function activityConditionMarker(flow: BpmnFlow): string {
  const { x, y } = flowStart(flow)
  return `M${x} ${y} l7 -4 l7 4 l-7 4 Z`
}
function isBinaryFlow(flow: BpmnFlow): boolean {
  if (caseWhenNodes.value.has(flow.source)) return false
  return props.modelValue.nodes.some(node => node.id === flow.source && node.kind === 'if' &&
    (node.config.mode || loopTests.value.has(node.id)))
}
function flowLabel(flow: BpmnFlow): string {
  if (flow.branch_wait) return t(nodeKindLabelKey(flow.branch_wait.node))
  if (isDefaultFlow(flow)) return t(caseWhenNodes.value.has(flow.source) ? 'nativeProcesses.caseWhen.else' : 'nativeProcesses.xor.defaultFlow')
  if (flow.foreach_branch) return t(branchLabel('foreach', flow.foreach_branch === 'done'))
  if (flow.loop_return) return flow.loop_return.amount
    ? t('nativeProcesses.loopReturn.delayLabel', { amount: flow.loop_return.amount, unit: t('nativeProcesses.loopReturn.units.' + flow.loop_return.unit, flow.loop_return.amount) })
    : t('nativeProcesses.loopReturn.name')
  return isBinaryFlow(flow) ? t(flow.condition === null ? 'nativeProcesses.falseBranch' : 'nativeProcesses.trueBranch') : flow.condition || t('nativeProcesses.editFlow')
}
const flowLabelStyles = computed(() => {
  // Conservative rectangles include the rounded bends as well as straight segments.
  // This keeps transparent text clear of neighbouring connections, not just its own.
  const segments = visibleFlows.value.flatMap(flow => {
    const points = flowPoints(flow)
    return points.slice(1).map((point, i) => ({ left: Math.min(points[i]!.x, point.x) - 8, right: Math.max(points[i]!.x, point.x) + 8,
      top: Math.min(points[i]!.y, point.y) - 8, bottom: Math.max(points[i]!.y, point.y) + 8 }))
  })
  const obstacles = [...segments, ...props.modelValue.nodes.flatMap(node => {
    const point = position(node)
    const width = nodeWidth(node)
    const cases = caseWhenOutputs(node)
    const card = { left: point.x - 8, right: point.x + width + 8, top: point.y - 8 + (node.kind === 'foreach' ? foreachTop : 0), bottom: point.y + (cases ? caseWhenHeight(cases) + 8 : node.kind === 'foreach' ? 120 : isGateway(node) ? 88 : 108) }
    if (node.kind !== 'complex') return [card]
    const center = point.x + width / 2
    return [card, { left: center - 90, right: center + 90, top: point.y - 32, bottom: point.y }]
  })]
  return Object.fromEntries(visibleFlows.value.map(flow => {
    const a = flowStart(flow), b = connectionPoint(flow.target, 'input')
    const labelWidth = Math.min(150, flowLabel(flow).length * 8 + (flow.branch_wait ? 24 : 12)), labelHeight = 20
    const route = !customFlowPoints(flow) && (flow.loop_return || standardReturns.value.has(flow.id)) && loopRoutes.value.get(flow.id)
    if (route) return [flow.id, { left: `${Math.max(8, (route.left + route.right - labelWidth) / 2)}px`,
      top: `${route.bottom + 5}px`, width: `${labelWidth}px` }]
    const custom = customFlowPoints(flow)
    const middle = custom?.[Math.floor(custom.length / 2)]
    const origin = middle ?? (isBinaryFlow(flow) || flow.foreach_branch ? a : { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 })
    const candidates = [8, 12, 24, 40, 64, 96, 144].flatMap(gap => [
      { x: origin.x + gap, y: origin.y - gap - labelHeight }, { x: origin.x + gap, y: origin.y + gap },
      { x: origin.x - gap - labelWidth, y: origin.y - gap - labelHeight }, { x: origin.x - gap - labelWidth, y: origin.y + gap },
    ])
    const chosen = candidates.find(point => point.x >= 8 && point.x + labelWidth <= width.value && point.y >= 0 && point.y + labelHeight <= height.value
      && !obstacles.some(box => point.x < box.right && point.x + labelWidth > box.left && point.y < box.bottom && point.y + labelHeight > box.top))
      ?? { x: origin.x + 12, y: Math.max(0, origin.y - 32) }
    return [flow.id, { left: `${chosen.x}px`, top: `${chosen.y}px`, width: `${labelWidth}px` }]
  }))
})
type Port = { side: 'input' | 'output'; outcome?: BranchOutput }
function handleKey(node: BpmnNode, port: Port): string { return `${node.id}:${port.side}:${port.outcome ?? ''}` }
function updateHandleMenu(key: string, visible: boolean): void {
  if (visible) openHandle.value = key
  else if (openHandle.value === key) openHandle.value = null
}
function ports(node: BpmnNode): Port[] {
  if (node.event_subprocess || node.is_for_compensation || node.kind === 'compensation_boundary') return []
  const cases = caseWhenOutputs(node)
  if (cases) return [{ side: 'input' }, ...[...cases, 'else'].map(outcome => ({ side: 'output' as const, outcome }))]
  if (isThrowingLink(node)) return [{ side: 'input' }]
  if (node.kind === 'link_catch') return [{ side: 'output' }]
  return node.kind === 'start' || node.instantiate || boundaryKinds.includes(node.kind) ? [{ side: 'output' }] : node.kind === 'end' ? [{ side: 'input' }] : hasBranchPorts(node) ? [{ side: 'input' }, { side: 'output', outcome: true }, { side: 'output', outcome: false }] : [{ side: 'input' }, { side: 'output' }]
}
function portLabel(node: BpmnNode, port: Port): string {
  const params = { title: nodeTitle(node) }
  if (typeof port.outcome === 'string') return port.outcome === 'else' ? t('nativeProcesses.caseWhen.elsePort', params)
    : t('nativeProcesses.caseWhen.whenPort', { ...params, number: (caseWhenOutputs(node)?.indexOf(port.outcome) ?? -1) + 1 })
  if (port.outcome === undefined) return t(port.side === 'input' ? 'nativeProcesses.inputHandle' : 'nativeProcesses.outputHandle', params)
  if (node.kind === 'foreach') return t(port.outcome ? 'nativeProcesses.foreach.doneOutput' : 'nativeProcesses.foreach.eachOutput', params)
  return t(port.outcome ? 'nativeProcesses.trueOutput' : 'nativeProcesses.falseOutput', params)
}
function branchLabel(kind: BpmnNode['kind'], outcome: boolean): string {
  if (kind === 'foreach') return outcome ? 'nativeProcesses.foreach.done' : 'nativeProcesses.foreach.each'
  return outcome ? 'nativeProcesses.trueBranch' : 'nativeProcesses.falseBranch'
}
function adjacent(id: string, side: 'input' | 'output', outcome?: BranchOutput): BpmnFlow[] {
  const node = props.modelValue.nodes.find(node => node.id === id)
  const caseFlow = node && typeof outcome === 'string' ? caseWhenFlowId(node, outcome) : undefined
  return visibleFlows.value.filter(flow => side === 'input' ? flow.target === id : flow.source === id
    && (typeof outcome === 'string' ? flow.id === caseFlow : outcome === undefined || flowOutcome(flow) === outcome))
}
function canInsertStart(node: BpmnNode): boolean {
  const graph = props.modelValue
  return graph.token_semantics === 'bpmn' && (props.allowMultipleStarts || !graph.nodes.some(entry => entry.kind === 'start'))
    && !graph.flows.some(flow => flow.target === node.id)
}
function statusClass(node: BpmnNode): string { return node.kind === 'start' ? '' : `state-${props.statuses[node.id] ?? 'idle'}` }
function canConnect(node: BpmnNode, side: Port['side']): boolean {
  return ports(node).filter(port => port.side !== side).length === 1
}
const connectionPreviewPath = computed(() => {
  const current = linkDrag.value
  if (!current) return ''
  const fixed = connectionPoint(current.id, current.side, current.outcome)
  const loose = current.target ? connectionPoint(current.target, current.side === 'input' ? 'output' : 'input', current.targetOutcome) : current.point
  const from = current.side === 'output' ? fixed : loose, to = current.side === 'output' ? loose : fixed
  const bend = Math.max(40, Math.abs(to.x - from.x) / 2)
  const output = current.side === 'output' ? current.outcome : current.targetOutcome
  if (output === false || output === 'else') {
    const source = current.side === 'output' ? current.id : current.target
    const verticalBend = props.modelValue.nodes.some(node => node.id === source && node.kind === 'foreach') ? -bend : bend
    return `M${from.x} ${from.y} C${from.x} ${from.y + verticalBend} ${to.x - bend} ${to.y} ${to.x} ${to.y}`
  }
  return `M${from.x} ${from.y} C${from.x + bend} ${from.y} ${to.x - bend} ${to.y} ${to.x} ${to.y}`
})
function beginLink(event: PointerEvent, id: string, side: 'input' | 'output', outcome?: BranchOutput): void {
  if (props.readonly || event.button !== 0 || drag.value || linkDrag.value) return
  const element = event.currentTarget as HTMLElement, origin = point(event)
  element.focus({ preventScroll: true })
  linkDrag.value = { id, side, outcome, element, pointer: event.pointerId, origin, point: origin, target: null, moved: false }
  element.setPointerCapture(event.pointerId)
}
function moveLink(event: PointerEvent): void {
  const current = linkDrag.value
  if (!current || event.pointerId !== current.pointer || props.readonly) return
  const next = point(event), moved = current.moved || Math.hypot(next.x - current.origin.x, next.y - current.origin.y) * zoom.value >= 4
  const hit = document.elementFromPoint(event.clientX, event.clientY)
  const id = hit?.closest<HTMLElement>('[data-process-node]')?.dataset.processNode
  const port = hit?.closest<HTMLElement>('[data-flow-port]')?.dataset
  const node = props.modelValue.nodes.find(node => node.id === id)
  const target = node && (port ? port.flowPort !== current.side : canConnect(node, current.side)) ? node.id : null
  const targetOutcome = port?.flowOutcome === 'true' ? true : port?.flowOutcome === 'false' ? false : port?.flowOutcome
  linkDrag.value = { ...current, point: next, moved, target, targetOutcome }
}
function cancelLink(): void {
  const current = linkDrag.value
  linkDrag.value = null
  if (!current) return
  if (current.moved) {
    blockedPortClick = { element: current.element, until: performance.now() + 500 }
  }
  if (current.element.hasPointerCapture(current.pointer)) current.element.releasePointerCapture(current.pointer)
}
function portClick(event: MouseEvent): void {
  if (event.detail && blockedPortClick?.element === event.currentTarget && performance.now() < blockedPortClick.until) {
    event.preventDefault(); event.stopImmediatePropagation()
    blockedPortClick = null
  }
}
function link(source: string, target: string, outcome?: BranchOutput): void {
  if (props.readonly) return
  const next = connectActivities(props.modelValue, source, target, outcome)
  if (next !== props.modelValue) {
    emit('update:modelValue', next)
    const eventChoice = next.nodes.some(node => node.id === source && node.kind === 'event_choice')
    const selected = next.flows.find(flow => flow.source === source && flow.target === target && (eventChoice || flow.loop_return))
    if (selected) emit('flow', selected.id)
  }
}
function arrange(): void {
  if (props.readonly) return
  const positions = graphLayout({ ...props.modelValue,
    nodes: props.modelValue.nodes.map(node => ({ ...node, y: 0 })) }).positions
  emit('update:modelValue', { ...props.modelValue, nodes: props.modelValue.nodes.map(node => ({ ...node, ...positions[node.id]! })) })
}
function fit(): void { zoom.value = Math.max(.2, Math.min(1, (scroll.value?.clientWidth ?? contentWidth.value) / contentWidth.value)) }
function focusNode(id: string): void {
  const node = props.modelValue.nodes.find(node => node.id === id), viewport = scroll.value
  if (!node || !viewport) return
  const p = position(node)
  viewport.scrollTo({ left: Math.max(0, (p.x + nodeWidth(node) / 2) * zoom.value - viewport.clientWidth / 2),
    top: Math.max(0, (p.y + 44) * zoom.value - viewport.clientHeight / 2) })
  viewport.scrollIntoView({ block: 'nearest' })
}
defineExpose({ focusNode, fit })
function setFullscreen(value: boolean): void {
  if (isFullscreen.value === value) return
  cancelDrag()
  isFullscreen.value = value
  if (value) {
    previousBodyOverflow = document.body.style.overflow
    document.body.style.overflow = 'hidden'
  } else if (previousBodyOverflow !== null) {
    document.body.style.overflow = previousBodyOverflow
    previousBodyOverflow = null
  }
}
async function toggleFullscreen(): Promise<void> {
  if (fullscreenBusy.value || disposed) return
  fullscreenBusy.value = true
  try {
    if (isFullscreen.value) {
      if (ownsNativeFullscreen && document.fullscreenElement === document.documentElement) await document.exitFullscreen().catch(() => {})
      ownsNativeFullscreen = false
      setFullscreen(false)
    } else {
      if (document.fullscreenEnabled && document.fullscreenElement === null) {
        try {
          await document.documentElement.requestFullscreen({ navigationUI: 'hide' })
          ownsNativeFullscreen = true
        } catch { /* Keep the viewport-sized fallback. */ }
      }
      if (disposed) {
        if (ownsNativeFullscreen && document.fullscreenElement === document.documentElement) await document.exitFullscreen().catch(() => {})
        return
      }
      setFullscreen(true)
    }
  } finally { fullscreenBusy.value = false }
}
function onFullscreenChange(): void {
  if (document.fullscreenElement === null) { ownsNativeFullscreen = false; setFullscreen(false) }
}
function onFullscreenKey(event: KeyboardEvent): void {
  if (event.key === 'Escape' && isFullscreen.value && document.fullscreenElement === null
      && !document.querySelector('[aria-modal="true"]')) setFullscreen(false)
}
const typedGraph = computed(() => props.modelValue.schema_version === 'galaris.bpmn/v2')
function activityTypeLabel(node: BpmnNode): string {
  if (node.instantiate) return t(nodeKindLabelKey(node))
  if (node.kind === 'task' && node.config.ai_mode === 'llm') return t('nativeProcesses.processingModes.llm')
  if (node.kind === 'task' && typedGraph.value) return t('nativeProcesses.processingModes.ai')
  return t(activityLabelKey(node.kind))
}
function add(anchor: string, side: 'input' | 'output', kind: ActivityKind, branch = false, outcome?: BranchOutput): void {
  if (props.readonly) return
  applyInsertion(insertActivity(props.modelValue, anchor, side, kind, branch, outcome))
}
function addErrorBoundary(node: BpmnNode): void {
  if (!props.readonly && canAttachErrorBoundary(props.modelValue, node))
    applyInsertion(attachErrorBoundary(props.modelValue, node))
}
function applyInsertion(next: { graph: BpmnGraph; id: string }): void {
  openHandle.value = null
  const positions = graphLayout(next.graph).positions
  emit('update:modelValue', { ...next.graph, nodes: next.graph.nodes.map(node => ({ ...node, ...positions[node.id]! })) })
  emit('select', next.id)
}
function point(event: PointerEvent): { x: number; y: number } {
  const bounds = scroll.value?.getBoundingClientRect()
  return bounds ? { x: (event.clientX - bounds.left + scroll.value!.scrollLeft) / zoom.value, y: (event.clientY - bounds.top + scroll.value!.scrollTop) / zoom.value } : { x: 0, y: 0 }
}
function snapNodePosition(x: number, y: number, node?: BpmnNode): DiagramPoint {
  const left = nodeStartX - savedDiagramOffset
  const top = node?.kind === 'foreach' ? Math.max(30, Math.ceil(foreachMinY / diagramGridStep) * diagramGridStep) : 30
  return { x: Math.max(left, snapDiagramCoordinate(x)), y: Math.max(top, snapDiagramCoordinate(y)) }
}
function snapSegmentCoordinate(axis: 'x' | 'y', coordinate: number): number {
  return Math.max(axis === 'x' ? 20 : flowGridStep, snapDiagramCoordinate(coordinate, flowGridStep))
}
function positionedFlows(): BpmnFlow[] {
  return props.modelValue.flows.map(flow => {
    const points = customFlowPoints(flow)
    if (!points || points.length < 2) return flow
    return { ...flow, waypoints: points.map(point => ({ x: point.x + savedDiagramOffset, y: point.y })) }
  })
}
function commitGeometry(): void {
  emit('update:modelValue', { ...props.modelValue, flows: positionedFlows(), nodes: props.modelValue.nodes.map(node => {
    const p = savedPosition(node)
    return { ...node, x: p.x + savedDiagramOffset, y: p.y,
      ...(geometryDrag.value?.kind === 'width' && geometryDrag.value.id === node.id ? { diagram_width: geometryDrag.value.preview } : {}) }
  }) })
}
function canBeginGeometry(event: PointerEvent): boolean {
  return !props.readonly && !linkDrag.value && !drag.value && !geometryDrag.value && event.button === 0
}
function beginResize(event: PointerEvent, node: BpmnNode): void {
  if (!canBeginGeometry(event)) return
  const element = event.currentTarget as HTMLElement, initial = nodeWidth(node)
  geometryDrag.value = { kind: 'width', id: node.id, pointer: event.pointerId, element, origin: point(event), initial, preview: initial }
  element.setPointerCapture(event.pointerId)
}
function beginRoute(event: PointerEvent, flow: BpmnFlow): void {
  if (!canBeginGeometry(event)) return
  const initial = flowPoints(flow)
  if (initial.length < 2 || initial.length > 124) return
  const origin = point(event)
  let segment = 0, closest = Infinity
  for (let index = 0; index < initial.length - 1; index++) {
    const a = initial[index]!, b = initial[index + 1]!
    const x = Math.max(Math.min(a.x, b.x), Math.min(Math.max(a.x, b.x), origin.x))
    const y = Math.max(Math.min(a.y, b.y), Math.min(Math.max(a.y, b.y), origin.y))
    const distance = Math.hypot(origin.x - x, origin.y - y)
    if (distance < closest) { closest = distance; segment = index }
  }
  const element = event.currentTarget as SVGPathElement
  geometryDrag.value = { kind: 'route', id: flow.id, pointer: event.pointerId, element, origin, segment, initial, preview: initial }
  element.setPointerCapture(event.pointerId)
}
function cancelGeometry(): void {
  const current = geometryDrag.value
  geometryDrag.value = null
  if (current?.element.hasPointerCapture(current.pointer)) current.element.releasePointerCapture(current.pointer)
}
function resizeKey(event: KeyboardEvent, node: BpmnNode): void {
  if (event.key === 'Escape') { cancelGeometry(); return }
  if (props.readonly || !['ArrowLeft', 'ArrowRight'].includes(event.key)) return
  event.preventDefault()
  const element = event.currentTarget as HTMLElement, initial = nodeWidth(node)
  const preview = resizedActivityWidth(initial + (event.key === 'ArrowLeft' ? -diagramGridStep : diagramGridStep))
  if (preview === initial) return
  geometryDrag.value = { kind: 'width', id: node.id, pointer: -1, element, origin: { x: 0, y: 0 }, initial, preview }
  commitGeometry()
  cancelGeometry()
}
function flowKey(event: KeyboardEvent, flow: BpmnFlow): void {
  if (props.readonly || event.target !== event.currentTarget) return
  if (event.key === 'Delete' && !flow.compensation_association && !event.defaultPrevented && !event.repeat
      && !event.isComposing && !event.shiftKey && !event.ctrlKey && !event.altKey && !event.metaKey) {
    event.preventDefault()
    event.stopPropagation()
    emit('removeFlow', flow.id)
    return
  }
  if (!['ArrowLeft', 'ArrowUp', 'ArrowRight', 'ArrowDown'].includes(event.key)) return
  const initial = flowPoints(flow), axis = ['ArrowLeft', 'ArrowRight'].includes(event.key) ? 'x' : 'y'
  if (initial.length > 124) return
  // Move the longest segment perpendicular to the requested direction.
  const along = axis === 'x' ? 'y' : 'x'
  let segment = -1, longest = 0
  for (let index = 0; index < initial.length - 1; index++) {
    const a = initial[index]!, b = initial[index + 1]!, length = Math.abs(a[along] - b[along])
    if (a[axis] === b[axis] && length > longest) { segment = index; longest = length }
  }
  if (segment === -1) return
  event.preventDefault()
  const direction = ['ArrowLeft', 'ArrowUp'].includes(event.key) ? -1 : 1
  const coordinate = snapSegmentCoordinate(axis, initial[segment]![axis] + direction * flowGridStep)
  const element = event.currentTarget as HTMLElement
  geometryDrag.value = { kind: 'route', id: flow.id, pointer: -1, element, origin: { x: 0, y: 0 }, segment, initial,
    preview: moveDiagramSegment(initial, segment, coordinate) }
  commitGeometry()
  cancelGeometry()
}
function begin(event: PointerEvent, id: string): void {
  if (!canBeginGeometry(event)) return
  draggedCard = null
  if (isAttachedEvent(props.modelValue.nodes.find(node => node.id === id))) return
  const p = point(event), n = endpoint(id), element = event.currentTarget as HTMLElement
  drag.value = { id, dx: p.x - n.x, dy: p.y - n.y, pointer: event.pointerId, element, origin: p, preview: n, moved: false }; element.setPointerCapture(event.pointerId)
}
function selectNode(event: MouseEvent, id: string): void {
  const followsDrag = event.detail > 0 && event.currentTarget === draggedCard
  draggedCard = null
  if (!followsDrag) emit('select', id)
}
function move(event: PointerEvent): void {
  const geometry = geometryDrag.value
  if (geometry) {
    if (event.pointerId !== geometry.pointer || props.readonly) return
    const p = point(event)
    if (geometry.kind === 'width') {
      const delta = p.x - geometry.origin.x
      geometryDrag.value = { ...geometry, preview: Math.abs(delta) < diagramGridStep / 2 ? geometry.initial
        : resizedActivityWidth(geometry.initial + delta) }
    } else {
      const a = geometry.initial[geometry.segment]!, b = geometry.initial[geometry.segment + 1]!
      const axis = a.x === b.x ? 'x' : 'y', delta = p[axis] - geometry.origin[axis]
      const coordinate = snapSegmentCoordinate(axis, a[axis] + delta)
      geometryDrag.value = { ...geometry, preview: Math.abs(delta) < flowGridStep / 2 ? geometry.initial
        : moveDiagramSegment(geometry.initial, geometry.segment, coordinate) }
    }
    return
  }
  if (linkDrag.value) { moveLink(event); return }
  const current = drag.value
  if (!current || props.readonly || event.pointerId !== current.pointer) return
  const p = point(event)
  drag.value = { ...current, moved: current.moved || Math.hypot(p.x - current.origin.x, p.y - current.origin.y) * zoom.value >= 4,
    preview: snapNodePosition(p.x - current.dx, p.y - current.dy, draggedNode.value) }
}
function cancelDrag(): void {
  cancelGeometry()
  cancelLink()
  const current = drag.value
  drag.value = null
  if (current?.element.hasPointerCapture(current.pointer)) current.element.releasePointerCapture(current.pointer)
}
function stop(event: PointerEvent): void {
  if (geometryDrag.value) {
    if (event.pointerId !== geometryDrag.value.pointer) return
    move(event)
    const current = geometryDrag.value
    if (!props.readonly && current.preview !== current.initial) commitGeometry()
    else if (current.kind === 'route') {
      scroll.value?.querySelector<HTMLButtonElement>(`[data-flow-label="${CSS.escape(current.id)}"]`)?.focus({ preventScroll: true })
      emit('flow', current.id)
    }
    cancelGeometry()
    return
  }
  if (linkDrag.value) {
    if (event.pointerId !== linkDrag.value.pointer) return
    moveLink(event)
    const current = linkDrag.value
    cancelLink()
    if (current.moved && current.target) {
      if (current.side === 'output') link(current.id, current.target, current.outcome)
      else link(current.target, current.id, current.targetOutcome)
    }
    return
  }
  if (!drag.value || event.pointerId !== drag.value.pointer) return
  move(event)
  const current = drag.value
  if (props.readonly || !current.moved) { cancelDrag(); return }
  draggedCard = current.element
  const next = { ...props.modelValue, flows: positionedFlows(), nodes: props.modelValue.nodes.map(node => {
    const p = node.id === current.id ? current.preview : savedPosition(node)
    return { ...node, x: p.x + savedDiagramOffset, y: p.y }
  }) }
  cancelDrag()
  emit('update:modelValue', next)
}
function key(event: KeyboardEvent, id: string): void {
  if (event.key === 'Escape') { cancelDrag(); return }
  if (props.readonly) return
  const node = props.modelValue.nodes.find(node => node.id === id)
  if (event.key === 'Delete' && node && canRemoveNode(props.modelValue, node)) { event.preventDefault(); emit('remove', id); return }
  const delta = { ArrowLeft: [-diagramGridStep, 0], ArrowRight: [diagramGridStep, 0], ArrowUp: [0, -diagramGridStep], ArrowDown: [0, diagramGridStep] }[event.key]
  if (!delta || !node || isAttachedEvent(node)) return
  event.preventDefault()
  const p = position(node), preview = snapNodePosition(p.x + delta[0]!, p.y + delta[1]!, node)
  drag.value = { id, dx: 0, dy: 0, pointer: -1, element: event.currentTarget as HTMLElement,
    origin: p, preview, moved: true }
  const flows = positionedFlows()
  cancelDrag()
  emit('update:modelValue', { ...props.modelValue, flows, nodes: props.modelValue.nodes.map(node => {
    const p = node.id === id ? preview : savedPosition(node)
    return { ...node, x: p.x + savedDiagramOffset, y: p.y }
  }) })
}
watch([() => props.modelValue, () => props.readonly], cancelDrag)
onMounted(() => {
  if (scroll.value) {
    let fitted = false
    const resize = () => {
      viewportWidth.value = scroll.value?.clientWidth ?? 0
      if (props.autoFit && !fitted && viewportWidth.value > 0) { fit(); fitted = true }
    }
    resize()
    viewportObserver = new ResizeObserver(resize)
    viewportObserver.observe(scroll.value)
  }
  document.addEventListener('fullscreenchange', onFullscreenChange)
  window.addEventListener('keydown', onFullscreenKey)
})
onBeforeUnmount(() => {
  disposed = true
  viewportObserver?.disconnect()
  cancelDrag()
  setFullscreen(false)
  document.removeEventListener('fullscreenchange', onFullscreenChange)
  window.removeEventListener('keydown', onFullscreenKey)
  if (ownsNativeFullscreen && document.fullscreenElement === document.documentElement) void document.exitFullscreen().catch(() => {})
})
</script>

<style scoped>
.diagram-editor { border: 1px solid var(--diagram-separator); border-radius: 10px; overflow: hidden; background: var(--diagram-surface); }
.diagram-toolbar { display: flex; justify-content: space-between; flex-wrap: wrap; gap: 12px; align-items: center; padding: 12px 16px; background: var(--galaris-page-background); border-bottom: 1px solid var(--q-separator-color, rgba(128, 128, 128, .24)); }
.body--dark .diagram-toolbar { color: #EEEEF0; }
.diagram-toolbar-context { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; min-width: 0; }
.diagram-content { min-height: 0; }
.diagram-main { min-width: 0; min-height: 0; }
.fullscreen .diagram-content { flex: 1; overflow: auto; }
.fullscreen .diagram-main { display: flex; flex-direction: column; }
.diagram-guide { display: flex; gap: 8px; align-items: center; font-size: 12px; opacity: .75; }
.diagram-editor.fullscreen { position: fixed; z-index: 5999; inset: 0; width: 100vw; height: 100dvh; display: flex; flex-direction: column; border: 0; border-radius: 0; }
.diagram-editor.fullscreen .bpmn-scroll { flex: 0 1 auto; min-height: 0; max-height: none; }
.bpmn-scroll { overflow: auto; max-height: 72vh; }
.bpmn-scroll--embedded { pointer-events: auto; overscroll-behavior: contain; touch-action: pan-x pan-y; }
.diagram-scale { position: relative; overflow: hidden; }
.diagram-board { position: absolute; inset: 0 auto auto 0; transform-origin: top left; }
.flow-surface { position: absolute; inset: 0; pointer-events: none; }
.flow-hit { fill: none; stroke: transparent; stroke-width: 14; pointer-events: stroke; cursor: move; touch-action: none; }
.flow-line { stroke: var(--diagram-line); stroke-width: 1.8; fill: none; }
.flow-line.activity-condition-marker { fill: var(--diagram-surface); }
.flow-return .flow-line { stroke-dasharray: 5 3; }
.flow-association .flow-line { stroke-dasharray: 2 4; }
.connection-preview { stroke: var(--solaire-blue-accent); stroke-width: 2; stroke-dasharray: 6 4; }
marker path { fill: var(--diagram-line); }
marker .association-arrow { fill: none; stroke: var(--diagram-line); stroke-width: 1.4; }
.flow-selected .flow-line { stroke: var(--solaire-blue-accent); stroke-width: 2.5; }
.flow-label { position: absolute; height: 20px; max-width: 150px; text-overflow: ellipsis; overflow: hidden; white-space: nowrap; font: inherit; font-size: 12px; line-height: 16px; text-align: left; border: 0; padding: 2px 6px; background: transparent; color: var(--diagram-line); opacity: 0; cursor: pointer; }
.flow-label:hover, .flow-label:focus-visible, .flow-label.conditional, .flow-label.selected { opacity: 1; }
.node-wrap { position: absolute; height: 88px; }
.node-actor-dot { position: absolute; z-index: 1; top: 1px; right: 1px; width: 13px; height: 13px; border-radius: 50%; border: 2px solid var(--diagram-surface); }
.flow-actor-dot { display: inline-block; width: 8px; height: 8px; border-radius: 50%; margin-inline-end: 4px; }
.node-wrap.dragging { opacity: 0; }
.resize-activity { position: absolute; right: 3px; bottom: 3px; z-index: 1; cursor: ew-resize; touch-action: none; }
.drag-preview { position: fixed; z-index: 7000; pointer-events: none; transform-origin: top left; }
.drag-preview .node-card { cursor: grabbing; }
.node-card { position: relative; height: 88px; width: 100%; border: 0; border-radius: 10px; display: flex; padding: 12px 20px; align-items: center; justify-content: center; background: var(--node-fill); color: var(--diagram-text); text-align: center; cursor: grab; font: inherit; touch-action: none; }
.node-card:active { cursor: grabbing; }
.readonly .node-card, .readonly .node-card:active { cursor: pointer; }
.node-card:focus-visible, .node-card.connect-target { outline: 2px solid var(--node-accent); outline-offset: -2px; }
.node-symbol { color: var(--node-accent); flex-shrink: 0; }
.instantiating-receive-symbol { border: 1px solid currentColor; border-radius: 50%; width: 20px; height: 20px; display: grid; place-items: center; }
.terminate-symbol { color: var(--diagram-text); }
.event-subprocess-trigger { position: absolute; top: 7px; left: 7px; width: 19px; height: 19px; display: grid; place-items: center; border: 1px solid var(--diagram-text); border-radius: 50%; color: var(--diagram-text); }
.event-subprocess-trigger.non-interrupting { border-style: dashed; }
.node-wrap:not(:is(.start, .end, .if, .inclusive, .complex, .parallel, .event_choice, .timer_boundary, .message_boundary, .signal_boundary, .escalation_boundary, .compensation_boundary, .cancel_boundary, .multiple_boundary, .intermediate-event)) .node-symbol { position: absolute; top: 7px; left: 7px; opacity: .7; }
.node-copy { display: flex; flex-direction: column; gap: 5px; min-width: 0; }
.node-kind { font-size: 12.5px; color: var(--diagram-line); }
.node-copy strong { font-size: 15px; font-weight: 700; line-height: 1.3; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
.human_task .node-symbol, .for .node-symbol, .while .node-symbol, :is(.if, .inclusive, .parallel) .node-symbol { color: var(--diagram-text); }
:is(.start, .end, .intermediate-event) .node-card { --node-border-width: 2px; height: 64px; width: 64px; margin: 12px 4px; border-radius: 50%; padding: 0; justify-content: center; }
.end .node-card { --node-border-width: 3.5px; }
:is(.timer_boundary, .message_boundary, .signal_boundary, .escalation_boundary, .compensation_boundary, .cancel_boundary, .multiple_boundary) { height: 36px; z-index: 1; }
:is(.timer_boundary, .message_boundary, .signal_boundary, .escalation_boundary, .compensation_boundary, .cancel_boundary, .multiple_boundary) .node-card { height: 36px; border-radius: 50%; padding: 0; cursor: pointer; }
:is(.timer_boundary, .message_boundary, .signal_boundary, .escalation_boundary, .multiple_boundary) .port { top: 18px; }
:is(.timer_boundary, .message_boundary, .signal_boundary, .escalation_boundary, .compensation_boundary, .cancel_boundary, .multiple_boundary) .event-title { top: 40px; }
:is(.if, .inclusive, .complex, .parallel, .event_choice) .node-card { width: 58px; height: 58px; margin: 15px; border-radius: 0; transform: rotate(45deg); padding: 0; justify-content: center; }
:is(.if, .inclusive, .complex, .parallel, .event_choice) .node-symbol { transform: rotate(-45deg); }
.event_choice .node-symbol { width: 32px; height: 32px; }
.foreach .node-card { top: v-bind(foreachTopCss); width: fit-content; height: auto; margin: 0 auto; padding: 0; background: transparent; }
.case-when .node-card { height: 100%; border-radius: 4px; padding: 0; }
.event-title { position: absolute; top: 84px; left: 50%; transform: translateX(-50%); width: 180px; text-align: center; font-size: 12px; line-height: 16px; font-weight: 600; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
:is(.if, .inclusive, .complex) .event-title { top: -32px; }
.foreach .event-title { top: v-bind(foreachTitleTopCss); width: 216px; font-weight: normal; }
.port { position: absolute; top: 44px; transform: translateY(-50%); width: 24px; height: 24px; border: 0; border-radius: 50%; background: transparent; color: var(--node-accent); cursor: pointer; display: flex; align-items: center; justify-content: center; padding: 0; touch-action: none; }
.port::before { content: ''; width: v-bind(portSize); height: v-bind(portSize); box-sizing: border-box; border: 1.5px solid currentColor; border-radius: 50%; background: var(--diagram-surface); }
.port.input { left: -12px; }
.port.output { right: -12px; }
.port-outcome { position: absolute; left: 22px; bottom: 20px; font-size: 12px; color: var(--diagram-line); white-space: nowrap; }
.output-false .port-outcome { top: 20px; bottom: auto; }
.port:hover::before, .port:focus-visible::before { background: currentColor; }
.port:focus-visible { outline: 2px solid var(--node-accent); outline-offset: 1px; }
.body-indicator { position: absolute; right: 8px; bottom: 6px; opacity: .55; }
.node-activity-marker { position: absolute; bottom: 6px; left: 50%; width: 30px; height: 12px; transform: translateX(-50%); }
.node-activity-marker.compensation-activity-marker { width: 18px; height: 16px; bottom: 4px; }
.node-activity-marker + .compensation-activity-marker { margin-left: 21px; }
.overlay { font-size: 10px; line-height: 16px; position: absolute; width: 220px; left: 50%; transform: translateX(-50%); text-align: center; }
.node-badge { position: absolute; top: -10px; right: 4px; z-index: 1; pointer-events: none; }
.state-success, .state-completed { --status-accent: var(--diagram-green-border); --status-fill: var(--diagram-green-fill); --status-text: var(--diagram-green-border); }
.state-error, .state-failed { --status-accent: var(--diagram-red-border); --status-fill: var(--diagram-red-fill); --status-text: var(--diagram-red-border); }
.state-running { --status-accent: var(--solaire-blue-accent); --status-fill: var(--solaire-blue-light); --status-text: var(--diagram-text); }
.state-waiting { --status-accent: var(--solaire-yellow-accent); --status-fill: var(--solaire-yellow-light); --status-text: var(--diagram-text); }
.state-running .node-card, .state-waiting .node-card { --node-accent: var(--status-accent); background: var(--status-fill); outline: 3px solid var(--status-accent); outline-offset: 4px; }
.foreach:is(.state-running, .state-waiting) .node-card { --node-fill: var(--status-fill); background: transparent; }
.body--dark .state-running { --status-fill: var(--solaire-blue-dark); }
.body--dark .state-waiting { --status-fill: var(--solaire-yellow-dark); }
:global(.handle-menu) { background: #fff; color: #292C30; border: 1px solid rgba(128, 128, 128, .24); border-radius: 12px; }
:global(.body--dark .handle-menu) { background: #101010; color: #EEEEF0; }
:global(.process-context-form) { width: min(480px, calc(100vw - 24px)); border: 1px solid var(--q-separator-color, rgba(128, 128, 128, .24)); border-radius: 10px; }
:global(.process-activity-form) { display: flex; flex-direction: column; }
:global(.process-activity-form) { width: min(640px, calc(100vw - 24px)); }
@media (max-width: 1023px) { .diagram-toolbar { padding: 10px; } .diagram-guide { max-width: 280px; } }
</style>
