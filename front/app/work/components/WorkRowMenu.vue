<template><ActionContextMenu target=".active-work-row" :actions="actions" /></template>
<script setup lang="ts">
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { useQuasar } from 'quasar'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { showConfirmationDialog, useResourceCopy } from '@/core/util'
import { ActionContextMenu, type ContextAction } from '@/core/util'
import type { Work } from '../types'
import { useWorkStore } from '../stores/workStore'
import { workModelError } from '../services/workService'
import { canRetryWork, isManuallyPaused } from '../services/workStatusService'
const { work } = defineProps<{ work: Work }>()
const emit = defineEmits<{ select: [id: string]; changed: [] }>()
const { t } = useI18n(), $q = useQuasar(), permissions = usePrivilegeStore(), store = useWorkStore()
const busy = ref(false)
const { action: copyAction } = useResourceCopy()
async function command(action: 'run' | 'pause' | 'resume' | 'retry' | 'terminate'): Promise<void> {
  if (busy.value || !permissions.hasPrivilege(privileges.WORK_EDIT)) return
  busy.value = true
  try {
    if (action === 'run') await store.runWork(work.id)
    else if (action === 'pause') await store.pauseWork(work.id)
    else if (action === 'resume') await store.resumeWork(work.id)
    else if (action === 'retry') {
      const next = await store.retryWork(work.id, work.revision)
      if (next.id !== work.id) emit('select', next.id)
    } else await store.forceTerminateWork(work.id, work.revision)
    emit('changed')
  } catch (error) {
    const message = workModelError(error)
    if (!message) throw error
    $q.notify({ type: 'negative', message })
  } finally { busy.value = false }
}
function terminate(): void {
  const revision = work.revision
  showConfirmationDialog({ title: t('work.detail.forceTerminateConfirmTitle'),
    message: t('work.detail.forceTerminateConfirmMessage', { label: work.label }), cancel: true,
    ok: { label: t('work.detail.forceTerminateConfirmAction'), color: 'negative' },
  }).onOk(() => {
    if (work.revision !== revision) return
    void command('terminate').catch(() => $q.notify({ type: 'negative', message: t('common.anError') }))
  })
}
const actions = computed<ContextAction[]>(() => {
  const result: ContextAction[] = [{ key: 'details', icon: 'visibility', label: t('work.detailTitle'), run: () => emit('select', work.id) }, copyAction(`galaris://work/${work.id}`)]
  if (!permissions.hasPrivilege(privileges.WORK_EDIT)) return result
  const terminal = ['SUCCESS', 'ERROR'].includes(work.status)
  const executable = work.execution_expected !== false && work.coordination_type !== 'await_reply' && !work.is_coordination && !work.data?.awaiting_reply
  if (!terminal && executable) {
    if (!isManuallyPaused(work) && (work.status === 'CREATE' || work.paused)) result.push({ key: 'run', icon: 'play_arrow', label: t('work.detail.run'), disabled: busy.value, run: () => command('run') })
    result.push(isManuallyPaused(work)
      ? { key: 'resume', icon: 'play_arrow', label: t('work.detail.resume'), disabled: busy.value, run: () => command('resume') }
      : { key: 'pause', icon: 'pause', label: t('work.detail.pause'), disabled: busy.value, run: () => command('pause') })
  }
  if (canRetryWork(work)) result.push({ key: 'retry', icon: 'replay', label: t('work.detail.retry'), disabled: busy.value, run: () => command('retry') })
  if (!terminal) result.push({ key: 'terminate', icon: 'cancel', label: t('work.detail.forceTerminate'), negative: true, separator: true, disabled: busy.value, run: terminate })
  return result
})
</script>
