<template>
  <div v-if="directions.length" class="variable-bindings">
    <!-- A deferred menu refocus can steal keystrokes from the next field. -->
    <q-select v-for="direction in directions" :key="direction"
      :model-value="direction === 'inputs' ? inputs : outputs" :options="options(direction)"
      multiple use-chips use-input input-debounce="0" :transition-duration="0" emit-value map-options outlined dense hide-bottom-space
      :readonly="readonly" :label="t(`nativeProcesses.variables.${direction}`)"
      @filter="(value, update) => update(() => { searches[direction] = value })"
      @update:model-value="update(direction, $event)" />
  </div>
</template>
<script setup lang="ts">
import { computed, reactive } from 'vue'
import { useI18n } from 'vue-i18n'
import type { MultiInstance, NodeKind, ProcessVariable } from '../services/nativeProcessService'
import { allowsVariableDirection, type VariableDirection } from '../variableBindings'
const { inputs = [], outputs = [], variables, kind, multiInstance, readonly = false } = defineProps<{
  inputs?: string[]; outputs?: string[]; variables: ProcessVariable[]; kind?: NodeKind; multiInstance?: MultiInstance; readonly?: boolean
}>()
const emit = defineEmits<{ 'update:inputs': [value: string[]]; 'update:outputs': [value: string[]] }>()
const { t } = useI18n()
const directions = computed(() => (['inputs', 'outputs'] as VariableDirection[]).filter(direction => !kind || allowsVariableDirection(kind, direction)))
const searches = reactive({ inputs: '', outputs: '' })
function update(direction: VariableDirection, values: string[]): void {
  if (kind && !allowsVariableDirection(kind, direction)) return
  if (direction === 'inputs') emit('update:inputs', values)
  else emit('update:outputs', values)
}
function options(direction: VariableDirection): { value: string; label: string }[] {
  return variables.map(variable => ({ value: variable.name, label: variable.label ? `${variable.label} · ${variable.name}` : variable.name }))
    .filter(option => !kind || allowsVariableDirection(kind, direction, multiInstance, option.value))
    .filter(option => option.label.toLocaleLowerCase().includes(searches[direction].toLocaleLowerCase()))
}
</script>

<style scoped>
.variable-bindings {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: var(--process-field-gap, 8px);
}
.variable-bindings > :only-child {
  grid-column: 1 / -1;
}
@media (max-width: 1023.98px) {
  .variable-bindings { grid-template-columns: minmax(0, 1fr); gap: var(--process-field-gap, 4px); }
}
</style>
