<template>
  <q-card flat bordered>
    <q-card-section class="row items-center">
      <div class="col text-subtitle1 text-weight-medium">{{ label(original ? 'edit' : 'add') }}</div>
      <q-btn flat round dense icon="close" :aria-label="label('close')" :disable="busy" @click="emit('close')" />
    </q-card-section>
    <q-separator />
    <q-card-section class="q-gutter-y-md" :inert="busy">
      <div class="text-weight-medium">{{ type.event }}</div>
      <q-input v-model.trim="rule.key" dense outlined maxlength="80" :readonly="!!original"
        :label="label('key')" :hint="label('keyHint')" :error="!!rule.key && invalidKey" :error-message="label('keyError')" />
      <q-select v-model="rule.source" outlined dense emit-value map-options :label="label('source')"
        :options="sources" />
      <q-select :model-value="rule.level" outlined dense emit-value map-options :label="label('level')"
        :options="levels" @update:model-value="chooseLevel" />
      <div v-if="rule.level === 'immediate'" class="text-caption">{{ label('directHint') }}</div>
      <q-input v-if="connection" v-model="filter" type="number" outlined dense min="1" step="1"
        :label="label(required ? 'connection' : 'optional')" />
      <fieldset class="q-pa-none">
        <legend class="text-weight-medium">{{ label('actions') }}</legend>
        <div v-for="action in actions" :key="action">
          <q-checkbox v-model="rule.actions" :val="action" :label="label('action.' + action)" />
          <div class="text-caption q-ml-md">{{ label('identity.' + action) }}</div>
        </div>
      </fieldset>
      <q-toggle v-model="rule.observe_only" :label="label('observe')" />
      <q-toggle v-model="rule.enabled" :label="label('enabled')" />
      <q-separator />
      <div class="text-weight-medium">{{ label('preview') }}</div>
      <div class="text-caption">{{ label('previewHint') }}</div>
      <q-select v-if="!rule.source && type.sources.length > 1" v-model="sampleSource" outlined dense
        :label="label('sampleSource')" :options="type.sources" />
      <q-input v-if="connection" v-model="sampleAccount" type="number" outlined dense min="1" step="1"
        :label="label('sampleAccount')" :placeholder="filter ? String(filter) : undefined" />
      <q-toggle v-if="type.conditions?.length" v-model="pdf" :label="label('pdf')" />
      <q-toggle v-if="type.conditions?.length || rule.actions.includes('revalidate_files')" v-model="agent" :label="label('agent')" />
      <div aria-live="polite">
        <template v-if="preview">
          <div v-if="!preview.length">{{ label('noMatch') }}</div>
          <div v-for="branch in preview" :key="branch.rule + '/' + branch.action" class="q-py-xs">
            <q-icon name="subdirectory_arrow_right" color="primary" />
            {{ branch.rule }} · {{ label('action.' + branch.action) }} · {{ label('priority.' + branch.level) }}
            <StatusBadge v-if="branch.observe_only" tone="neutral" :label="label('observe')" />
          </div>
        </template>
        <div v-if="failed" role="alert" class="text-negative">{{ label('failure') }}</div>
      </div>
      <div class="row q-gutter-sm justify-end">
        <q-btn color="secondary" :label="label('simulate')" :loading="checking" :disable="busy || !valid || !sampleValid" @click="simulate" />
        <q-btn color="primary" :label="label('publish')" :loading="busy" :disable="!valid || checking" @click="emit('publish', draft)" />
      </div>
    </q-card-section>
  </q-card>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { StatusBadge } from '@/core/util'
import { eventService, type Branch, type EventType, type Level, type Registry, type Rule } from '../services/eventService'

const { type, registry, original, busy } = defineProps<{
  type: EventType; registry: Registry; original?: Rule; busy: boolean
}>()
const emit = defineEmits<{ close: []; publish: [draft: Registry]; denied: [] }>()
const { t } = useI18n()
const label = (name: string) => t('dream.events.' + name)
const rule = ref<Rule>(original
  ? { ...original, actions: [...original.actions], observe_only: !!original.observe_only }
  : { key: '', event: type.event, level: type.options[0]!.level, enabled: true, observe_only: true,
      source: type.sources[0]!, actions: [] })
const sources = computed(() => [
  { label: label('allSources'), value: null },
  ...type.sources.map(value => ({ value, label: value })),
])
const levels = computed(() => type.options.map(({ level }) => ({ value: level, label: label('priority.' + level) })))
const actions = computed(() => type.options.find(o => o.level === rule.value.level)?.actions ?? [])
function chooseLevel(level: Level) {
  rule.value.level = level
  rule.value.actions = rule.value.actions.filter(action => actions.value.includes(action))
}
const required = !!type.required_filters?.includes('connection_id')
const connection = required || type.optional_filters?.includes('connection_id')
const filter = ref(String(original?.connection_id ?? ''))
const sampleSource = ref(type.sources[0]!)
const sampleAccount = ref('')
const pdf = ref(true)
const agent = ref(false)
const checking = ref(false)
const failed = ref(false)
const preview = ref<Branch[] | null>(null)
const invalidKey = computed(() => !/^[a-zA-Z0-9._-]{1,80}$/.test(rule.value.key)
  || registry.rules.some(r => r.key === rule.value.key && r.key !== original?.key))
const positiveId = (id: string) => /^[1-9]\d*$/.test(id) && Number(id) <= 2147483647
const valid = computed(() => !invalidKey.value && rule.value.actions.length > 0
  && (!required && !filter.value || positiveId(filter.value)))
const sampleValid = computed(() => !connection || positiveId(sampleAccount.value || filter.value))
const draft = computed<Registry>(() => {
  const next = { ...rule.value, actions: [...rule.value.actions] }
  if (filter.value) next.connection_id = Number(filter.value)
  else delete next.connection_id
  return {
    revision: registry.revision,
    rules: original ? registry.rules.map(r => r.key === original.key ? next : r) : [...registry.rules, next],
  }
})
const sample = computed(() => ({
  draft: draft.value, event: type.event, source: rule.value.source ?? sampleSource.value,
  recipient_kind: agent.value ? 'agent' as const : 'user' as const,
  ...(type.conditions?.length && pdf.value ? { media_type: 'application/pdf' } : {}),
  ...(connection ? { connection_id: Number(sampleAccount.value || filter.value) } : {}),
}))
watch(sample, () => { preview.value = null; failed.value = false })
async function simulate() {
  const input = sample.value
  checking.value = true
  try {
    const result = await eventService.simulate(input)
    if (sample.value === input) preview.value = result
  } catch (error) {
    if (eventService.denied(error)) emit('denied')
    else if (sample.value === input) failed.value = true
  } finally { checking.value = false }
}
</script>

<style scoped>
fieldset { border: 0; min-width: 0; }
</style>
