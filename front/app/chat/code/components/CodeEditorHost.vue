<template>
  <!-- These iframe nodes stay at the same DOM location when panes/rooms change. -->
  <iframe v-for="editor in store.editors" :key="`${editor.session.id}:${editor.frameVersion ?? 0}`"
    v-show="visible && editor.session.workspace.id === store.activeId"
    :src="editor.session.url" :title="editor.session.workspace.label" :style="position"
    class="code-editor-frame" allow="clipboard-read; clipboard-write" referrerpolicy="no-referrer"
    :ref="element => setFrame(editor.session.id, element)" />
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch, type ComponentPublicInstance } from 'vue'
import { useAuthStore } from '@/core/user/facade'
import { useCodeStore } from '../stores/codeStore'
const store = useCodeStore()
const auth = useAuthStore()
watch(() => auth.user?.id, () => store.reset(), { flush: 'sync' })
const bounds = ref<DOMRect | null>(null)
const layer = ref(3)
const frames = new Map<string, HTMLIFrameElement>()
function setFrame(id: string, element: Element | ComponentPublicInstance | null): void {
  if (element instanceof HTMLIFrameElement) frames.set(id, element)
  else frames.delete(id)
}
function ready(event: MessageEvent): void {
  if (!['galaris.code.ready', 'galaris.code.failed'].includes(event.data?.type) || typeof event.data?.session !== 'string') return
  const editor = store.editors.find(item => item.session.id === event.data.session)
  if (!editor || event.origin !== new URL(editor.session.url).origin) return
  if (event.source !== frames.get(editor.session.id)?.contentWindow) return
  if (event.data.type === 'galaris.code.ready') {
    editor.loaded = true
    editor.launchFailed = false
    if (!editor.pendingRecoveryUrl) editor.error = false
  }
  else if (!editor.loaded) {
    editor.launchFailed = true
    editor.error = true
  }
}
const visible = computed(() => store.activeId !== null && bounds.value !== null && bounds.value.width > 0 && bounds.value.height > 0)
const position = computed(() => ({ left: `${bounds.value?.left ?? 0}px`, top: `${bounds.value?.top ?? 0}px`,
  width: `${bounds.value?.width ?? 0}px`, height: `${bounds.value?.height ?? 0}px`, zIndex: layer.value,
}))
let animation: number | undefined
let heartbeat: ReturnType<typeof setInterval> | undefined
function measure(): void {
  const element = store.anchor
  const dialog = element?.closest('.q-dialog')
  const dialogs = document.querySelectorAll('.q-dialog')
  const covered = dialog ? dialogs[dialogs.length - 1] !== dialog : dialogs.length > 0
  layer.value = dialog ? 6001 : 3
  const rect = element?.isConnected && !covered ? element.getBoundingClientRect() : null
  if (!rect || !bounds.value || ['left', 'top', 'width', 'height'].some(key => rect[key as keyof DOMRect] !== bounds.value?.[key as keyof DOMRect])) bounds.value = rect
  animation = requestAnimationFrame(measure)
}
// Retain the iframe and its buffers while hidden, without scanning the page on
// every frame. The anchor is restored when the workspace pane opens again.
watch(() => Boolean(store.anchor && store.activeId !== null && store.editors.length), tracking => {
  if (animation !== undefined) cancelAnimationFrame(animation)
  animation = undefined
  if (tracking) measure()
  else bounds.value = null
}, { immediate: true, flush: 'post' })
function protectBuffers(event: BeforeUnloadEvent): void {
  if (!store.editors.some(editor => editor.session.workspace.mode === 'edit')) return
  event.preventDefault()
}
function recheck(): void { void store.heartbeat(true) }
function recheckWhenVisible(): void {
  if (document.visibilityState === 'visible') recheck()
}
onMounted(() => {
  heartbeat = setInterval(() => { void store.heartbeat() }, 30_000)
  document.addEventListener('visibilitychange', recheckWhenVisible)
  window.addEventListener('online', recheck)
  window.addEventListener('beforeunload', protectBuffers)
  window.addEventListener('message', ready)
})
onBeforeUnmount(() => {
  store.reset()
  if (animation !== undefined) cancelAnimationFrame(animation)
  clearInterval(heartbeat)
  document.removeEventListener('visibilitychange', recheckWhenVisible)
  window.removeEventListener('online', recheck)
  window.removeEventListener('beforeunload', protectBuffers)
  window.removeEventListener('message', ready)
})
</script>

<style scoped>
.code-editor-frame { position: fixed; border: 0; background: var(--solaire-gray-light); }
body.body--dark .code-editor-frame { background: var(--solaire-gray-dark); }
</style>
