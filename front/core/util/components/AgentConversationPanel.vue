<template>
  <component :is="conversationPanel" v-if="conversationPanel" :document-id="documentId" :project-task-id="projectTaskId" :before-send="beforeSend"
    :capture-document-focus="captureDocumentFocus" :capture-process-context="captureProcessContext" :visible="visible" :in-dialog="inDialog"
    @close="emit('close')" @open-document="emit('open-document', $event)">
    <template #context><slot name="context" /></template>
  </component>
</template>

<script setup lang="ts">
import { conversationPanel } from '../conversationPanel'
import type { DocumentFocus } from '../documentFocus'
import type { ProcessEditorContext } from '../processEditorContext'
defineProps<{
  projectTaskId?: number
  documentId?: string | null
  beforeSend?: () => Promise<boolean>
  captureDocumentFocus?: () => DocumentFocus | null
  captureProcessContext?: () => ProcessEditorContext
  visible: boolean
  inDialog?: boolean
}>()
const emit = defineEmits<{ close: []; 'open-document': [id: string] }>()
</script>
