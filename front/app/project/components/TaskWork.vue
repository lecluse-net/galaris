<template>
  <div class="q-pa-md q-gutter-y-md">
    <dl class="row q-gutter-md">
      <div><dt>{{ t('project.detail.minutes') }}</dt><dd>{{ task.minutes }}</dd></div>
      <div><dt>{{ t('project.detail.agentTime') }}</dt><dd>{{ report.duration_seconds == null ? t('project.detail.unknown') : t('project.detail.seconds', { seconds: report.duration_seconds }) }}</dd></div>
      <div><dt>{{ t('project.detail.cost') }}</dt><dd>{{ report.inference_cost ?? t('project.detail.unknown') }}</dd></div>
    </dl>
    <p v-if="report.estimated">{{ t('project.detail.estimate') }}</p>
    <p v-if="report.missing_evidence">{{ t('project.detail.partial') }}</p>
    <q-list separator>
      <q-item v-for="work in report.works" :key="work.id" clickable @click="selected = work">
        <q-item-section>{{ work.label }}</q-item-section>
        <q-item-section side>{{ t('work.status.' + work.status) }}</q-item-section>
      </q-item>
    </q-list>
  </div>
  <ResourceDetailDialog v-if="selected" :target="{ kind: 'work', id: selected.id, title: selected.label }"
    @close="selected = null" @changed="emit('reload')" />
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { ResourceDetailDialog } from '@/core/util'
import type { ProjectDetail } from '../service'

const { task } = defineProps<{ task: ProjectDetail }>()
const emit = defineEmits<{ reload: [] }>()
const { t } = useI18n()
const report = computed(() => task.report)
const selected = ref<{ id: string; label: string } | null>(null)
</script>

<style scoped>
dd { margin: 0; font-weight: 600; }
</style>
