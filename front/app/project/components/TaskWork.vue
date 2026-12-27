<template>
  <div class="q-pa-md">
    <ProjectWorkRows v-if="works.length" :works="works" compact
      @select="selectWork" @changed="emit('reload')" />
    <div v-else class="text-caption text-grey">{{ t('work.noWork') }}</div>
  </div>
  <ResourceDetailDialog v-if="selected" :target="{ kind: 'work', id: selected.id, title: selected.label }"
    @close="selected = null" @changed="emit('reload')" />
</template>

<script setup lang="ts">
import { computed, shallowRef } from 'vue'
import { useI18n } from 'vue-i18n'
import { ResourceDetailDialog } from '@/core/util'
import { ProjectWorkRows, type ProjectWork } from '@/core/util/composition/projectWork'
import type { ProjectDetail } from '../service'

const { task } = defineProps<{ task: ProjectDetail }>()
const emit = defineEmits<{ reload: [] }>()
const { t } = useI18n()
const works = computed(() => task.report.works)
const selected = shallowRef<ProjectWork | null>(null)

function selectWork(id: string) {
  selected.value = works.value.find(work => work.id === id) ?? null
}
</script>
