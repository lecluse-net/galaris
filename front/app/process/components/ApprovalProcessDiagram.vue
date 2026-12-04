<template>
  <div class="approval-process-diagram">
    <BpmnCanvas :key="path.join('/')" :model-value="current" readonly auto-fit embedded :show-guide="false" @select="openBody">
      <template v-if="path.length" #toolbar-leading>
        <q-btn color="primary" icon="arrow_back" :label="t('nativeProcesses.resources.parentDiagram')" @click="path = path.slice(0, -1)" />
      </template>
    </BpmnCanvas>
  </div>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import type { ApprovalProcessGraph } from '../approvalDiagram'
import BpmnCanvas from './BpmnCanvas.vue'

const { graph } = defineProps<{ graph: ApprovalProcessGraph }>()
const { t } = useI18n()
const path = ref<string[]>([])
const current = computed(() => path.value.reduce(
  (scope, id) => scope.nodes.find(node => node.id === id)?.body ?? scope, graph,
))

watch(() => graph, () => { path.value = [] })
function openBody(id: string): void {
  if (current.value.nodes.some(node => node.id === id && node.body)) path.value = [...path.value, id]
}
</script>

<style scoped>
.approval-process-diagram { min-width: 0; max-width: 100%; }
.approval-process-diagram :deep(.diagram-editor:not(.fullscreen) .bpmn-scroll) { max-height: min(320px, 55dvh); }
</style>
