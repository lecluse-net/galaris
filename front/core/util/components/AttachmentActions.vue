<template>
  <FileContextMenu :name="name" :uri="uri" :target="target" :open="open" :download="download"
    rename-class="hidden" :rename="rename" :extra-actions="actions">
    <template #trigger="{ toggle, open: expanded }">
      <q-btn flat round dense color="primary" icon="more_horiz" :aria-label="t('common.actions')"
        aria-haspopup="menu" :aria-expanded="expanded" @click="toggle">
        <q-tooltip>{{ t('common.actions') }}</q-tooltip>
      </q-btn>
    </template>
  </FileContextMenu>
  <q-btn v-if="download" flat round dense icon="download" :aria-label="t('documents.downloadAttachment', { name })" @click="download()">
    <q-tooltip>{{ t('documents.downloadAttachment', { name }) }}</q-tooltip>
  </q-btn>
  <q-btn v-if="remove" flat round dense icon="close" color="negative" :aria-label="t('documents.removeAttachment', { name })" @click="remove()">
    <q-tooltip>{{ t('documents.removeAttachment', { name }) }}</q-tooltip>
  </q-btn>
</template>
<script setup lang="ts">
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import FileContextMenu from './FileContextMenu.vue'
import type { ContextAction } from '../contextActions'

const { name, uri, target, open, download, rename, insert, remove } = defineProps<{
  name: string; uri?: string; target: string; open: () => unknown; download?: () => Promise<void>
  rename?: (name: string) => Promise<unknown>; insert?: () => void; remove?: () => void
}>()
const { t } = useI18n()
const actions = computed<ContextAction[]>(() => [
  ...(insert ? [{ key: 'insert', icon: 'post_add', label: t('richEditor.resources.insertAttachment'), run: insert }] : []),
  ...(remove ? [{ key: 'remove', icon: 'close', label: t('documents.removeAttachment', { name }), negative: true, separator: true, run: remove }] : []),
])
</script>
