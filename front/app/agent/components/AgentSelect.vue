<template>
  <AgentTeamSelect
    :model-value="selectedOption?.value ?? null"
    :options="allowedOptions"
    :agents="authorized"
    :scope="scope"
    :label="label"
    :stack-label="Boolean(label)"
    emit-value
    map-options
    hide-bottom-space
    v-bind="$attrs"
    :loading="loading || Boolean($attrs.loading)"
    :error="failed || Boolean($attrs.error)"
    :error-message="failed ? failureDetail : typeof $attrs['error-message'] === 'string' ? $attrs['error-message'] : undefined"
    @update:model-value="select"
    @popup-show="open"
    @popup-hide="close"
    :aria-label="typeof $attrs['aria-label'] === 'string' ? $attrs['aria-label'] : label"
  >
    <template #no-option="scope">
      <q-item>
        <q-item-section>
          <q-btn outline color="primary" v-if="failed"  :label="t('common.retry')" @click="refresh" />
          <span v-else>{{ t(scope.search ? 'agent.noSearchResults' : 'agent.noAgent') }}</span>
        </q-item-section>
      </q-item>
    </template>
    <template v-if="$slots.prepend" #prepend>
      <slot name="prepend" />
    </template>

    <template #selected>
      <div v-if="selectedOption" class="row items-center no-wrap q-gutter-sm">
        <slot v-if="selectedOption.value !== null" name="avatar" :option="selectedOption" size="28px">
          <AgentAvatar
            :agent-id="selectedOption.value"
            :name="selectedOption.label"
            :has-avatar="selectedOption.hasAvatar"
            size="28px"
          />
        </slot>
        <span class="ellipsis">{{ selectedOption.label }}</span>
      </div>
      <span v-else class="text-grey-7">{{ t('agent.selectPlaceholder') }}</span>
    </template>

    <template #option="scope">
      <q-item v-bind="scope.itemProps" :aria-label="scope.opt.label">
        <q-item-section v-if="scope.opt.value !== null" avatar>
          <slot name="avatar" :option="scope.opt" size="32px">
            <AgentAvatar
              :agent-id="scope.opt.value"
              :name="scope.opt.label"
              :has-avatar="scope.opt.hasAvatar"
              size="32px"
            />
          </slot>
        </q-item-section>
        <q-item-section>
          <q-item-label>{{ scope.opt.label }}</q-item-label>
          <q-item-label v-if="scope.opt.caption" caption>
            {{ scope.opt.caption }}
          </q-item-label>
        </q-item-section>
      </q-item>
    </template>
  </AgentTeamSelect>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { isAxiosError } from 'axios'
import AgentAvatar from './AgentAvatar.vue'
import AgentTeamSelect from './AgentTeamSelect.vue'
import { useAgentSelectionReader } from '../composables/useAgentChoices'
import { apiErrorDetail, isCancelledRequest } from '@/core/api'
import { onReadSessionChanged } from '@/core/util/facade'
import type { AgentSelectionScope } from '../services/agentSelectionService'

defineOptions({ inheritAttrs: false })

interface AgentSelectOption {
  label: string
  value: number | null
  caption?: string
  disable?: boolean
  hasAvatar?: boolean
}

