<template>
  <div v-for="variable in variables" :key="variable.name" class="q-mb-sm">
    <q-select v-if="variable.type === 'bool'" :model-value="current(variable.name)" emit-value map-options outlined dense clearable
      :options="booleans" :label="variable.label || variable.name" :disable="busy || values[variable.name] === null"
      @update:model-value="value => set(variable.name, value ?? undefined)" />
    <q-input v-else :model-value="current(variable.name)" outlined dense clearable
      :type="variable.type === 'date' ? 'date' : ['array', 'object'].includes(variable.type) ? 'textarea' : 'text'"
      :stack-label="variable.type === 'date'" :label="variable.label || variable.name" :disable="busy || current(variable.name) === null"
      :hint="variable.default ? t('nativeProcesses.simulation.defaultHint') : variable.description || variable.type"
      @update:model-value="value => set(variable.name, value == null ? undefined : String(value))" />
    <q-checkbox v-if="variable.nullable" :model-value="values[variable.name] === null" :disable="busy"
      :label="t('nativeProcesses.inputs.explicitNull')"
      @update:model-value="value => set(variable.name, value ? null : undefined)" />
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import type { ProcessVariable } from '../services/nativeProcessService'

defineProps<{ variables: ProcessVariable[]; busy: boolean }>()
const values = defineModel<Record<string, string | null>>({ required: true })
const { t } = useI18n()
const booleans = computed(() => [
  { label: t('nativeProcesses.inputs.true'), value: 'true' },
  { label: t('nativeProcesses.inputs.false'), value: 'false' },
])

function current(name: string): string | null | undefined {
  return Object.hasOwn(values.value, name) ? values.value[name] : undefined
}

function set(name: string, value: string | null | undefined): void {
  const next = Object.assign(Object.create(null) as Record<string, string | null>, values.value)
  if (value === undefined) delete next[name]
  else next[name] = value
  values.value = next
}
</script>
