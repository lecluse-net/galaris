<template>
  <section :aria-label="t('work.costs.title')">
    <h3>{{ t('work.costs.title') }}</h3>
    <q-btn outline color="primary" icon="refresh" :label="t('common.refresh')" :loading="loading" @click="load" />
    <p v-if="error" role="alert">{{ error }}</p>
    <template v-if="report">
      <p>{{ t('work.costs.workHelp') }}</p>
      <p>{{ t('work.costs.quality.' + report.summary.quality) }}</p>
      <dl>
        <dt>{{ t('work.costs.recorded') }}</dt><dd>{{ format(report.summary.recorded_cost) }}</dd>
        <dt>{{ t('work.costs.total') }}</dt><dd>{{ format(report.summary.total_cost) }}</dd>
        <dt>{{ t('work.costs.inference') }}</dt><dd>{{ format(report.summary.inference_cost) }}</dd>
      </dl>
      <p>{{ t('work.costs.coverage', { ...report.summary }) }}</p>
      <p v-if="report.work_items_without_calls">{{ t('work.costs.missing', { count: report.work_items_without_calls }) }}</p>
      <p v-if="report.restricted">{{ t('work.costs.restricted') }}</p>
      <h4>{{ t('work.costs.byPurpose') }}</h4>
      <dl v-for="(summary, purpose) in report.by_purpose" :key="purpose">
        <dt>{{ te('llmCalls.purposes.' + purpose) ? t('llmCalls.purposes.' + purpose) : purpose }}</dt><dd>{{ format(summary.recorded_cost) }} · {{ t('work.costs.quality.' + summary.quality) }}</dd>
      </dl>
      <p class="text-caption">{{ t('work.costs.help') }}</p>
    </template>
  </section>
</template>
<script setup lang="ts">
import { ref, watch, onBeforeUnmount } from 'vue'
import { useI18n } from 'vue-i18n'
import { apiErrorDetail } from '@/core/api'
import { formatDollars } from '@/core/util/facade'
import { workService, type WorkCostReport } from '../services/workService'
const props = defineProps<{ workId: string }>()
const { t, te, locale } = useI18n()
const loading = ref(false)
const error = ref('')
const report = ref<WorkCostReport | null>(null)
let request = 0
onBeforeUnmount(() => { request++ })
async function load() {
  const current = ++request
  loading.value = true
  error.value = ''
  report.value = null
  try {
    const value = await workService.getCosts(props.workId)
    if (current === request) report.value = value
  } catch (cause) {
    if (current === request) error.value = apiErrorDetail(cause) ?? t('work.costs.error')
  } finally {
    if (current === request) loading.value = false
  }
}
function format(value: number | null) {
  return value == null ? '—' : formatDollars(value, locale.value, { minimumFractionDigits: 0, maximumFractionDigits: 10 })
}
watch(() => props.workId, load, { immediate: true })
</script>
<style scoped>
h3, h4 { font-size: 1rem; font-weight: 600; }
dt { font-weight: 600; }
dd { margin: 0 0 12px; overflow-wrap: anywhere; }
</style>
