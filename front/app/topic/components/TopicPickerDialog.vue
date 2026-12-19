<template>
  <q-dialog v-model="open" :aria-label="heading">
    <q-card class="galaris-dialog-card" style="width: 440px; max-width: 94vw">
      <DialogHeader :title="heading" icon="folder">
        <template #actions><slot name="actions" /></template>
      </DialogHeader>
      <q-card-section class="galaris-dialog-body q-pa-md">
        <TopicSelect :model-value="topicId" outlined dense autofocus :clearable="clearable"
          :allow-create="allowCreate" :disable="busy" :label="label || t('topic.assignment')"
          @update:model-value="selectTopic" />
        <slot />
      </q-card-section>
    </q-card>
  </q-dialog>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { DialogHeader } from '@/core/util'
import TopicSelect from './TopicSelect.vue'

const open = defineModel<boolean>({ required: true })
const props = withDefaults(defineProps<{
  topicId: string | null
  title?: string
  label?: string
  clearable?: boolean
  allowCreate?: boolean
  busy?: boolean
}>(), { clearable: true })
const emit = defineEmits<{ select: [id: string | null] }>()
const { t } = useI18n()
const heading = computed(() => props.title || t('topic.assignmentAudit.changeTopic'))

function selectTopic(id: string | null) {
  if (open.value && !props.busy && id !== props.topicId && (id || props.clearable)) emit('select', id)
}
</script>
