<template>
  <q-dialog :model-value="modelValue" :aria-label="label"
    @update:model-value="emit('update:modelValue', $event)">
    <q-card ref="settingsCard" class="galaris-dialog-card process-settings-card"
      :style="{ translate: `${offset.x}px ${offset.y}px` }">
      <DialogHeader :title="title" :close-label="t('nativeProcesses.closeSettings')"
        class="settings-drag-handle" tabindex="0" autofocus role="group" :aria-label="t('nativeProcesses.moveSettings')"
        :aria-keyshortcuts="removeShortcut ? 'Delete' : undefined"
        @pointerdown="beginDrag" @pointermove="moveDrag" @pointerup="endDrag" @pointercancel="endDrag"
        @lostpointercapture="endDrag" @keydown="handleKey" />
      <q-card-section class="galaris-dialog-body process-dialog-fields"><slot /></q-card-section>
      <q-card-actions align="right" class="galaris-dialog-actions">
        <slot name="actions" />
        <ProcessDialogClose @close="emit('update:modelValue', false)" />
      </q-card-actions>
    </q-card>
  </q-dialog>
</template>

<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref, useTemplateRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import type { QCard } from 'quasar'
import { DialogHeader } from '@/core/util'
import ProcessDialogClose from './ProcessDialogClose.vue'
import '../processDialogFields.css'

const props = defineProps<{ modelValue: boolean; title: string; label: string; removeShortcut?: boolean }>()
const emit = defineEmits<{ 'update:modelValue': [value: boolean]; remove: [] }>()
const { t } = useI18n()
const settingsCard = useTemplateRef<QCard>('settingsCard')
const offset = ref({ x: 0, y: 0 })
let drag: { pointer: number; x: number; y: number } | undefined

function keepInView(x = offset.value.x, y = offset.value.y): void {
  const card = settingsCard.value?.$el as HTMLElement | undefined
  if (!card) return
  const horizontal = Math.max(0, (window.innerWidth - card.offsetWidth) / 2 - 8)
  const vertical = Math.max(0, (window.innerHeight - card.offsetHeight) / 2 - 8)
  offset.value = { x: Math.max(-horizontal, Math.min(horizontal, x)), y: Math.max(-vertical, Math.min(vertical, y)) }
}

function beginDrag(event: PointerEvent): void {
  if (event.button !== 0 || drag || (event.target as Element).closest('button')) return
  const handle = event.currentTarget as HTMLElement
  handle.setPointerCapture(event.pointerId)
  drag = { pointer: event.pointerId, x: event.clientX - offset.value.x, y: event.clientY - offset.value.y }
}

function moveDrag(event: PointerEvent): void {
  if (drag?.pointer === event.pointerId) keepInView(event.clientX - drag.x, event.clientY - drag.y)
}

function endDrag(event: PointerEvent): void {
  if (drag?.pointer === event.pointerId) drag = undefined
}

const directions: Record<string, [number, number]> = { ArrowLeft: [-16, 0], ArrowRight: [16, 0], ArrowUp: [0, -16], ArrowDown: [0, 16] }
function handleKey(event: KeyboardEvent): void {
  if (event.target !== event.currentTarget || event.defaultPrevented || event.isComposing) return
  if (props.removeShortcut && event.key === 'Delete' && !event.repeat && !event.shiftKey && !event.ctrlKey && !event.altKey && !event.metaKey) {
    event.preventDefault()
    emit('remove')
    return
  }
  const direction = directions[event.key]
  if (!direction) return
  event.preventDefault()
  keepInView(offset.value.x + direction[0], offset.value.y + direction[1])
}

const onResize = () => keepInView()
watch(settingsCard, (card, _previous, onCleanup) => {
  drag = undefined
  if (!card) return
  keepInView()
  const observer = new ResizeObserver(onResize)
  observer.observe(card.$el as HTMLElement)
  onCleanup(() => observer.disconnect())
})
onMounted(() => window.addEventListener('resize', onResize))
onBeforeUnmount(() => window.removeEventListener('resize', onResize))
</script>

<style scoped>
.q-dialog__inner > .process-settings-card { width: 680px; max-width: calc(100vw - 48px); max-height: min(82dvh, 820px); }
.settings-drag-handle { cursor: grab; touch-action: none; user-select: none; }
.settings-drag-handle:active { cursor: grabbing; }
.settings-drag-handle:focus-visible { outline: 2px solid currentColor; outline-offset: -4px; }
@media (max-width: 1023.98px) {
  /* A movable window needs room around it on mobile too. */
  .process-settings-card {
    width: min(680px, calc(100vw - 32px)) !important;
    height: auto !important;
    max-height: min(82dvh, 820px) !important;
    border-radius: 4px !important;
  }
}
</style>