const { options, allLabel, label, scope = 'management', useRemembered = true } = defineProps<{
  options?: readonly AgentSelectOption[]
  allLabel?: string
  label?: string
  loadAgents?: boolean
  useRemembered?: boolean
  scope?: AgentSelectionScope
}>()
const model = defineModel<number | null>({ required: true })
const popupOpen = ref(false)
const { store: agentStore, active } = useAgentSelectionReader(() =>
  popupOpen.value || model.value !== null ? scope : undefined,
)
const authorized = computed(() => agentStore.selections[scope] ?? [])
const loading = ref(false)
const failed = ref(false)
const failureDetail = ref('')
let request = 0
let signedOut = false
let defaultPending = useRemembered && model.value === null
const { t } = useI18n()
const positions = computed(() => new Map(authorized.value.map((agent, index) => [agent.id, index])))
const allowedOptions = computed(() => {
  if (options === undefined) {
    const choices: AgentSelectOption[] = authorized.value.map(agent => ({
      value: agent.id, label: agent.label, hasAvatar: agent.has_avatar,
    }))
    return allLabel ? [{ label: allLabel, value: null }, ...choices] : choices
  }
  const choices: AgentSelectOption[] = []
  for (const option of options) {
    if (option.value === null) {
      choices.push(option)
      continue
    }
    const position = positions.value.get(option.value)
    if (position === undefined) continue
    const hasAvatar = authorized.value[position]?.has_avatar
    choices.push(option.hasAvatar === undefined && hasAvatar !== undefined ? { ...option, hasAvatar } : option)
  }
  return choices.sort((left, right) => {
    if (left.value === null) return right.value === null ? 0 : -1
    if (right.value === null) return 1
    return (positions.value.get(left.value) ?? 0) - (positions.value.get(right.value) ?? 0)
  })
})
const selectedOption = computed(
  () => allowedOptions.value.find(option => option.value === model.value) ?? null,
)

function select(value: number | null): void {
  if (value === null || allowedOptions.value.some(option => option.value === value && !option.disable)) {
    defaultPending = false
    agentStore.remember(value)
    model.value = value
  }
}

function applyDefault(): void {
  if (model.value !== null) {
    defaultPending = false
    return
  }
  if (!defaultPending || agentStore.selectedAgentId === null) return
  const preferred = allowedOptions.value.find(option => (
    option.value === agentStore.selectedAgentId && !option.disable
  ))
  if (preferred) {
    defaultPending = false
    model.value = preferred.value
  }
}

async function refresh(): Promise<void> {
  if (!active.value || signedOut) return
  const current = ++request
  loading.value = true
  failed.value = false
  try {
    await agentStore.loadSelection(scope)
    if (current !== request || !agentStore.selections[scope]) return
    if (model.value !== null && !positions.value.has(model.value)) model.value = null
    applyDefault()
  } catch (error) {
    if (current !== request || isCancelledRequest(error)) return
    failed.value = true
    failureDetail.value = [t('agent.selectionLoadError'), apiErrorDetail(error)].filter(Boolean).join(' ')
    // A transport failure does not revoke the user's choice. Keep it for recovery;
    // the empty authorized list still prevents choosing an unverified agent.
    if (isAxiosError(error) && [401, 403].includes(error.response?.status ?? 0)) model.value = null
  } finally {
    if (current === request) {
      loading.value = false
    }
  }
}

function cancelRefresh(): void {
  request += 1
  loading.value = false
}

function invalidate(): void {
  cancelRefresh()
  failed.value = false
  if (popupOpen.value || model.value !== null || (defaultPending && agentStore.selectedAgentId !== null)) void refresh()
}
function open(): void {
  popupOpen.value = true
  void refresh()
}
function close(): void {
  popupOpen.value = false
  cancelRefresh()
}
watch([() => scope, active], invalidate, { immediate: true })
watch(model, value => {
  applyDefault()
  if (value !== null && !positions.value.has(value) && !loading.value) void refresh()
})
watch(allowedOptions, applyDefault)
watch(() => agentStore.selections[scope], (agents, previous) => {
  if (agents && model.value !== null && !positions.value.has(model.value)) model.value = null
  if (!agents && previous && !agentStore.selectionErrors[scope] && (popupOpen.value || model.value !== null)) void refresh()
})
watch(() => agentStore.selectionErrors[scope], error => {
  if (!error) { failed.value = false; return }
  failed.value = true
  failureDetail.value = [t('agent.selectionLoadError'), apiErrorDetail(error)].filter(Boolean).join(' ')
  if (isAxiosError(error) && [401, 403].includes(error.response?.status ?? 0)) model.value = null
})
const unsubscribeSession = onReadSessionChanged(authenticated => {
  signedOut = !authenticated
  invalidate()
})
onBeforeUnmount(() => {
  cancelRefresh()
  unsubscribeSession()
})
</script>
