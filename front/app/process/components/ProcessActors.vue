<template>
  <q-card flat bordered>
    <q-card-section class="q-gutter-y-md">
      <div class="text-subtitle2">{{ t('nativeProcesses.actors') }}</div>
      <div class="row q-gutter-sm">
        <q-chip v-for="actor in relativeActors" :key="actor.id" square
          :style="{ backgroundColor: solaireCss[actor.color ?? 'gray'][$q.dark.isActive ? 'dark' : 'light'] }">
          <span class="actor-dot q-mr-sm" :style="{ backgroundColor: solaireCss[actor.color ?? 'gray'].accent }" />
          {{ t(`nativeProcesses.${actor.name}`) }}
        </q-chip>
      </div>
      <q-banner v-if="humansError && !readonly && modelValue.some(actor => actor.kind === 'human')" role="alert">
        {{ t('nativeProcesses.humanOptionsError') }}
        <template #action><q-btn color="primary" :label="t('nativeProcesses.retry')" @click="emit('reloadHumans')" /></template>
      </q-banner>
      <div v-if="modelValue.length" class="actor-list">
        <q-card v-for="actor in modelValue" :key="actor.id" flat bordered>
          <q-card-section class="actor-fields">
            <div class="row items-center no-wrap q-gutter-x-sm">
              <span class="actor-dot" :style="{ backgroundColor: solaireCss[actor.color ?? 'gray'].accent }" aria-hidden="true" />
              <q-input class="col" :model-value="actor.name" dense outlined :readonly="readonly" maxlength="255"
                :label="t('nativeProcesses.actorName')" @update:model-value="update(actor, { name: String($event ?? '') })" />
              <q-btn v-if="!readonly" flat round dense color="negative" icon="delete_outline" :disable="used.has(actor.id)"
                :aria-label="t('nativeProcesses.removeActor', { name: actor.name })" @click="remove(actor)" />
            </div>
            <div class="actor-details">
              <div>
                <q-select :model-value="actor.kind" :options="types" emit-value map-options outlined dense
                  :readonly="readonly || used.has(actor.id)" :label="t('nativeProcesses.actorKind')"
                  @update:model-value="update(actor, { kind: $event, agent_id: null, user_id: null })" />
              </div>
              <div>
                <q-select :model-value="actor.color ?? 'gray'" :options="colors" emit-value map-options outlined dense
                  :readonly="readonly" :label="t('nativeProcesses.actorColor')" @update:model-value="update(actor, { color: $event })">
                  <template #option="scope">
                    <q-item v-bind="scope.itemProps">
                      <q-item-section avatar><span class="actor-dot" :style="{ backgroundColor: solaireCss[scope.opt.value as SolaireColor].accent }" /></q-item-section>
                      <q-item-section>{{ scope.opt.label }}</q-item-section>
                    </q-item>
                  </template>
                </q-select>
              </div>
            </div>
            <ProcessAgentSelect v-if="actor.kind === 'agent'" :model-value="actor.agent_id" :options="agentOptions"
              :display-value="assignmentLabel(actor)" outlined dense :readonly="readonly" :label="t('nativeProcesses.assignedAgent')"
              @update:model-value="update(actor, { agent_id: $event })" />
            <q-select v-else :model-value="actor.user_id" :options="humanOptions" :display-value="assignmentLabel(actor)"
              option-value="id" option-label="label" emit-value map-options outlined dense :readonly="readonly" :loading="humansLoading"
              :label="t('nativeProcesses.assignedHuman')" @update:model-value="update(actor, { user_id: $event })" />
          </q-card-section>
        </q-card>
      </div>
      <q-btn v-if="!readonly" color="primary" icon="person_add" :label="t('nativeProcesses.addActor')" @click="add" />
    </q-card-section>
  </q-card>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { solaireColors, solaireCss, type SolaireColor } from '@/core/util'
import ProcessAgentSelect from './ProcessAgentSelect.vue'
import { relativeActors } from '../graphEditing'
import type { ProcessActor, ProcessAgentOption } from '../services/nativeProcessService'

const { modelValue, used, readonly, agents, humans } = defineProps<{
  modelValue: ProcessActor[]
  used: ReadonlySet<string>
  readonly: boolean
  agents: ProcessAgentOption[]
  humans: { id: number; label: string }[]
  humansLoading: boolean
  humansError: boolean
}>()
const emit = defineEmits<{ 'update:modelValue': [value: ProcessActor[]]; reloadHumans: [] }>()
const { t } = useI18n()
const types = computed(() => (['agent', 'human'] as const).map(value => ({ value, label: t(`nativeProcesses.actorTypes.${value}`) })))
const colors = computed(() => solaireColors.map(value => ({ value, label: t(`nativeProcesses.actorColors.${value}`) })))
const pendingOption = computed(() => ({ id: null, label: t('nativeProcesses.assignAtLaunch') }))
const agentOptions = computed(() => [pendingOption.value, ...agents])
const humanOptions = computed(() => [pendingOption.value, ...humans])

function assignmentLabel(actor: ProcessActor): string {
  const identity = actor.kind === 'agent' ? actor.agent_id : actor.user_id
  if (identity == null) return pendingOption.value.label
  const options = actor.kind === 'agent' ? agents : humans
  return options.find(option => option.id === identity)?.label ?? `#${identity}`
}
function update(actor: ProcessActor, changes: Partial<ProcessActor>): void {
  if (!readonly) emit('update:modelValue', modelValue.map(item => item.id === actor.id ? { ...actor, ...changes } : item))
}
function remove(actor: ProcessActor): void {
  if (!readonly && !used.has(actor.id)) emit('update:modelValue', modelValue.filter(item => item.id !== actor.id))
}
function add(): void {
  const usedColors = new Set([...relativeActors, ...modelValue].map(actor => actor.color))
  let number = modelValue.length + 1
  while (modelValue.some(actor => actor.name === t('nativeProcesses.newActorNumber', { number }))) number++
  emit('update:modelValue', [...modelValue, { id: 'actor_' + crypto.randomUUID().replaceAll('-', ''),
    name: t('nativeProcesses.newActorNumber', { number }), kind: 'agent', agent_id: null, user_id: null,
    color: solaireColors.find(color => !usedColors.has(color)) ?? 'gray' }])
}
</script>

<style scoped>
.actor-list { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 320px), 1fr)); gap: 12px; }
.actor-fields, .actor-details { display: grid; gap: 8px; }
.actor-details { grid-template-columns: repeat(auto-fit, minmax(min(100%, 145px), 1fr)); }
.actor-dot { display: inline-block; flex: 0 0 auto; width: 11px; height: 11px; border-radius: 50%; }
</style>
