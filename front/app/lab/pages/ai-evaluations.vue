<template>
  <q-page class="lab-page q-pa-md">
    <PageHeader :icon="navigationIcon(currentSection.icon)"
      :title="t('evaluation.labTitle', { name: t(currentSection.titleKey) })"
      :description="t(currentSection.descriptionKey)"
    >
      <template #actions>
        <q-btn v-if="labTab === 'work_items'" color="primary" icon="refresh" :label="t('evaluation.refresh')" :loading="store.loading" @click="load" />
      </template>
    </PageHeader>

    <div v-if="grantedRevision !== null" :key="grantedRevision" class="lab-tab-content">
      <template v-if="labTab === 'work_items'">
    <q-expansion-item :label="t('evaluation.contract.diagnosisBenchmarks')" icon="science" class="q-mb-md">
      <LabWorkbench mechanism="work_analysis" :can-edit="canEdit" class="q-pa-md" />
    </q-expansion-item>
    <q-banner v-if="store.error" rounded class="bg-solaire-red-light text-negative q-mb-md">
      <template #avatar><q-icon name="error_outline" /></template>
      {{ t('evaluation.loadError') }}
    </q-banner>

    <div class="lab-layout">
      <q-card flat bordered class="work-list-card">
        <q-card-section class="work-list-header">
          <div class="row items-center no-wrap q-gutter-sm">
            <q-icon name="fact_check" color="solaire-iris" size="24px" />
            <div class="text-subtitle1 text-weight-medium">{{ t('evaluation.savedWorkItems') }}</div>
            <q-space />
            <q-badge outline color="solaire-iris" :label="store.work_items.length" />
          </div>
          <div class="text-caption text-grey-7 q-mt-xs">{{ t('evaluation.savedWorkItemsHelp') }}</div>
        </q-card-section>
        <q-separator />
        <q-card-section class="work-list-controls">
          <q-btn v-if="canEdit" outline color="solaire-iris" icon="add" :label="t('evaluation.addWork')" @click="openCandidates" />
          <q-input v-model="workFilter" dense outlined clearable :placeholder="t('evaluation.searchWorkItems')">
            <template #prepend><q-icon name="search" /></template>
          </q-input>
        </q-card-section>
        <q-separator />

        <q-scroll-area v-if="filteredWorkItems.length" class="work-list-scroll">
          <q-list separator>
            <q-item
              v-for="reference in filteredWorkItems"
              :key="reference.work_id"
              clickable
              :active="reference.work_id === store.selectedWorkId"
              active-class="selected-work"
              @click="selectWork(reference.work_id)"
            >
              <q-item-section avatar>
                <q-avatar :color="statusColor(reference.work?.status)" text-color="white" size="36px">
                  <q-icon :name="statusIcon(reference.work?.status)" />
                </q-avatar>
              </q-item-section>
              <q-item-section>
                <q-item-label lines="2">{{ reference.work?.label ?? t('evaluation.unavailableWork') }}</q-item-label>
                <q-item-label caption>
                  {{ reference.work?.agent_name ?? t('evaluation.noAgent') }}
                  <template v-if="reference.work"> · {{ reference.work.status }}</template>
                </q-item-label>
                <q-item-label caption class="work-uuid">{{ workResourceUri(reference.work_id) }}</q-item-label>
              </q-item-section>
              <q-item-section side>
                <q-btn
                  v-if="canEdit"
                  flat
                  round
                  dense
                  icon="delete_outline"
                  color="negative"
                  :aria-label="t('evaluation.removeWork')"
                  :loading="removingWorkId === reference.work_id"
                  @click.stop="confirmRemove(reference.work_id)"
                >
                  <q-tooltip>{{ t('evaluation.removeWork') }}</q-tooltip>
                </q-btn>
              </q-item-section>
            </q-item>
          </q-list>
        </q-scroll-area>

        <q-card-section v-else class="empty-list text-center text-grey-7">
          <q-icon name="science" size="48px" color="grey-5" />
          <div class="q-mt-sm">{{ workFilter ? t('evaluation.noMatchingWorkItems') : t('evaluation.noWorkItems') }}</div>
        </q-card-section>
      </q-card>

      <div class="analysis-workspace">
        <q-card v-if="selectedWork" flat bordered>
          <q-card-section>
            <div class="row items-start q-col-gutter-md">
              <div class="col">
                <div class="row items-center q-gutter-sm q-mb-xs">
                  <q-icon name="psychology" color="solaire-iris" size="md" />
                  <div class="text-h6">{{ selectedWork.label }}</div>
                  <q-badge :color="statusColor(selectedWork.status)" :label="selectedWork.status" />
                  <q-badge v-if="selectedWork.paused" color="solaire-orange" :label="t('evaluation.paused')" />
                </div>
                <div class="text-caption text-grey-7">{{ workResourceUri(selectedWork.work_id) }}</div>
              </div>
              <div class="row q-gutter-xs">
                <q-chip dense icon="person">{{ selectedWork.agent_name ?? t('evaluation.noAgent') }}</q-chip>
                <q-chip dense icon="speed">{{ t('evaluation.effortValue', { value: selectedWork.effort }) }}</q-chip>
                <q-chip dense icon="payments">${{ selectedWork.cost.toFixed(4) }}</q-chip>
                <q-chip dense icon="history">{{ t('evaluation.attemptCount', { count: selectedWork.attempt_count }) }}</q-chip>
              </div>
            </div>
          </q-card-section>

          <q-separator />
          <q-card-section class="work-context-grid">
            <section>
              <div class="context-label">{{ t('evaluation.objective') }}</div>
              <EditorialContent :content="selectedWork.objective || t('evaluation.notProvided')" media-type="text/html" />
            </section>
            <section v-if="selectedWork.feedback">
              <div class="context-label">{{ t('evaluation.feedback') }}</div>
              <div class="pre-wrap">{{ selectedWork.feedback }}</div>
            </section>
            <section v-if="selectedWork.last_error">
              <div class="context-label text-negative">{{ t('evaluation.lastError') }}</div>
              <div class="pre-wrap text-negative">{{ selectedWork.last_error }}</div>
            </section>
          </q-card-section>

          <q-card-section class="q-pt-none">
            <q-input
              v-model="userContext"
              type="textarea"
              autogrow
              outlined
              maxlength="6000"
              counter
              :label="t('evaluation.userContext')"
              :hint="t('evaluation.userContextHelp')"
            />
            <div class="row items-center justify-between q-mt-md q-gutter-sm">
              <div class="text-caption text-grey-7">
                <q-icon name="verified_user" class="q-mr-xs" />
                {{ t('evaluation.liveEvidenceHelp') }}
              </div>
              <q-btn
                v-if="canEdit"
                color="solaire-iris"
                icon="manage_search"
                :label="store.selectedDiagnoses.length ? t('evaluation.analyzeAgain') : t('evaluation.analyzeWork')"
                :loading="store.analyzingWorkId === selectedWork.work_id"
                :disable="store.config?.lab_llm_id == null"
                @click="analyzeSelected"
              >
                <q-tooltip v-if="store.config?.lab_llm_id == null">{{ t('evaluation.selectLlmFirst') }}</q-tooltip>
              </q-btn>
            </div>
          </q-card-section>
        </q-card>

        <q-card v-else-if="selectedReference" flat bordered>
          <q-card-section class="empty-workspace text-center text-negative">
            <q-icon name="link_off" size="56px" />
            <div class="text-h6 q-mt-sm">{{ t('evaluation.unavailableWork') }}</div>
            <div>{{ t('evaluation.unavailableWorkHelp') }}</div>
          </q-card-section>
        </q-card>

        <q-card v-else flat bordered>
          <q-card-section class="empty-workspace text-center text-grey-7">
            <q-icon name="manage_search" size="64px" color="grey-5" />
            <div class="text-h6 q-mt-sm">{{ t('evaluation.selectWork') }}</div>
            <div>{{ t('evaluation.selectWorkHelp') }}</div>
          </q-card-section>
        </q-card>

        <q-card v-if="selectedReference" flat bordered class="diagnosis-history-card">
          <q-card-section class="row items-center q-col-gutter-md">
            <div class="col-12 col-md">
              <div class="row items-center q-gutter-sm">
                <q-icon name="history" color="solaire-iris" size="md" />
                <div>
                  <div class="text-weight-medium">{{ t('evaluation.diagnosisHistory') }}</div>
                  <div class="text-caption text-grey-7">{{ t('evaluation.diagnosisHistoryHelp') }}</div>
                </div>
              </div>
            </div>
            <div class="col-12 col-md-6">
              <q-select
                v-if="store.selectedDiagnoses.length"
                :model-value="store.selectedDiagnosisId"
                :options="diagnosisOptions"
                emit-value
                map-options
                outlined
                dense
                :label="t('evaluation.savedDiagnosis')"
                @update:model-value="selectDiagnosis"
              />
              <div v-else-if="store.diagnosesLoadingWorkId === store.selectedWorkId" class="row items-center q-gutter-sm text-grey-7">
                <q-spinner color="solaire-iris" />
                <span>{{ t('evaluation.loadingDiagnoses') }}</span>
              </div>
              <div v-else class="text-grey-7">{{ t('evaluation.noDiagnoses') }}</div>
            </div>
          </q-card-section>
        </q-card>

        <EvaluationAnalysisPanel v-if="analysis" :analysis="analysis" />
      </div>
    </div>

    <q-dialog data-confirmation v-model="removeWorkDialog">
      <q-card class="confirm-dialog galaris-dialog-card">
        <DialogHeader :title="t('evaluation.removeWork')" :close-label="t('common.close')" />
        <q-separator />
        <q-card-section class="galaris-dialog-body">{{ t('evaluation.removeWorkConfirm') }}</q-card-section>
        <q-card-actions align="right" class="galaris-dialog-actions">
          <q-btn outline color="primary" v-close-popup  :label="t('common.cancel')" />
          <q-btn data-autofocus
            color="negative"
            icon="delete_outline"
            :label="t('common.delete')"
            :loading="removingWorkId !== null"
            @click="removeSelectedWork"
          />
        </q-card-actions>
      </q-card>
    </q-dialog>

    <q-dialog v-model="candidateDialog">
      <q-card class="candidate-dialog galaris-dialog-card">
        <q-card-section class="galaris-dialog-title row items-center no-wrap">
          <div class="col">
            <div class="text-h6">{{ t('evaluation.addWork') }}</div>
            <div class="text-caption text-grey-7">{{ t('evaluation.addWorkHelp') }}</div>
          </div>
          <q-btn v-close-popup flat round dense icon="close" :aria-label="t('common.close')" />
        </q-card-section>
        <q-separator />
        <div class="galaris-dialog-body galaris-dialog-body--layout">
          <q-card-section>
            <q-input
              v-model="candidateSearch"
              debounce="300"
              outlined
              dense
              clearable
              :placeholder="t('evaluation.searchCandidates')"
            >
              <template #prepend><q-icon name="search" /></template>
            </q-input>
          </q-card-section>
          <q-separator />
          <q-scroll-area class="candidate-scroll">
            <div v-if="store.candidatesLoading" class="flex flex-center q-pa-xl">
              <q-spinner color="solaire-iris" size="40px" />
            </div>
            <q-list v-else-if="store.candidates.length" separator>
              <q-item v-for="candidate in store.candidates" :key="candidate.work_id">
                <q-item-section avatar>
                  <q-avatar :color="statusColor(candidate.status)" text-color="white">
                    <q-icon :name="statusIcon(candidate.status)" />
                  </q-avatar>
                </q-item-section>
                <q-item-section>
                  <q-item-label>{{ candidate.label }}</q-item-label>
                  <q-item-label caption lines="2">{{ richTextExcerpt(candidate.objective ?? '') || t('evaluation.notProvided') }}</q-item-label>
                  <q-item-label caption>{{ candidate.agent_name ?? t('evaluation.noAgent') }} · {{ formatDate(candidate.updated_at) }}</q-item-label>
                </q-item-section>
                <q-item-section side>
                  <q-btn
                    v-if="canEdit"
                    color="solaire-iris"
                    icon="add"
                    :label="t('evaluation.add')"
                    :loading="addingWorkId === candidate.work_id"
                    @click="addCandidate(candidate.work_id)"
                  />
                </q-item-section>
              </q-item>
            </q-list>
            <div v-else class="text-center text-grey-7 q-pa-xl">{{ t('evaluation.noCandidates') }}</div>
          </q-scroll-area>
        </div>
      </q-card>
    </q-dialog>
      </template>

      <LabWorkbench v-else :key="labTab" :mechanism="labTab" :can-edit="canEdit" />
    </div>
    <div class="q-mt-md">
      <q-btn outline  color="primary" icon="arrow_back" :label="t('common.back')" to="/lab" />
    </div>
  </q-page>
