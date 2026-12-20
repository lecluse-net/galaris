<template>
  <section :aria-label="heading">
    <h2 class="text-h6 q-mt-none">{{ heading }}</h2>
    <div>
      <q-spinner v-if="loading" color="primary" />
      <q-banner v-else-if="failed" role="alert">
        {{ t('harnesses.policy.error') }}
        <template #action><q-btn color="primary" :label="t('common.retry')" @click="load" /></template>
      </q-banner>
      <q-form v-else-if="selected && policy" @submit="save">
        <p>{{ t('harnesses.policy.hint') }}</p>
        <p>{{ embedded ? t('harnesses.preferences.embeddedPolicyScope') : t('harnesses.preferences.policyScope', { name: te(selected.label) ? t(selected.label) : selected.label }) }}</p>
        <div class="row q-col-gutter-md q-mt-sm">
          <div v-for="field in fields" :key="field" class="col-12 col-md-6">
            <q-input v-model.number="policy[field]" type="number" outlined :disable="saving || !canEdit"
              :step="isSize(field) ? 0.000001 : 'any'"
              :label="t(`harnesses.policy.${field}`)" :hint="isOptional(field) ? t('harnesses.policy.optional') : undefined" />
          </div>
        </div>
        <p v-if="saveFailed" class="q-mt-md" role="alert">{{ t('harnesses.policy.saveError') }}</p>
        <p v-if="saved" class="q-mt-md" role="status">{{ t('harnesses.policy.saved') }}</p>
        <q-btn v-if="canEdit" class="q-mt-md" type="submit" color="primary" :loading="saving" :label="t('common.save')" />
      </q-form>
    </div>
    <q-banner v-if="!loading && !failed && !selected">{{ t('harnesses.preferences.noPolicies') }}</q-banner>
  </section>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { sizeInMegabytes, sizeFromMegabytes } from '@/core/util'
import type { HarnessExecutionConfiguration, HarnessExecutionPolicy } from '../services/harnessService'
import { onHarnessDraftReset, useHarnessProjection } from './useHarnessProjection'

const { providerCode, embedded = false } = defineProps<{
  providerCode: string
  embedded?: boolean
}>()
const { t, te } = useI18n()
const heading = computed(() => t('harnesses.policy.title'))
const privilegeStore = usePrivilegeStore()
const canEdit = computed(() => privilegeStore.hasPrivilege(privileges.HARNESS_CONFIG_EDIT)
  && privilegeStore.hasPrivilege(privileges.AGENT_MANAGE_ALL))
const { catalogue, load, loading, failed, state } = useHarnessProjection('configurations')
const saving = ref(false)
const saveFailed = ref(false)
const saved = ref(false)
const policy = ref<HarnessExecutionPolicy | null>(null)
let baseline: { code: string; revision: number; policy: HarnessExecutionPolicy } | undefined
let generation = 0
const selected = computed(() => catalogue.configurations.find(item => item.provider_code === providerCode))
const optionalFields = ['max_parallel_work_items', 'execution_timeout_seconds', 'idle_timeout_seconds'] as const
const sizeFields = ['max_message_bytes', 'max_result_bytes', 'max_stream_bytes'] as const
const fields = [...optionalFields, 'stream_close_timeout_seconds', ...sizeFields] as const
const isOptional = (field: string): boolean => (optionalFields as readonly string[]).includes(field)
const isSize = (field: string): boolean => (sizeFields as readonly string[]).includes(field)

function displayPolicy(value: HarnessExecutionPolicy): HarnessExecutionPolicy {
  const result = { ...value, disabled_capabilities: [...value.disabled_capabilities] }
  for (const field of sizeFields) result[field] = sizeInMegabytes(value[field])
  return result
}

function applyPolicy(value?: HarnessExecutionConfiguration) {
  baseline = value && { code: value.provider_code, revision: value.revision, policy: displayPolicy(value.descriptor.policy) }
  policy.value = baseline ? { ...baseline.policy } : null
}

onHarnessDraftReset(() => {
  generation++
  saving.value = false
  applyPolicy()
})

watch([selected, () => providerCode, canEdit, () => privilegeStore.loading, () => state.accessDenied], ([value]) => {
  if (privilegeStore.loading) return
  saved.value = false
  saveFailed.value = false
  // Keep the draft and its original revision together. Refreshing permissions
  // cannot authorize overwriting a concurrent change on the server.
  if (canEdit.value && !state.accessDenied && baseline?.code === providerCode && policy.value
    && fields.some(field => policy.value?.[field] !== baseline?.policy[field])) return
  applyPolicy(value)
}, { immediate: true })

watch([() => catalogue.accessRevision, () => providerCode], () => {
  generation++
  saving.value = false
}, { flush: 'sync' })

async function save(): Promise<void> {
  if (!canEdit.value || !selected.value || !policy.value || !baseline || saving.value) return
  const ticket = generation
  const current = selected.value
  const update = { ...policy.value }
  for (const field of sizeFields) update[field] = sizeFromMegabytes(update[field])
  for (const field of optionalFields) {
    if (update[field] === null || String(update[field]) === '') update[field] = null
  }
  saving.value = true
  saveFailed.value = false
  saved.value = false
  try {
    const result = await catalogue.saveConfiguration(current.provider_code, baseline.revision, update)
    if (ticket !== generation) return
    applyPolicy(result)
    await nextTick()
    if (ticket !== generation) return
    saved.value = true
  } catch {
    if (ticket === generation) saveFailed.value = true
  } finally {
    if (ticket === generation) saving.value = false
  }
}

onBeforeUnmount(() => { generation += 1 })
</script>
