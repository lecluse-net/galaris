import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { hasStoreCatalogueRead, storeCatalogueReadState } from '@/core/util/facade'
import { reasoningEffortColor } from './presentation'
import { useLlmCatalogues } from './stores/catalogues'
import { useLLMProviderStore } from './stores/llmProviderStore'
import type { LLMCall } from './types'

/** Both call layouts resolve live model metadata and localized labels identically. */
export function useCallPresentation(call: () => LLMCall) {
  const store = useLLMProviderStore()
  const { t, te } = useI18n()
  const access = usePrivilegeStore()
  useLlmCatalogues(
    () => access.hasAnyPrivilege([
      privileges.LLM_MODEL_ACCESS, privileges.LLM_MODEL_EDIT,
      privileges.LLM_PROFILE_ACCESS, privileges.LLM_PROFILE_EDIT,
      privileges.LLM_CALL_ACCESS, privileges.LLM_CALL_CONTROL,
    ]),
    [[store, 'llms']],
    () => {
      const read = storeCatalogueReadState(store, 'llms')
      if (!read.pending && (!hasStoreCatalogueRead(store, 'llms') || read.error)) {
        void store.fetchLLMs().catch(() => undefined)
      }
    },
  )
  const llm = computed(() => store.llms.find(item => item.id === call().llm_id))
  return {
    modelLabel: computed(() => llm.value?.label || call().effective_model || call().requested_model),
    providerName: computed(() => llm.value?.provider_name || call().provider_name),
    reasoningEffortLabel: computed(() => {
      const effort = call().reasoning_effort
      return effort ? t(`llm.reasoningEfforts.${effort}`) : null
    }),
    reasoningEffortBadgeColor: computed(() => {
      const effort = call().reasoning_effort
      return effort ? reasoningEffortColor(effort) : 'solaire-gray'
    }),
    callPurposeLabel: computed(() => {
      const value = call(), key = value.purpose ? `llmCalls.purposes.${value.purpose}` : ''
      return key ? te(key) ? t(key) : value.purpose : t(`llmCalls.callTypes.${value.call_type}`)
    }),
  }
}
