<template>
  <q-banner
    v-if="warning"
    dense rounded role="alert"
    class="q-mt-xs bg-solaire-orange-light text-body2"
    :class="$q.dark.isActive ? 'text-white' : 'text-dark'"
  >
    <template #avatar>
      <q-icon name="warning" color="solaire-orange" />
    </template>
    {{ t('llmCalls.contextWarning', {
      estimate: n(warning.estimated_input_tokens),
      capacity: n(warning.context_length),
    }) }}
  </q-banner>
</template>

<script setup lang="ts">
import { useI18n } from 'vue-i18n'
import type { LLMCall } from '../types'

defineProps<{ warning?: LLMCall['usage']['context_warning'] }>()
const { t, n } = useI18n()
</script>