</template>

<script setup lang="ts">
import { DialogHeader } from '@/core/util'
import { navigationIcon } from '@/core/navigation'
import { computed, ref, watch } from 'vue'
import { useQuasar } from 'quasar'
import { useI18n } from 'vue-i18n'
import { usePrivilegeStore } from '@/core/authorize'
import { PageHeader, richTextExcerpt, EditorialContent } from '@/core/util'
import { retainStoreCatalogue, useActiveCatalogueReader } from '@/core/util/facade'
import { workResourceUri } from '@/app/work/interface'
import LabWorkbench from '../components/LabWorkbench.vue'
import EvaluationAnalysisPanel from '../components/EvaluationAnalysisPanel.vue'
import { labSections, type LabSectionKey } from '../presentation'
import { labSectionPrivileges } from '../access'
import { useEvaluationStore } from '../stores/evaluationStore'

type MechanismSection = Exclude<LabSectionKey, 'processes'>
const { section = 'work_items' } = defineProps<{ section?: MechanismSection }>()
const { t, locale } = useI18n()
const $q = useQuasar()
const store = useEvaluationStore()
const privilegeStore = usePrivilegeStore()
const canRead = computed(() => privilegeStore.loaded && privilegeStore.hasAnyPrivilege(labSectionPrivileges[section]))
// The page and its workbench share one subscription, including kept-alive views.
const activeView = useActiveCatalogueReader(
  () => canRead.value ? 'config' : undefined,
  key => {
    const release = retainStoreCatalogue(store, key)
    void store.loadConfig().catch(() => undefined)
    return release
  },
)
// A check that returns the same grants must not destroy an open experiment.
const grantedRevision = computed<number | null>(previous => {
  if (!activeView.value || !privilegeStore.loaded) return previous ?? null
  return canRead.value ? store.accessRevision : null
})
const canEdit = computed(() => (
  privilegeStore.hasPrivilege(labSectionPrivileges[section][1])
))
const labTab = computed<MechanismSection>(() => section)
const workFilter = ref('')
const removeWorkDialog = ref(false)
const workToRemove = ref<string | null>(null)
const removingWorkId = ref<string | null>(null)
const candidateDialog = ref(false)
const candidateSearch = ref('')
const addingWorkId = ref<string | null>(null)
const userContext = ref('')

