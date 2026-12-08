<template>
  <q-select
    v-model="participant"
    :options="options"
    :loading="loading"
    :label="t('chat.home.withParticipant')"
    :aria-label="t('chat.home.withParticipant')"
    dense outlined clearable use-input
    :input-debounce="250"
    maxlength="200"
    @filter="filter"
    @popup-hide="cancel"
  >
    <template #prepend><q-icon name="people_outline" /></template>
    <template #no-option>
      <q-item><q-item-section role="status">{{ t(error ? 'chat.home.participantsError' : 'chat.home.noParticipants') }}</q-item-section></q-item>
    </template>
  </q-select>
</template>

<script setup lang="ts">
import { onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { chatService } from '../services/chatService'
import type { ChatParticipant } from '../types'

const { viewerAgentId } = defineProps<{ viewerAgentId: number | null }>()
const participant = defineModel<ChatParticipant | null>({ required: true })
const { t } = useI18n()
const options = ref<ChatParticipant[]>([])
const loading = ref(false)
const error = ref(false)
let request: AbortController | null = null

function cancel(): void {
  request?.abort()
  request = null
  loading.value = false
}

function filter(search: string, update: (callback: () => void) => void): void {
  cancel()
  const current = new AbortController()
  request = current
  loading.value = true
  error.value = false
  void chatService.participants(search, viewerAgentId, current.signal).then(result => {
    if (request === current) update(() => { options.value = result })
  }).catch(() => {
    if (request === current) update(() => { options.value = []; error.value = true })
  }).finally(() => {
    if (request === current) {
      request = null
      loading.value = false
    }
  })
}

watch(() => viewerAgentId, () => { cancel(); options.value = [] })
onBeforeUnmount(cancel)
</script>
