<template>
  <div class="message-scroll-zone">
    <q-scroll-area ref="scrollArea" class="message-scroll" @scroll="onScroll"
      @wheel.passive="beginNavigation" @touchstart.passive="beginNavigation">
      <div v-if="store.loadingOlderMessages" class="history-loader"><q-spinner color="primary" size="20px" /></div>
      <MessageTimeline v-if="room" ref="timeline" v-bind="$attrs"
        :room-id="room.id" :agent-id="room.agent_id" :agent-name="room.agent_name"
        :messages="store.messages" :activity="store.activity" :live-round="store.liveRound"
        :pending-transcriptions="store.pendingVoiceTranscriptions" :loading="store.loadingSelectedRoom"
        :viewer-agent-id="store.viewerAgentId" :show-agent-avatars="!room.source"
        :deep-submissions="deep.room.value?.submissions" :deep-events="deep.events.value"
        @deep-stop="stopDeep" @deep-inspect="deep.openActivity" @controlled="refresh"
        @reply="emit('reply', $event)" @open-document="emit('openDocument', $event)"
        @history-navigation="beginNavigation" @block-rendered="followBottom"
        @layout-changed="followBottom" @message-visible="markVisibleMessageRead" />
    </q-scroll-area>
    <ScrollToBottomButton :visible="showBottom" @click="scrollToBottom" />
  </div>
</template>

<script setup lang="ts">
import { computed, nextTick, ref, useTemplateRef, watch, type UnwrapRef } from 'vue'
import type { QScrollArea } from 'quasar'
import type { useChatState } from '../stores/chat'
import type { useDeepConversation } from '../useDeepConversation'
import type { ConversationDocumentReference, MessengerMessage } from '../types'
import { chatService } from '../services/chatService'
import { useConversationVisibility } from '../useConversationVisibility'
import MessageTimeline from './MessageTimeline.vue'
import ScrollToBottomButton from './ScrollToBottomButton.vue'

defineOptions({ inheritAttrs: false })
const { store, deep, visible } = defineProps<{
  store: UnwrapRef<ReturnType<typeof useChatState>>
  deep: ReturnType<typeof useDeepConversation>
  visible: boolean
}>()
const emit = defineEmits<{
  reply: [message: MessengerMessage]
  openDocument: [document: Pick<ConversationDocumentReference, 'id' | 'label'>]
  error: [failure: unknown]
}>()
const room = computed(() => store.selectedRoom)
const timeline = useTemplateRef('timeline')
const scrollArea = useTemplateRef<QScrollArea>('scrollArea')
const showBottom = ref(false)
const { markVisibleMessageRead } = useConversationVisibility({
  roomId: () => room.value?.id ?? null,
  visible: () => visible,
  canRead: () => !store.loadingSelectedRoom && store.viewerAgentId === null,
  markRead: id => store.markSelectedRoomRead(id),
  setDisplayedRoom: id => store.setDisplayedRoom(id),
})

function refresh(): void {
  void store.refreshSelected().catch(error => emit('error', error))
}
async function stopDeep(id: string): Promise<void> {
  const roomId = room.value?.id
  if (!roomId) return
  try {
    await chatService.stopDeep(roomId, id)
    if (room.value?.id === roomId) deep.scheduleRefresh()
  } catch (error) { emit('error', error) }
}

let revision = 0
let following = true
let restoring = false
const frame = () => new Promise<void>(resolve => requestAnimationFrame(() => resolve()))
function beginNavigation(): void {
  revision++
  following = false
}
function followBottom(): void {
  if (!following || !visible) return
  requestAnimationFrame(() => {
    if (following && visible) scrollArea.value?.setScrollPercentage('vertical', 1, 0)
  })
}
async function scrollToBottom(): Promise<void> {
  const current = ++revision
  following = true
  showBottom.value = false
  await nextTick()
  for (let i = 0; i < 3; i++) {
    await frame()
    if (!visible || current !== revision || !scrollArea.value) return
    scrollArea.value.setScrollPercentage('vertical', 1, 0)
  }
}
async function onScroll(info: ReturnType<QScrollArea['getScroll']>): Promise<void> {
  if (restoring || !visible) return
  // QScrollArea debounces notifications. The user may already have scrolled
  // away when the initial jump to the bottom is reported.
  const target = scrollArea.value?.getScrollTarget()
  if (target && Math.abs(target.scrollTop - info.verticalPosition) > 1) return
  const atBottom = info.verticalSize - info.verticalContainerSize - info.verticalPosition <= 24
  showBottom.value = !atBottom
  if (atBottom && (info.verticalPosition > 120 || !store.hasOlderMessages)) {
    following = true
    void store.loadRecentMessages().catch(error => emit('error', error))
  }
  if (following || info.verticalPosition > 120 || store.loadingOlderMessages || !store.hasOlderMessages) return
  restoring = true
  const roomId = room.value?.id
  const { verticalPosition, verticalSize } = info
  try {
    await store.loadOlderMessages()
    await nextTick()
    const area = scrollArea.value
    if (!area || room.value?.id !== roomId || following) return
    area.setScrollPosition('vertical', verticalPosition + area.getScroll().verticalSize - verticalSize, 0)
    await frame()
    await frame()
  } catch (error) {
    if (room.value?.id === roomId) emit('error', error)
  } finally { restoring = false }
}
watch(() => room.value?.id, scrollToBottom, { immediate: true })
watch(() => [store.messages.length, store.liveRound, visible], followBottom, { flush: 'post' })
defineExpose({ beginNavigation, scrollToBottom,
  goToDeepSubmission: (id: string) => timeline.value?.goToDeepSubmission(id),
  goToMessage: (id: string) => timeline.value?.goToMessage(id),
})
</script>

<style scoped>
.message-scroll-zone { position: relative; flex: 1 1 auto; min-width: 0; min-height: 0; }
.message-scroll { width: 100%; height: 100%; min-width: 0; min-height: 0; }
.message-scroll :deep(.q-scrollarea__container) { overflow-x: hidden; overflow-anchor: none; }
.message-scroll :deep(.q-scrollarea__content) { width: 100%; min-width: 0 !important; max-width: 100%; }
.message-scroll :deep(.q-scrollarea__bar--h),
.message-scroll :deep(.q-scrollarea__thumb--h) { display: none; }
.history-loader { display: flex; justify-content: center; padding: 7px; background: var(--chat-page-bg); }
</style>
