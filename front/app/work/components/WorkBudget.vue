<template>
  <section :aria-label="t('work.budget.title')">
      <q-expansion-item v-model="showCosts" :label="t('work.costs.title')">
        <WorkCosts v-if="showCosts" :work-id="workId" />
      </q-expansion-item>
      <q-btn outline color="primary"  icon="refresh" :label="t('common.refresh')" :loading="loading" @click="load" />
      <p v-if="error" role="alert">{{ error }}</p>
      <template v-if="budget">
        <p>{{ t(budget.enabled ? 'work.budget.enabled' : 'work.budget.unlimited') }}</p>
        <p>{{ t(`work.budget.${budget.scope}`) }}</p>
        <dl>
          <dt>{{ t('work.budget.recorded') }}</dt>
          <dd>{{ t('work.budget.usage', { tokens: budget.recorded_tokens, cost: budget.recorded_cost.toFixed(4) }) }}</dd>
          <dt>{{ t('work.budget.reserved', { phases: budget.active_phases }) }}</dt>
          <dd>{{ t('work.budget.usage', { tokens: budget.reserved_tokens, cost: budget.reserved_cost.toFixed(4) }) }}</dd>
          <dt>{{ t('work.budget.remaining') }}</dt>
          <dd>{{ t('work.budget.capacity', {
            tokens: budget.remaining_tokens ?? '∞', cost: budget.remaining_cost?.toFixed(4) ?? '∞',
            seconds: budget.remaining_seconds == null ? '∞' : Math.floor(budget.remaining_seconds),
          }) }}</dd>
        </dl>
        <p class="text-caption">{{ t('work.budget.estimated') }}</p>
      </template>
  </section>
</template>

<script setup lang="ts">
import { ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { apiErrorDetail } from '@/core/api'
import { workService, type WorkBudget } from '../services/workService'
import WorkCosts from './WorkCosts.vue'

const props = defineProps<{ workId: string }>()
const { t } = useI18n()
const loading = ref(false)
const error = ref('')
const budget = ref<WorkBudget | null>(null)
const showCosts = ref(false)
let request = 0

async function load() {
  const current = ++request
  loading.value = true
  error.value = ''
  budget.value = null
  try {
    const result = await workService.getBudget(props.workId)
    if (current === request) budget.value = result
  } catch (cause) {
    if (current === request) error.value = apiErrorDetail(cause) ?? t('work.budget.error')
  } finally {
    if (current === request) loading.value = false
  }
}

watch(() => props.workId, load, { immediate: true })
</script>
