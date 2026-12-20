<template>
  <div class="topic-assignment-editor row items-center">
    <span v-if="label" class="text-caption q-mr-sm">{{ label }}</span>
    <TopicBadge :topic-id="topicId" :title="topicTitle(topicId)" :disabled="!editable || saving"
      :trigger-label="topicTitle(topicId) || t(topicId ? 'topic.unnamedBadge' : 'topic.unassignedBadge')"
      :activate="openPicker" />
    <TopicPickerDialog v-if="editable" v-model="picking" :topic-id="topicId" :busy="saving"
      :label="label" :allow-create="allowCreate" @select="save" />
  </div>
</template>

<script setup lang="ts">
import { ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { useTopicRefs } from '../composables/useTopicRefs'
import TopicBadge from './TopicBadge.vue'
import TopicPickerDialog from './TopicPickerDialog.vue'

const props = withDefaults(defineProps<{
  allowCreate?: boolean
  topicId: string | null
  label?: string
  editable?: boolean
  saving?: boolean
}>(), { allowCreate: true })
const emit = defineEmits<{ save: [topicId: string | null] }>()
const { t } = useI18n()
const { resolveTopicRefs, topicTitle } = useTopicRefs()
const picking = ref(false)
watch(() => props.topicId, id => {
  picking.value = false
  void resolveTopicRefs([id])
}, { immediate: true })
watch(() => props.editable, () => { picking.value = false })

function openPicker() {
  if (props.editable && !props.saving) picking.value = true
}

function save(id: string | null) {
  if (!props.editable || props.saving) return
  picking.value = false
  emit('save', id)
}
</script>

<style scoped>
.topic-assignment-editor {
  min-width: 0;
  padding: 6px 16px;
}
</style>
