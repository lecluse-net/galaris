<route lang="json">
{ "path": "/work" }
</route>
<template>
  <q-page class="execution-monitoring-page q-pa-md">
    <PageHeader help-key="work" :help-text="$t('contextHelpPages.work')" :icon="navigationIcon('psychology')" :title="$t('nav.work')" :description="$t('nav.work_desc')">
      <template #title-after>
        <q-badge color="positive" rounded>
          <q-icon name="fiber_manual_record" size="10px" class="q-mr-xs" />
          {{ $t('work.overview.live') }}
        </q-badge>
      </template>
    </PageHeader>

    <q-tabs
      v-if="privilegeStore.loaded"
      v-model="activeTab"
      class="text-primary"
      active-color="primary"
      indicator-color="primary"
      align="left"
      outside-arrows
      mobile-arrows
    >
      <q-tab v-if="canReadConversations" name="conversations" icon="forum" :label="$t('conversation.history.tab')" />
      <q-tab v-if="canReadVoice" name="voice" icon="phone_in_talk" :label="$t('voice.history.tab')" />
      <q-tab v-if="canReadWorkItems" name="work" icon="psychology" :label="$t('work.tabs.work')" />
      <q-tab v-if="canReadLlm" name="llm" icon="monitor_heart" :label="$t('work.tabs.llmActivity')" />
      <q-tab
        v-if="canReadProcesses"
        name="processes"
        icon="account_tree"
        :label="$t('nav.processes')"
      />
    </q-tabs>

    <q-separator />

    <q-tab-panels v-if="privilegeStore.loaded" v-model="activeTab" animated class="bg-transparent">
      <q-tab-panel v-if="canReadConversations" name="conversations" class="q-pa-none q-pt-md">
        <ConversationHistory v-if="activeTab === 'conversations'" />
      </q-tab-panel>

      <q-tab-panel v-if="canReadVoice" name="voice" class="q-pa-none q-pt-md">
        <VoiceCallHistory v-if="activeTab === 'voice'" />
      </q-tab-panel>

      <q-tab-panel v-if="canReadWorkItems" name="work" class="q-pa-none q-pt-md">
        <template v-if="activeTab === 'work'">
          <div class="row q-col-gutter-md q-mb-lg">
            <div v-for="metric in workMetrics" :key="metric.label" class="col-6 col-md-3">
              <MetricCard :label="metric.label" :value="metric.value" :icon="metric.icon" :tone="metric.tone"
                :loading="store.recentLoading && !store.recentWorkItems.length" :interactive="isWorkFilterMetric(metric.key)"
                :active="workMetricFilterActive(metric.key)" @activate="toggleWorkMetricFilter(metric.key)">
                <q-tooltip v-if="isWorkFilterMetric(metric.key)">
                  {{ $t(workMetricFilterTooltip(metric.key)) }}
                </q-tooltip>
              </MetricCard>
            </div>
          </div>

          <!-- Work list -->
          <ActiveWorkItemsPanel @select="onWorkSelect" />

          <!-- Large work-detail dialog -->
          <q-dialog
            v-model="detailDialogOpen"
            no-route-dismiss
            transition-show="slide-up"
            transition-hide="slide-down"
          >
            <q-card class="work-detail-dialog galaris-detail-dialog galaris-dialog-card">
              <q-card-section class="galaris-dialog-title row items-center justify-between">
                <div class="text-h6">{{ $t('work.detailTitle') }}</div>
                <q-btn icon="close" :aria-label="$t('common.close')" flat round dense v-close-popup />
              </q-card-section>

              <q-card-section class="work-detail-content galaris-dialog-body">
                <WorkDetail
                  :work-id="selectedWorkId"
                  @refresh="refreshWorkDetail"
                  @delete="onDeleteFromDetail"
                  @work-change="onWorkChange"
                />
              </q-card-section>
            </q-card>
          </q-dialog>

          <!-- Deletion confirmation dialog. -->
          <q-dialog data-confirmation v-model="deleteDialogOpen">
            <q-card class="galaris-dialog-card">
              <q-card-section class="galaris-dialog-title row items-center">
                <q-icon name="warning" size="28px" />
                <span class="q-ml-sm text-h6">{{ $t('work.deleteConfirm') }}</span>
                <q-space />
                <q-btn v-close-popup flat round dense icon="close" :aria-label="$t('common.close')" />
              </q-card-section>
              <q-card-section class="galaris-dialog-body">
                <p>{{ $t('work.deleteMessage', { label: workToDelete?.label }) }}</p>
                <p class="text-caption text-grey">{{ $t('work.deleteReversible') }}</p>
              </q-card-section>
              <q-card-actions class="galaris-dialog-actions" align="right">
                <!-- eslint-disable-next-line galaris/ui-conventions -- Restore the borderless work confirmation actions. -->
                <q-btn flat :label="$t('common.cancel')" color="grey" v-close-popup />
                <!-- eslint-disable-next-line galaris/ui-conventions -- Restore the borderless work confirmation actions. -->
                <q-btn data-autofocus v-if="canEdit" flat :label="$t('common.delete')" color="negative" @click="confirmDelete" :loading="deleteLoading" />
              </q-card-actions>
            </q-card>
          </q-dialog>

        </template>
      </q-tab-panel>

      <q-tab-panel v-if="canReadLlm" name="llm" class="q-pa-none q-pt-md">
        <LlmActivityPanel v-if="activeTab === 'llm'" />
      </q-tab-panel>

      <q-tab-panel v-if="canReadProcesses" name="processes" class="q-pa-none q-pt-md">
        <ProcessRunsPanel v-if="activeTab === 'processes'" />
      </q-tab-panel>
    </q-tab-panels>
    <ResourceDetailDialog v-if="referenceTarget" :target="referenceTarget" @close="closeReference" />
  </q-page>