const currentSection = computed(() => labSections.find(item => item.key === labTab.value) ?? labSections[0])

const selectedReference = computed(() => store.selectedReference)
const selectedWork = computed(() => selectedReference.value?.work ?? null)
const analysis = computed(() => store.selectedAnalysis)
const diagnosisOptions = computed(() => store.selectedDiagnoses.map(diagnosis => ({
  value: diagnosis.id,
  label: `${formatDate(diagnosis.created_at)} · ${t(`evaluation.verdict.${diagnosis.verdict}`)} · ${diagnosis.model}`,
})))
const filteredWorkItems = computed(() => {
  const needle = workFilter.value.trim().toLocaleLowerCase()
  if (!needle) return store.work_items
  return store.work_items.filter(reference => {
    const work = reference.work
    return [reference.work_id, work?.label, work?.objective, work?.agent_name, work?.status]
      .some(value => String(value ?? '').toLocaleLowerCase().includes(needle))
  })
})

watch(() => store.accessRevision, () => {
  candidateDialog.value = false
  candidateSearch.value = ''
  removeWorkDialog.value = false
  workToRemove.value = null
})
watch(candidateSearch, search => {
  if (candidateDialog.value && canEdit.value && activeView.value) void store.loadCandidates(search)
})
watch(() => store.selectedWorkId, () => {
  userContext.value = ''
})

