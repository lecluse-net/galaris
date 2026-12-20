<template>
  <q-card flat bordered>
    <q-card-section>
      <q-linear-progress v-if="loading && !data" indeterminate color="primary" class="q-mb-sm" />
      <q-form v-if="editable" class="row items-center q-gutter-sm" @submit="start">
        <q-input v-model="root" class="col" outlined dense :label="t('dream.indexing.root')" />
        <q-btn color="primary" type="submit" :loading="busy" :disable="!root.trim()" :label="t('dream.indexing.start')" />
      </q-form>
      <div v-if="error" role="alert" class="q-mt-sm">{{ t('dream.indexing.error') }}</div>
      <q-btn v-if="error" outline color="primary" :label="t('common.retry')" @click="load" />
      <p v-if="data" class="q-mt-sm">{{ t('dream.indexing.repairs', { pending: data.pending_repairs, failed: data.failed_repairs }) }}</p>
      <q-btn v-if="editable && data?.failed_repairs" outline color="primary" :label="t('dream.indexing.retryRepairs')" @click="retryRepairs" />
      <q-table v-if="data" :rows="data.runs" :columns="columns" row-key="id" :loading="loading"
        v-model:pagination="pagination" :rows-per-page-options="[10, 20, 50, 100, 500]"
        :no-data-label="t('dream.indexing.empty')" @request="requested">
        <template #body-cell-status="props"><q-td :props="props">{{ t(`dream.indexing.status.${props.row.status}`) }}</q-td></template>
        <template #body-cell-actions="props"><q-td :props="props">
          <q-btn v-if="editable && ['queued', 'running', 'retry'].includes(props.row.status)" outline color="primary"
            :label="t('common.cancel')" @click="cancel(props.row.id)" />
        </q-td></template>
      </q-table>
    </q-card-section>
  </q-card>
</template>
<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import type { QTableColumn } from 'quasar'
import { fileIndexService, type FileIndexPage } from '../services/fileIndexService'
import { createVisiblePoller, isCatalogueAccessDenied } from '@/core/util/facade'
const { agentId, editable } = defineProps<{ agentId: number; editable: boolean }>()
const { t } = useI18n()
const root = ref(''), busy = ref(false), loading = ref(false), error = ref(false)
const data = ref<FileIndexPage | null>(null)
const pagination = ref({ page: 1, rowsPerPage: 50, rowsNumber: 0 })
let request: AbortController | undefined
let displayedPage = 0
let displayedSize = 0
const columns = computed<QTableColumn[]>(() => [
  { name: 'root', label: t('dream.indexing.root'), field: 'root_uri', align: 'left' },
  { name: 'status', label: t('dream.indexing.state'), field: 'status', align: 'left' },
  { name: 'scanned', label: t('dream.indexing.scanned'), field: 'scanned', align: 'right' },
  { name: 'directories', label: t('dream.indexing.directories'), field: 'directories', align: 'right' },
  { name: 'error', label: t('dream.indexing.failure'), field: 'error_type', align: 'left' },
  { name: 'actions', label: '', field: 'id' },
])
// Indexing has no browser progress stream. Follow active work every 5 s and
// discover runs started elsewhere within 30 s while the panel stays visible.
const poller = createVisiblePoller(read, () => {
  const page = data.value
  return page?.pending_repairs || page?.runs.some(run => ['queued', 'running', 'retry'].includes(run.status))
    ? 5_000 : 30_000
})
async function read() {
  const current = request = new AbortController()
  const owner = agentId
  loading.value = true
  try {
    const result = await fileIndexService.list(owner, pagination.value.page, pagination.value.rowsPerPage, current.signal)
    if (current.signal.aborted || owner !== agentId) return
    data.value = result
    displayedPage = pagination.value.page
    displayedSize = pagination.value.rowsPerPage
    pagination.value.rowsNumber = result.total
    error.value = false
  } catch (reason) {
    if (current.signal.aborted || owner !== agentId) return
    if (isCatalogueAccessDenied(reason) || displayedPage !== pagination.value.page || displayedSize !== pagination.value.rowsPerPage) {
      data.value = null
    }
    error.value = true
  } finally {
    request = undefined
    loading.value = false
  }
}
function load() {
  // A page change or successful write supersedes an older background snapshot.
  request?.abort()
  return poller.refresh()
}
async function start() {
  const owner = agentId
  busy.value = true
  try { await fileIndexService.start(owner, root.value.trim()); if (owner === agentId) await load() }
  catch { if (owner === agentId) error.value = true }
  finally { busy.value = false }
}
async function cancel(id: string) {
  const owner = agentId
  try { await fileIndexService.cancel(owner, id); if (owner === agentId) await load() }
  catch { if (owner === agentId) error.value = true }
}
async function retryRepairs() {
  const owner = agentId
  try { await fileIndexService.retryRepairs(owner); if (owner === agentId) await load() }
  catch { if (owner === agentId) error.value = true }
}
function requested({ pagination: next }: { pagination: { page: number; rowsPerPage: number } }) {
  pagination.value = { ...pagination.value, ...next }
  void load()
}
watch(() => agentId, () => {
  data.value = null
  error.value = false
  root.value = ''
  pagination.value.page = 1
  void load()
})
onMounted(() => { void load() })
onBeforeUnmount(() => { request?.abort(); poller.stop() })
</script>
