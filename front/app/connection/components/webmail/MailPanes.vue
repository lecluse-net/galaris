<template>
  <div v-if="$q.screen.lt.md" class="column q-gutter-y-sm">
    <slot name="folders" />
    <q-card flat bordered>
      <slot name="messages" />
      <slot name="reader" />
    </q-card>
  </div>
  <q-card v-else flat bordered class="mail-workspace" :class="{ expanded }">
    <q-resize-observer @resize="width = $event.width" />
    <q-splitter v-model="sidebar" class="full-height" :limits="folderLimits" emit-immediately>
      <template #before><slot name="folders" /></template>
      <template #separator>
        <LibrarySplitterHandle v-model="sidebar" :limits="folderLimits" :step="2" :label="t('webmail.resizeFolders')" />
      </template>
      <template #after>
        <q-splitter v-model="list" :limits="listLimits" emit-immediately>
          <template #before><slot name="messages" /></template>
          <template #separator>
            <LibrarySplitterHandle v-model="list" :limits="listLimits" :step="2" :label="t('webmail.resizeMessages')" />
          </template>
          <template #after><slot name="reader" /></template>
        </q-splitter>
      </template>
    </q-splitter>
  </q-card>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { LibrarySplitterHandle } from '@/core/util'

defineProps<{ expanded: boolean }>()
const { t } = useI18n()
const sidebar = defineModel<number>('sidebar', { required: true })
const list = defineModel<number>('list', { required: true })
const width = ref(1200)
function limits(available: number, before: number, after: number, max: number): [number, number] {
  const minimum = Math.ceil(100 * before / Math.max(available, before + after))
  const maximum = Math.min(max, Math.floor(100 * (1 - after / Math.max(available, 1))))
  return [minimum, Math.max(minimum, maximum)]
}
const folderLimits = computed(() => limits(width.value, 221, 432, 40))
const listLimits = computed(() => limits(width.value * (1 - sidebar.value / 100) - 1, 196, 228, 58))
</script>

<style scoped>
.mail-workspace { height: max(440px, calc(100dvh - 116px)); overflow: hidden; }
.mail-workspace :deep(.q-splitter__panel) { min-width: 0; min-height: 0; }
.mail-workspace :deep(.q-splitter__separator:hover) { background: var(--solaire-blue-accent); }
.expanded :deep(.q-splitter__before), .expanded :deep(.q-splitter__separator) { display: none; }
.expanded :deep(.q-splitter__after) { width: 100% !important; }
</style>
