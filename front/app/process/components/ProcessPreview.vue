<template>
  <section ref="root" class="process-preview" :class="{ 'process-preview--inline': inline }">
    <div v-if="loading" class="q-pa-md" role="status"><q-spinner color="primary" /></div>
    <q-banner v-else-if="error" role="alert">{{ t('nativeProcesses.resources.unavailable') }}
      <template #action><q-btn color="primary" outline :label="t('common.retry')" @click="load" /></template>
    </q-banner>
    <template v-else-if="preview">
      <div v-if="!inline" class="q-pa-md">
        <q-badge outline>{{ t('nativeProcesses.readOnly') }}</q-badge>
        <p v-if="preview.description" class="q-mt-sm">{{ preview.description }}</p>
      </div>
      <BpmnCanvas ref="canvas" :model-value="graph" readonly auto-fit :embedded="embedded" :show-guide="!inline" :selected="selected" @select="selected = $event" @dismiss="selected = null">
        <template #inspector>
          <template v-if="selectedNode">
            <div class="galaris-dialog-body q-pa-sm">
              <div class="text-subtitle2">{{ selectedNode.title }}</div>
              <RichText v-if="selectedNode.config.prompt_media_type === 'text/html'" :content="String(selectedNode.config.prompt ?? '')" />
              <p v-else-if="selectedNode.config.prompt">{{ selectedNode.config.prompt }}</p>
              <q-btn color="primary" v-if="selectedNode.body" outline :label="t('nativeProcesses.openBody')" @click="path.push(selectedNode.id); selected = null" />
            </div>
            <q-card-actions align="right" class="galaris-dialog-actions">
              <ProcessDialogClose @close="selected = null" />
            </q-card-actions>
          </template>
        </template>
      </BpmnCanvas>
      <q-btn color="primary" v-if="path.length" outline icon="arrow_back" :label="t('nativeProcesses.resources.parentDiagram')" @click="parentDiagram" />
    </template>
  </section>
</template>
<script setup lang="ts">
import { computed, onBeforeUnmount, ref, shallowRef, watch, watchEffect, useTemplateRef } from 'vue'
import { useI18n } from 'vue-i18n'
import { captureElementRendering, RichText } from '@/core/util'
import type { RegisterDocumentReferenceActions } from '@/core/util/facade'
import BpmnCanvas from './BpmnCanvas.vue'
import ProcessDialogClose from './ProcessDialogClose.vue'
import { processResourceService, type ProcessResourcePreview } from '../services/processResourceService'
const { uri, agentId = null, inline = false, embedded = false, registerActions } = defineProps<{
  uri: string; agentId?: number | null; inline?: boolean; embedded?: boolean; registerActions?: RegisterDocumentReferenceActions
}>()
const emit = defineEmits<{ loaded: [preview: ProcessResourcePreview] }>()
const { t } = useI18n()
const preview = shallowRef<ProcessResourcePreview | null>(null), error = ref(false), loading = ref(false)
const selected = ref<string | null>(null), path = ref<string[]>([])
const graph = computed(() => {
  let value = preview.value!.graph
  for (const id of path.value) { const body = value.nodes.find(node => node.id === id)?.body; if (body) value = body }
  return value
})
const selectedNode = computed(() => preview.value ? graph.value.nodes.find(node => node.id === selected.value) : null)
const root = useTemplateRef('root')
const canvas = useTemplateRef('canvas')
function parentDiagram(): void { path.value.pop(); selected.value = null }
watchEffect(() => registerActions?.(preview.value ? [
  { id: 'process-fit', icon: 'fit_screen', label: t('nativeProcesses.fitDiagram'), run: () => canvas.value?.fit() },
  ...(path.value.length ? [{ id: 'process-parent', icon: 'arrow_back', label: t('nativeProcesses.resources.parentDiagram'), run: parentDiagram }] : []),
] : []))
async function capture(signal: AbortSignal): Promise<string> {
  const board = root.value?.querySelector<HTMLElement>('.diagram-board')
  if (!board || loading.value || error.value) throw new Error('Process rendering unavailable')
  // Static output cannot expose the actor dots' tooltips. Keep the same
  // localized assignments as text outside the fixed-size diagram.
  const assignments = document.createElement('ul')
  for (const item of board.querySelectorAll('button[aria-label][aria-description]')) {
    const row = document.createElement('li')
    row.textContent = [item.getAttribute('aria-label'), item.getAttribute('aria-description')].join(' — ')
    assignments.append(row)
  }
  const diagram = await captureElementRendering(board, signal)
  return assignments.childElementCount ? diagram + assignments.outerHTML : diagram
}
defineExpose({ capture })
let request: AbortController | undefined
async function load(): Promise<void> {
  request?.abort(); const controller = new AbortController(); request = controller
  preview.value = null; error.value = false; loading.value = true; selected.value = null; path.value = []
  try {
    const value = await processResourceService.preview(uri, agentId, controller.signal)
    if (!controller.signal.aborted) { preview.value = value; emit('loaded', value) }
  }
  catch { if (!controller.signal.aborted) error.value = true }
  finally { if (!controller.signal.aborted) loading.value = false }
}
watch(() => [uri, agentId], load, { immediate: true })
onBeforeUnmount(() => { request?.abort(); registerActions?.([]) })
</script>
<style scoped>
.process-preview { min-width: 0; }
.process-preview--inline :deep(.diagram-editor:not(.fullscreen)) { position: relative; }
.process-preview--inline :deep(.diagram-toolbar) { position: absolute; top: 4px; right: 4px; z-index: 4; padding: 4px; border: 0; background: var(--solaire-gray-light); opacity: 0; pointer-events: none; transition: opacity .15s; }
.process-preview--inline:hover :deep(.diagram-toolbar), .process-preview--inline:focus-within :deep(.diagram-toolbar) { opacity: 1; pointer-events: auto; }
.process-preview--inline :deep(.diagram-editor:not(.fullscreen) .bpmn-scroll) {
  /* Keep the overlay controls reachable when the diagram is zoomed far out. */
  min-height: 48px;
  max-height: var(--document-embed-height, min(320px, 72vh));
}
.body--dark .process-preview--inline :deep(.diagram-toolbar) { background: var(--solaire-gray-dark); }
.process-preview--inline :deep(.diagram-editor.fullscreen .bpmn-scroll) { height: calc(100dvh - 70px); }
.process-preview--inline :deep(.diagram-editor.fullscreen .diagram-toolbar) { opacity: 1; pointer-events: auto; }
@media (hover: none) { .process-preview--inline :deep(.diagram-toolbar) { opacity: 1; pointer-events: auto; } }
</style>