watch([() => section, grantedRevision], ([active, revision]) => {
  if (active === 'work_items' && revision !== null) void load()
}, { immediate: true })

async function load(): Promise<void> {
  if (!canRead.value || !activeView.value) return
  try {
    await store.loadAll()
  } catch (error) {
    console.error('Failed to load the work item analysis Lab:', error)
  }
}

async function openCandidates(): Promise<void> {
  if (!canEdit.value) return
  candidateDialog.value = true
  try {
    await store.loadCandidates(candidateSearch.value)
  } catch (error) {
    console.error('Failed to load Lab work candidates:', error)
    $q.notify({ color: 'negative', icon: 'error', message: t('evaluation.candidatesError') })
  }
}

async function addCandidate(workId: string): Promise<void> {
  if (!canEdit.value) return
  addingWorkId.value = workId
  try {
    await store.addWork(workId)
    $q.notify({ color: 'positive', icon: 'science', message: t('evaluation.workAdded') })
  } catch (error) {
    console.error('Failed to add work to the Lab:', error)
    $q.notify({ color: 'negative', icon: 'error', message: t('evaluation.workAddError') })
  } finally {
    addingWorkId.value = null
  }
}

function confirmRemove(workId: string): void {
  if (!canEdit.value) return
  workToRemove.value = workId
  removeWorkDialog.value = true
}

