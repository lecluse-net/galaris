<template>
  <q-btn color="primary" :label="t('processes.closeWindow')" @click="emit('close')" />
</template>

<script setup lang="ts">
import { useI18n } from 'vue-i18n'

const { t } = useI18n()
const emit = defineEmits<{ close: [] }>()
</script>
