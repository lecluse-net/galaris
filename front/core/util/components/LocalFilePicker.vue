<template>
  <input ref="input" type="file" multiple hidden :disabled="disabled" @change="select" />
</template>

<script setup lang="ts">
import { useTemplateRef } from 'vue'

const { disabled = false } = defineProps<{ disabled?: boolean }>()
const emit = defineEmits<{ files: [files: File[]] }>()
const input = useTemplateRef('input')

function pick(accept = '') {
  if (!input.value || disabled) return
  input.value.accept = accept
  input.value.click()
}

function select() {
  if (!input.value) return
  const files = Array.from(input.value.files ?? [])
  input.value.value = ''
  if (!disabled && files.length) emit('files', files)
}

defineExpose({ pick })
</script>
