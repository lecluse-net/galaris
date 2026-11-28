<template>
  <q-banner rounded class="q-mt-md" role="status">
    <div class="text-weight-medium">{{ t(`nativeProcesses.simulation.difference.${difference.kind}`) }}</div>
    <div class="row q-col-gutter-md">
      <div v-for="side in sides" :key="side" class="col-12 col-md">
        <div class="text-weight-medium q-mt-sm">{{ t(`nativeProcesses.simulation.${side}`) }}</div>
        <template v-if="difference[side]">
          <div>{{ difference[side]?.title }}</div>
          <div v-if="difference[side]?.route?.title">{{ t('nativeProcesses.simulation.nextStep', { title: difference[side]?.route?.title }) }}</div>
          <div v-for="(test, index) in difference[side]?.route?.tests" :key="index" class="q-mt-xs">
            <code>{{ test.condition }}</code> · {{ t(test.matched ? 'nativeProcesses.inputs.true' : 'nativeProcesses.inputs.false') }}
            <pre v-if="Object.keys(test.values).length">{{ JSON.stringify(test.values, null, 2) }}</pre>
          </div>
          <pre v-if="difference[side]?.values">{{ JSON.stringify(difference[side]?.values, null, 2) }}</pre>
        </template>
        <div v-else>{{ t('nativeProcesses.simulation.noStep') }}</div>
      </div>
    </div>
  </q-banner>
</template>

<script setup lang="ts">
import { useI18n } from 'vue-i18n'
import type { ProcessSimulation } from '../services/nativeProcessService'

defineProps<{ difference: NonNullable<ProcessSimulation['difference']> }>()
const { t } = useI18n()
const sides = ['saved', 'draft'] as const
</script>

<style scoped>
pre, code { white-space: pre-wrap; overflow-wrap: anywhere; }
pre { margin: 4px 0; }
</style>
