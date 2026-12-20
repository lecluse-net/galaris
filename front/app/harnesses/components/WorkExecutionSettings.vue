<template>
  <div>
    <SettingsBlock :title="t('harnesses.preferences.executionLimits')"
      :description="t('harnesses.preferences.executionLimitsHint')" icon="speed">
      <SettingsFields :fields="executionLimitFields" :columns="2" />
    </SettingsBlock>
    <q-spinner v-if="loading" color="primary" />
    <q-banner v-else-if="failed" role="alert">
      {{ t('harnesses.policy.error') }}
      <template #action><q-btn outline color="primary"  :label="t('common.retry')" @click="load" /></template>
    </q-banner>
    <HarnessPipelineSettings v-else :configurations="configurations" />
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { SettingsBlock, SettingsFields } from '@/core/params'
import { useHarnessProjection } from './useHarnessProjection'
import { executionLimitFields } from '../runtimeSettings'
import HarnessPipelineSettings from './HarnessPipelineSettings.vue'

const { t } = useI18n()
const { catalogue, loading, failed, load } = useHarnessProjection('pipeline')
const configurations = computed(() => catalogue.pipelineOptions)
</script>
