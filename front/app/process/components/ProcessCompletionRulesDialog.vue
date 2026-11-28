<template>
  <q-dialog v-model="open" :aria-labelledby="heading">
    <q-card class="galaris-dialog-card completion-rules-card">
      <DialogHeader :title-id="heading" :title="t(prefix + 'edit')" />
      <q-form class="galaris-dialog-form" @submit="apply">
        <q-card-section class="galaris-dialog-body completion-rules-body process-dialog-fields">
          <div v-for="(rule, index) in rules" :key="rule.key" role="group"
            :aria-label="t(prefix + 'rule', { number: index + 1 })" class="process-dialog-fields">
            <q-separator v-if="index > 0" />
            <div class="row items-center justify-between">
              <div class="text-subtitle2">{{ t(prefix + 'rule', { number: index + 1 }) }}</div>
              <q-btn flat round dense icon="delete" color="negative" :aria-label="t(prefix + 'remove', { number: index + 1 })"
                @click="rules.splice(index, 1)" />
            </div>
            <q-input v-model="rule.expression" outlined autogrow type="textarea" :label="t(prefix + 'condition')" />
            <q-select v-if="!rule.original" v-model="rule.family" :options="families" outlined emit-value map-options
              :label="t(prefix + 'family')" />
            <q-input v-if="rule.original?.message" :model-value="rule.original.message.name || rule.original.message.reference.id" outlined readonly
              :label="t(prefix + 'message')" />
            <q-input v-else-if="rule.original?.error" :model-value="rule.original.error.name || rule.original.error.code" outlined readonly
              :label="t(prefix + 'error')" />
            <q-input v-else-if="rule.original?.escalation" :model-value="rule.original.escalation.name || rule.original.escalation.code" outlined readonly
              :label="t(prefix + 'escalation')" />
            <q-input v-else-if="rule.family === 'escalation'" v-model="rule.escalationCode" outlined :label="t('nativeProcesses.escalationCode')" />
            <q-input v-else-if="rule.original?.data" :model-value="rule.signal?.name || rule.signal?.reference.id" outlined readonly
              :label="t('nativeProcesses.multiInstance.emittedSignal')" />
            <template v-else>
              <q-select :model-value="rule.signal && signalChoiceKey(rule.signal.reference)" :options="options" outlined emit-value map-options
                :label="t('nativeProcesses.multiInstance.emittedSignal')" @update:model-value="rule.signal = signals.get($event)" />
              <div v-if="rule.newSignalName === undefined">
                <q-btn outline color="primary" icon="add" :label="t('nativeProcesses.createSignal')" @click="rule.newSignalName = ''" />
              </div>
              <template v-else>
                <q-input v-model="rule.newSignalName" outlined autofocus :label="t('nativeProcesses.signalName')"
                  @keydown.enter.prevent="createSignal(rule)" />
                <div class="process-dialog-actions-row">
                  <q-btn color="primary" :disable="!rule.newSignalName.trim()" :label="t('nativeProcesses.createSignal')" @click="createSignal(rule)" />
                  <q-btn outline color="primary" :label="t('common.cancel')" @click="rule.newSignalName = undefined" />
                </div>
              </template>
            </template>
          </div>
          <q-btn outline color="primary" icon="add" :label="t(prefix + 'add')" @click="addRule" />
        </q-card-section>
        <q-card-actions align="right" class="galaris-dialog-actions">
          <ProcessDialogClose @close="open = false" />
          <q-btn type="submit" color="primary" :disable="!valid" :label="t(prefix + 'apply')" />
        </q-card-actions>
      </q-form>
    </q-card>
  </q-dialog>
</template>

