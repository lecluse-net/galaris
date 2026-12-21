<template>
  <section v-if="canRead" :aria-label="t('project.topic')" class="task-topics q-ml-sm text-caption">
    <div v-if="task && task.topics.length > 1" class="row no-wrap items-center q-gutter-x-xs scroll">
      <span v-for="topic in task.topics" :key="topic.id" class="col-auto">
        <TopicBadge :topic-id="topic.id" :title="topic.title" :trigger-label="topic.title" :disabled="busy"
          :activate="canLink ? () => unlinkHistorical(topic) : undefined" />
      </span>
    </div>
    <TopicBadge v-else :topic-id="current?.id ?? null" :title="current?.title"
      :trigger-label="current?.title || t('topic.unassignedBadge')" :disabled="busy || (!current && !canLink)"
      :activate="canLink ? openPicker : undefined" />
    <TopicPickerDialog v-if="canLink" v-model="picking" :topic-id="current?.id ?? null"
      :title="pickerTitle" :label="t('project.topic')" :busy="busy || opening" @select="selectTopic" />
  </section>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { showConfirmationDialog } from '@/core/util'
import { useQuasar } from 'quasar'
import { TopicBadge, TopicPickerDialog, topicService } from '@/app/topic'
import type { ProjectDetail } from '../service'
import type { TaskMutation } from '../detailTypes'

const { task, busy, mutate } = defineProps<{ task?: ProjectDetail; busy: boolean; mutate: TaskMutation }>()
const { t } = useI18n()
const access = usePrivilegeStore()
const draftTopic = defineModel<{ id: string; title: string }>()
const current = computed(() => task ? task.topics[0] : draftTopic.value)
const pickerTitle = computed(() => current.value ? t('project.topic') : t('project.detail.addTopic'))
const canRead = computed(() => access.hasAnyPrivilege([privileges.TOPIC_ACCESS, privileges.TOPIC_EDIT]))
const canLink = computed(() => canRead.value && (!task || task.can_write))
const picking = ref(false)
const opening = ref(false)
const { notify } = useQuasar()
let active = true
onBeforeUnmount(() => { active = false })

function unlinkHistorical(topic: ProjectDetail['topics'][number]) {
  const snapshot = task
  showConfirmationDialog({ message: t('project.detail.unlink', { name: topic.title }), cancel: true, color: 'negative' })
    .onOk(() => {
      if (active && task === snapshot && canLink.value && !busy) {
        void mutate('untopic', { topic_id: topic.id })
      }
    })
}

function openPicker() {
  if (!canLink.value || opening.value || busy) return
  picking.value = true
}

async function selectTopic(id: string | null) {
  const previous = current.value?.id ?? null
  if (!picking.value || !canLink.value || busy || opening.value || id === previous) return
  if (task) {
    picking.value = false
    await mutate(id ? 'topic' : 'untopic', { topic_id: id ?? previous })
    return
  }
  if (!id) {
    draftTopic.value = undefined
    picking.value = false
    return
  }
  opening.value = true
  try {
    const topic = await topicService.get(id)
    if (!active || !picking.value || !canLink.value) return
    draftTopic.value = { id, title: topic.title }
    picking.value = false
  } catch {
    if (active && picking.value) notify({ type: 'negative', message: t('topic.loadError') })
  } finally {
    opening.value = false
  }
}
</script>

<style scoped>
.task-topics { min-width: 0; }
.task-topics :deep(.topic-badge) { background: var(--solaire-iris-light) !important; }
.task-topics :deep(.topic-badge .q-icon) { color: inherit !important; }
</style>
