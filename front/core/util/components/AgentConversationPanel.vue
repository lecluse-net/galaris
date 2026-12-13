<template>
  <component :is="conversationPanel" v-if="conversationPanel" v-bind="props"
    @close="emit('close')" @open-document="emit('open-document', $event)">
    <template #context><slot name="context" /></template>
  </component>
</template>

<script setup lang="ts">
import { conversationPanel, type ConversationPanelProps } from '../conversationPanel'
const props = defineProps<ConversationPanelProps>()
const emit = defineEmits<{ close: []; 'open-document': [id: string] }>()
</script>