</template>

<script setup lang="ts">
import { navigationIcon } from '@/core/navigation'
import { ResourceDetailDialog, canonicalRichLink, richLinkTarget, type ResourceDetailTarget } from '@/core/util'
import { ref, onMounted, onUnmounted, computed, watch } from 'vue'
import { apiErrorDetail } from '@/core/api'
import { useRoute, useRouter } from 'vue-router'
import { useQuasar } from 'quasar'
import { useWorkStore, WorkDetail, ActiveWorkItemsPanel } from '@/app/work'
import { usePrivilegeStore } from '@/core/authorize'
import { privileges } from '@/core/authorize'
import { useI18n } from 'vue-i18n'
import { MetricCard, PageHeader } from '@/core/util'
import type { Work, WorkFull } from '@/app/work'

import { LlmActivityPanel } from '@/app/llm'
import { ConversationHistory } from '@/app/conversation'
import { VoiceCallHistory } from '@/app/voice'
import { ProcessRunsPanel } from '@/app/process'

type ActivityTab = 'work' | 'conversations' | 'voice' | 'llm' | 'processes'

const $q = useQuasar()
const { t } = useI18n()
const store = useWorkStore()
const privilegeStore = usePrivilegeStore()
const route = useRoute()
const router = useRouter()
const canReadConversations = computed(() => privilegeStore.hasAnyPrivilege([privileges.CONVERSATION_ACCESS, privileges.CONVERSATION_CONTROL]))
const canReadVoice = computed(() => privilegeStore.hasAnyPrivilege([privileges.VOICE_HISTORY_ACCESS, privileges.VOICE_HISTORY_CONTROL]))
const canReadWorkItems = computed(() => privilegeStore.hasAnyPrivilege([privileges.WORK_ACCESS, privileges.WORK_EDIT]))
const canReadLlm = computed(() => privilegeStore.hasAnyPrivilege([privileges.LLM_CALL_ACCESS, privileges.LLM_CALL_CONTROL]))
const canReadProcesses = computed(() => (
  privilegeStore.hasPrivilege(privileges.PROCESS_READ)
  || privilegeStore.hasPrivilege(privileges.PROCESS_EDIT)
  || privilegeStore.hasPrivilege(privileges.PROCESS_ADMIN)
))
const activeTab = ref<ActivityTab>(
  route.query.work_id && canReadWorkItems.value ? 'work' : tabFromQuery(route.query.tab),
)

// Permissions
const canEdit = computed(() => privilegeStore.hasPrivilege(privileges.WORK_EDIT))

const workMetrics = computed(() => {
  const summary = store.recentSummary
  return [
    {
      key: 'completed',
      label: t('work.overview.metrics.completed'),
      value: summary.completed,
      icon: 'check_circle',
      tone: 'green' as const,
    },
    {
      key: 'paused',
      label: t('work.overview.metrics.paused'),
      value: summary.paused,
      icon: 'pause_circle',
      tone: 'orange' as const,
    },
    {
      key: 'running',
      label: t('work.overview.metrics.running'),
      value: summary.running,
      icon: 'motion_photos_on',
      tone: 'blue' as const,
    },
    {
      key: 'errors',
      label: t('work.overview.metrics.errors'),
      value: summary.errors,
      icon: 'error',
      tone: 'red' as const,
    },
  ]
})

type WorkFilterMetric = 'paused' | 'running' | 'errors'

function isWorkFilterMetric(key: string): key is WorkFilterMetric {
  return key === 'paused' || key === 'running' || key === 'errors'
}

function workMetricFilterActive(key: string): boolean {
  if (key === 'paused') return store.recentPausedOnly
  if (key === 'running') return store.recentRunningOnly
  if (key === 'errors') return store.recentErrorsOnly
  return false
}

function workMetricFilterTooltip(key: WorkFilterMetric): string {
  if (workMetricFilterActive(key)) return 'work.overview.metrics.showAll'
  if (key === 'paused') return 'work.overview.metrics.showPausedOnly'
  if (key === 'running') return 'work.overview.metrics.showRunningOnly'
  return 'work.overview.metrics.showErrorsOnly'
}

