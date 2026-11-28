<template>
  <q-select :model-value="legacy ? null : targetCode" :options="result?.options ?? []" option-value="code" option-label="title"
    :display-value="displayTitle" :loading="loading" :readonly="readonly" :error="failed || incompatible"
    :error-message="t(failed ? 'nativeProcesses.callTarget.loadError' : 'nativeProcesses.callTarget.incompatible')"
    :hint="legacy && targetCode ? t('nativeProcesses.callTarget.legacy') : undefined"
    emit-value outlined map-options :label="t('nativeProcesses.callTarget.label')" @update:model-value="emit('select', $event)">
    <template #no-option>
      <q-item><q-item-section>{{ t(loading ? 'common.loading' : 'nativeProcesses.callTarget.empty') }}</q-item-section></q-item>
    </template>
    <template v-if="failed" #append>
      <q-btn flat round dense icon="refresh" :aria-label="t('nativeProcesses.retry')" @click.stop="retry++" />
    </template>
  </q-select>
</template>

<script setup lang="ts">
import { computed, ref, shallowRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { nativeProcessService, type CallTargets, type ProcessVariable } from '../services/nativeProcessService'

const props = defineProps<{
  outputs: ProcessVariable[]; targetCode: string | null
  readonly: boolean; legacy: boolean
}>()
const emit = defineEmits<{ select: [code: string] }>()
const { t } = useI18n()
const result = shallowRef<CallTargets>()
const loading = ref(false)
const failed = ref(false)
const retry = ref(0)
const request = computed(() => ({
  outputs: props.outputs, selected_code: props.targetCode,
}))
const displayTitle = computed(() => props.targetCode
  ? result.value?.selected_title ?? t(loading.value ? 'common.loading' : 'nativeProcesses.callTarget.unavailable')
  : undefined)
const incompatible = computed(() => Boolean(props.targetCode && result.value
  && !result.value.options.some(option => option.code === props.targetCode)))

watch([() => JSON.stringify(request.value), retry], async (_value, _previous, onCleanup) => {
  const controller = new AbortController()
  onCleanup(() => controller.abort())
  loading.value = true
  failed.value = false
  result.value = undefined
  try {
    const response = await nativeProcessService.callTargets(request.value, controller.signal)
    if (!controller.signal.aborted) result.value = response
  } catch {
    if (!controller.signal.aborted) failed.value = true
  } finally {
    if (!controller.signal.aborted) loading.value = false
  }
}, { immediate: true })
</script>
