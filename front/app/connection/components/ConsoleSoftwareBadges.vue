<template>
  <q-intersection once class="console-software" @visibility="visible = $event">
    <div v-if="visible" class="column items-start q-gutter-y-xs" aria-live="polite">
      <StatusBadge v-if="!software" class="console-software-badge q-mt-xs" tone="neutral"
        :label="t('connection.console.softwareChecking')" />
      <StatusBadge v-else-if="software.helper !== 'current'" class="console-software-badge q-mt-xs"
        :tone="software.helper === 'unknown' ? 'neutral' : 'warning'"
        :label="t(`connection.console.helperStatus.${software.helper}`)" />
      <StatusBadge v-if="software?.editor_configured === false" class="console-software-badge q-mt-xs"
        tone="warning" :label="t('connection.console.editorNotDeployed')" />
    </div>
  </q-intersection>
</template>

<script setup lang="ts">
import { ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { StatusBadge } from '@/core/util'
import { consoleService, type ConsoleSoftwareStatus } from '@/app/console/facade'
import type { Connection } from '../services/connectionService'

const props = defineProps<{ connection: Connection; revision?: number }>()
const { t } = useI18n()
const visible = ref(false)
const software = ref<ConsoleSoftwareStatus | null>(null)

watch(() => [visible.value, props.connection, props.revision] as const, async ([shown, connection], _, onCleanup) => {
  if (!shown) return
  const request = new AbortController()
  onCleanup(() => request.abort())
  software.value = null
  try {
    const { data } = await consoleService.softwareStatus(connection.id, request.signal)
    if (!request.signal.aborted) software.value = data
  } catch {
    if (!request.signal.aborted) software.value = { helper: 'unknown', editor_configured: null }
  }
})
</script>

<style scoped>
.console-software {
  min-height: 1px;
}

.console-software-badge {
  max-width: 100%;
}

.console-software-badge.galaris-status-badge--warning {
  background-color: var(--solaire-orange-light) !important;
  color: var(--solaire-warning-action-text) !important;
}

.body--dark .console-software-badge.galaris-status-badge--warning {
  background-color: var(--solaire-orange-dark) !important;
  color: var(--solaire-orange-accent) !important;
}

.console-software-badge :deep(span) {
  white-space: normal;
  overflow-wrap: anywhere;
}
</style>