function toggleWorkMetricFilter(key: string): void {
  if (key === 'paused') {
    store.setRecentPausedOnly(!store.recentPausedOnly)
  } else if (key === 'running') {
    store.setRecentRunningOnly(!store.recentRunningOnly)
  } else if (key === 'errors') {
    store.setRecentErrorsOnly(!store.recentErrorsOnly)
  }
}

// Selected work item state
const selectedWorkId = ref<string | null>(null)

// Dialog states
const detailDialogOpen = ref(false)
const deleteDialogOpen = ref(false)
const deleteLoading = ref(false)

const workToDelete = ref<Work | null>(null)

// Initialize
onMounted(() => {
  if (activeTab.value === 'work') {
    store.subscribeToWorkItems()
    openWorkFromQuery(route.query.work_id)
  }
})

onUnmounted(() => {
  store.unsubscribeFromWorkItems()
})

watch(activeTab, tab => {
  if (tab === 'work') {
    store.subscribeToWorkItems()
    openWorkFromQuery(route.query.work_id)
  } else {
    store.unsubscribeFromWorkItems()
  }

  // Keep a deep link while the current identity's privileges are still loading.
  if (!privilegeStore.loaded) return
  const query = { ...route.query }
  if (tab === 'processes') {
    query.tab = 'processes'
    delete query.work_id
  } else if (tab === 'llm') {
    query.tab = 'llm'
    delete query.work_id
  } else if (tab === 'voice') {
    query.tab = 'voice'
    delete query.work_id
  } else if (tab === 'work') {
    query.tab = 'work'
  } else {
    delete query.tab
    delete query.work_id
  }
  void router.replace({ query })
})

watch(() => route.query.tab, value => {
  const tab = tabFromQuery(value)
  if (activeTab.value !== tab) activeTab.value = tab
})

watch([canReadConversations, canReadVoice, canReadWorkItems, canReadLlm, canReadProcesses], () => {
  activeTab.value = route.query.work_id && canReadWorkItems.value ? 'work' : tabFromQuery(route.query.tab)
})

watch(() => route.query.work_id, (value, previous) => {
  if (!value && previous) {
    detailDialogOpen.value = false
    selectedWorkId.value = null
    return
  }
  openWorkFromQuery(value)
})
const referenceTarget = ref<ResourceDetailTarget | null>(null)
watch(() => route.fullPath, () => {
  const uri = canonicalRichLink(route.fullPath)
  const target = uri ? richLinkTarget(uri) : null
  referenceTarget.value = target && target.kind !== 'work' ? target : null
}, { immediate: true })
function closeReference(): void {
  referenceTarget.value = null
  const query = { ...route.query }
  delete query.round_id; delete query.voice_turn_id; delete query.voice_session_id
  void router.replace({ query })
}

function tabFromQuery(value: unknown): ActivityTab {
  const allowed: ActivityTab[] = []
  if (canReadConversations.value) allowed.push('conversations')
  if (canReadVoice.value) allowed.push('voice')
  if (canReadWorkItems.value) allowed.push('work')
  if (canReadLlm.value) allowed.push('llm')
  if (canReadProcesses.value) allowed.push('processes')
  return allowed.includes(value as ActivityTab) ? value as ActivityTab : (allowed[0] ?? 'conversations')
}

function openWorkFromQuery(value: unknown) {
  const workId = Array.isArray(value) ? value[0] : value
  if (!canReadWorkItems.value || typeof workId !== 'string' || !workId) return
  activeTab.value = 'work'
  selectedWorkId.value = workId
  detailDialogOpen.value = true
}

async function refreshWorkDetail() {
  // WorkDetail manages its own refresh lifecycle.
}

function onWorkSelect(workId: string) {
  selectedWorkId.value = workId
  detailDialogOpen.value = true
}

function onWorkChange(workId: string) {
  selectedWorkId.value = workId
}

function onDeleteFromDetail(work: WorkFull) {
  if (!canEdit.value) {
    $q.notify({ type: 'negative', message: t('work.notify.deleteDenied') })
    return
  }
  workToDelete.value = work as unknown as Work
  detailDialogOpen.value = false
  deleteDialogOpen.value = true
}

async function confirmDelete() {
  if (!workToDelete.value) return
  deleteLoading.value = true
  try {
    await store.deleteWork(workToDelete.value.id)
    $q.notify({ type: 'positive', message: t('work.notify.deleted') })
    if (selectedWorkId.value === workToDelete.value.id) {
      selectedWorkId.value = null
    }
    await store.fetchRecentWorkItems()
    deleteDialogOpen.value = false
  } catch (error) {
    $q.notify({
      type: 'negative',
      message: apiErrorDetail(error) || t('work.notify.deleteError'),
    })
  } finally {
    deleteLoading.value = false
    workToDelete.value = null
  }
}
</script>

<style scoped>
.work-detail-dialog {
  height: calc(100vh - 32px);
  display: flex;
  flex-direction: column;
}

.work-detail-content {
  flex: 1;
  overflow: auto;
  padding: 0;
}

@media (max-width: 599px) {
  .execution-monitoring-page {
    padding: 8px;
  }

}
</style>
