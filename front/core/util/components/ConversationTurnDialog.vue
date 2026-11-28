<template>
  <q-dialog v-model="open" @hide="emit('hide')">
    <q-card class="conversation-turn-dialog galaris-detail-dialog galaris-dialog-card" :style="{ width }">
      <DialogHeader :title="title" :icon="icon" :close-label="closeLabel" />
      <q-separator />
      <div class="galaris-dialog-body">
        <slot />
      </div>
      <q-card-actions v-if="closeActionLabel" align="right" class="galaris-dialog-actions">
        <q-btn v-close-popup color="primary" :label="closeActionLabel" />
      </q-card-actions>
    </q-card>
  </q-dialog>
</template>

<script setup lang="ts">
import DialogHeader from './DialogHeader.vue'
const open = defineModel<boolean>({ required: true })
const emit = defineEmits<{ hide: [] }>()
defineProps<{
  title: string
  closeLabel: string
  closeActionLabel?: string
  icon: string
  width?: string
}>()
</script>