<script setup lang="ts">
import '../processDialogFields.css'
import { computed, ref, useId } from 'vue'
import { useI18n } from 'vue-i18n'
import { DialogHeader } from '@/core/util'
import ProcessDialogClose from './ProcessDialogClose.vue'
import { signalChoiceKey, signalChoices } from '../graphEditing'
import type { BpmnComplexCompletion, BpmnCompletionRule, BpmnEscalationDefinition, BpmnSignalDefinition } from '../services/nativeProcessService'

const bpmnNamespace = 'http://www.omg.org/spec/BPMN/20100524/MODEL'

interface RuleDraft {
  key: string
  expression: string
  family: 'signal' | 'escalation'
  escalationCode?: string
  original?: BpmnCompletionRule
  signal?: BpmnSignalDefinition
  newSignalName?: string
}

const props = defineProps<{
  notification?: BpmnComplexCompletion
  declarations: ReadonlyMap<string, BpmnSignalDefinition>
  escalations: readonly BpmnEscalationDefinition[]
  namespace: string
}>()
const emit = defineEmits<{ apply: [notification: BpmnComplexCompletion] }>()
const open = defineModel<boolean>({ required: true })
const { t } = useI18n()
const heading = useId()
const prefix = 'nativeProcesses.multiInstance.complexRules.'
const rules = ref<RuleDraft[]>(props.notification?.rules.map(original => ({
  key: crypto.randomUUID(), original, expression: original.condition.expression, signal: original.signal,
  family: original.escalation ? 'escalation' : 'signal',
})) ?? [])
const families = computed(() => [
  { value: 'signal', label: t(prefix + 'signalType') }, { value: 'escalation', label: t(prefix + 'escalationType') },
])
const created = ref<BpmnSignalDefinition[]>([])
const signals = computed(() => new Map([
  ...props.declarations,
  ...created.value.map(signal => [signalChoiceKey(signal.reference), signal] as const),
]))
const options = computed(() => signalChoices([...signals.value.values()]))
const valid = computed(() => rules.value.every(rule => rule.expression.trim()
  && (rule.original?.message || rule.original?.error || rule.original?.escalation
    || (rule.family === 'escalation' ? rule.escalationCode?.trim() : rule.signal && rule.newSignalName === undefined))))

function addRule(): void {
  rules.value.push({ key: crypto.randomUUID(), expression: '', family: 'signal' })
}
function createSignal(rule: RuleDraft): void {
  const name = rule.newSignalName?.trim()
  if (!name) return
  const signal = { reference: { namespace: props.namespace, id: 'Signal_' + crypto.randomUUID() }, name }
  created.value.push(signal)
  rule.signal = signal
  rule.newSignalName = undefined
}
function apply(): void {
  if (!valid.value) return
  const escalations = new Map(props.escalations.map(definition => [definition.code, definition]))
  const values = rules.value.map(({ original, key, expression, signal, family, escalationCode }): BpmnCompletionRule => {
    const condition = { ...original?.condition, expression: expression.trim() }
    if (/\bbpmn:/.test(expression) && !condition.namespaces?.bpmn)
      condition.namespaces = { ...condition.namespaces, bpmn: bpmnNamespace }
    if (!original) {
      const id = 'CompletionRule_' + key
      if (family === 'escalation') {
        const code = escalationCode!.trim()
        const escalation = escalations.get(code) ?? { code, name: null,
          reference: { namespace: props.namespace, id: 'Escalation_' + key } }
        escalations.set(code, escalation)
        return { id, condition, escalation }
      }
      return { id, condition, signal: signal! }
    }
    if (original.message || original.error || original.escalation) return { ...original, condition }
    const sameSignal = signalChoiceKey(original.signal.reference) === signalChoiceKey(signal!.reference)
    return { ...original, condition, signal: signal!, definition_ref: sameSignal ? original.definition_ref : undefined }
  })
  emit('apply', { ...props.notification, behavior: 'Complex', rules: values })
  open.value = false
}
</script>

<style scoped>
.completion-rules-card { width: min(37rem, 100%); }
.completion-rules-body { max-height: 60vh; }
</style>
