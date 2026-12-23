<template>
  <div class="height-resizer">
    <LibrarySplitterHandle horizontal :model-value="height" :limits="limits" :step="24"
      :label="label" :title="label" @update:model-value="emit('resize', $event)"
      @pointerdown="startResize" @pointermove="moveResize" @lostpointercapture="drag = null"
      @dblclick="emit('reset')" />
  </div>
</template>

<script setup lang="ts">
import LibrarySplitterHandle from './LibrarySplitterHandle.vue'

const props = defineProps<{
  height: number
  limits: readonly [number, number]
  label: string
}>()
const emit = defineEmits<{ resize: [height: number]; reset: [] }>()

let drag: { id: number; y: number; height: number } | null = null

function startResize(event: PointerEvent) {
  if (!event.isPrimary || event.button !== 0) return
  const handle = event.currentTarget as HTMLElement
  handle.setPointerCapture(event.pointerId)
  drag = { id: event.pointerId, y: event.clientY, height: props.height }
}

function moveResize(event: PointerEvent) {
  if (!drag || drag.id !== event.pointerId) return
  emit('resize', Math.max(props.limits[0], Math.min(props.limits[1], Math.round(drag.height + event.clientY - drag.y))))
}

</script>

<style scoped>
.height-resizer { position: relative; display: flex; justify-content: center; align-items: center; height: 0; }
.height-resizer .document-splitter-handle {
  box-sizing: border-box;
  cursor: ns-resize;
  touch-action: none;
  user-select: none;
  border-color: var(--chat-border-strong, color-mix(in srgb, currentColor 18%, transparent));
  color: var(--chat-text-muted, var(--solaire-gray-accent));
  background: var(--chat-surface-raised, var(--q-card-background, #fff));
  box-shadow: 0 2px 8px var(--chat-shadow, rgba(35, 46, 66, .12));
}
.height-resizer .document-splitter-handle:focus-visible { outline: 1px dashed currentColor; outline-offset: 2px; }
</style>