async function removeSelectedWork(): Promise<void> {
  const workId = workToRemove.value
  if (!workId || removingWorkId.value !== null) return
  removingWorkId.value = workId
  try {
    const selected = store.selectedWorkId === workId
    await store.removeWork(workId)
    if (selected && store.selectedWorkId) await store.loadDiagnoses(store.selectedWorkId)
    removeWorkDialog.value = false
    workToRemove.value = null
  } catch (error) {
    console.error('Failed to remove work from the Lab:', error)
    $q.notify({ color: 'negative', icon: 'error', message: t('evaluation.removeWorkError') })
  } finally {
    removingWorkId.value = null
  }
}

async function selectWork(workId: string): Promise<void> {
  store.selectWork(workId)
  try {
    await store.loadDiagnoses(workId)
  } catch (error) {
    console.error('Failed to load saved work diagnoses:', error)
    $q.notify({ color: 'negative', icon: 'error', message: t('evaluation.diagnosisHistoryError') })
  }
}

function selectDiagnosis(diagnosisId: string | null): void {
  if (diagnosisId) store.selectDiagnosis(diagnosisId)
}

async function analyzeSelected(): Promise<void> {
  if (!canEdit.value) return
  if (!selectedWork.value) return
  const normalizedLocale = locale.value.toLowerCase()
  const language = normalizedLocale.startsWith('fr') ? 'fr' : normalizedLocale.startsWith('zh') ? 'zh' : 'en'
  try {
    await store.analyzeWork(selectedWork.value.work_id, language, userContext.value)
    $q.notify({ color: 'positive', icon: 'save', message: t('evaluation.diagnosisSaved') })
  } catch (error) {
    console.error('Work analysis failed:', error)
    $q.notify({ color: 'negative', icon: 'error', message: t('evaluation.analysisError') })
  }
}

