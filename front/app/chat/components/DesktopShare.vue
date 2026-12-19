<template>
  <span :data-desktop-room="room" :data-desktop-agent="agent" style="display: contents">
    <q-btn v-if="state" flat round dense data-desktop-toggle
      :icon="active ? 'stop_screen_share' : state === 'starting' ? 'hourglass_top' : 'screen_share'"
      :color="active ? 'negative' : 'primary'" :aria-pressed="active" :aria-label="label">
      <q-tooltip>{{ label }}</q-tooltip>
    </q-btn>
  </span>
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'

defineProps<{ room: string; agent: number }>()
const { t } = useI18n()
// The isolated Desktop world owns trusted clicks and the local grant.
// No IPC, capture bytes or device credentials enter the web application.
const state = ref('')
const active = computed(() => state.value === 'on')
const label = computed(() => t(active.value ? 'chat.stopDesktop'
  : state.value === 'starting' ? 'chat.cancelDesktop' : 'chat.shareDesktop'))
let observer: MutationObserver | undefined
onMounted(() => {
  const update = () => { state.value = document.documentElement.dataset.desktopSharing ?? '' }
  observer = new MutationObserver(update)
  observer.observe(document.documentElement, { attributes: true, attributeFilter: ['data-desktop-sharing'] })
  update()
})
onUnmounted(() => observer?.disconnect())
</script>