function statusColor(status?: string): string {
  if (status === 'SUCCESS') return 'positive'
  if (status === 'ERROR') return 'negative'
  if (status === 'EXEC' || status === 'PLAN') return 'primary'
  if (status === 'DISPATCH') return 'deep-purple'
  return 'blue-grey'
}

function statusIcon(status?: string): string {
  if (status === 'SUCCESS') return 'check'
  if (status === 'ERROR') return 'error_outline'
  if (status === 'PLAN') return 'account_tree'
  if (status === 'EXEC') return 'smart_toy'
  return 'pending'
}

function formatDate(value?: string | null): string {
  return value ? new Intl.DateTimeFormat(locale.value, { dateStyle: 'medium', timeStyle: 'short' }).format(new Date(value)) : '—'
}
</script>

<style scoped>
.lab-page { min-width: 0; max-width: 100%; }
.lab-tab-content { min-width: 0; max-width: 100%; }
.lab-layout { display: grid; grid-template-columns: minmax(0, 1fr); gap: 16px; align-items: start; }
.work-list-header { padding-bottom: 14px; }
.work-list-controls { display: grid; grid-template-columns: auto minmax(240px, 1fr); align-items: center; gap: 12px; padding-top: 14px; padding-bottom: 14px; }
.work-list-controls .q-btn { justify-self: start; }
.work-list-scroll { height: min(340px, calc(100vh - 420px)); min-height: 240px; }
.selected-work { background: color-mix(in srgb, #673ab7 12%, transparent); color: inherit; }
.work-uuid { font-family: monospace; overflow-wrap: anywhere; }
.empty-list { min-height: 260px; display: flex; flex-direction: column; justify-content: center; }
.analysis-workspace { display: grid; gap: 16px; min-width: 0; }
.diagnosis-history-card { border-left: 4px solid color-mix(in srgb, #673ab7 65%, white); }
.empty-workspace { min-height: 360px; display: flex; flex-direction: column; align-items: center; justify-content: center; }
.work-context-grid { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 20px; }
.context-label { font-size: 0.78rem; text-transform: uppercase; letter-spacing: 0.04em; color: #616161; font-weight: 600; margin-bottom: 4px; }
body.body--dark .context-label { color: #bdbdbd; }
.pre-wrap { white-space: pre-wrap; overflow-wrap: anywhere; }
.confirm-dialog { width: min(480px, calc(100vw - 24px)); max-width: calc(100vw - 24px); }
.candidate-dialog { width: min(900px, calc(100vw - 24px)); max-width: calc(100vw - 24px); }
.confirm-dialog, .candidate-dialog { box-sizing: border-box; min-width: 0; }
.galaris-dialog-title > .col, .galaris-dialog-title > .text-h6 { min-width: 0; overflow-wrap: anywhere; }
.candidate-scroll { height: min(620px, 72vh); }
@media (max-width: 900px) {
  .work-list-controls { grid-template-columns: 1fr; }
  .work-list-scroll { height: 300px; min-height: 0; }
}
@media (max-width: 700px) { .work-context-grid { grid-template-columns: 1fr; } }
@media (max-width: 599px) {
  .candidate-scroll :deep(.q-item) { flex-wrap: wrap; gap: 8px; }
  .candidate-scroll :deep(.q-item__section--side) { width: 100%; padding-left: 0; align-items: flex-start; }
}
</style>
