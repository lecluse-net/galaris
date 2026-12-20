<template>
  <ActionContextMenu class="mail-actions" target=".mail-action-row" :actions="actions" :label="label">
    <template #trigger="{ toggle, open }">
      <q-btn flat dense round size="sm" color="primary" icon="more_horiz" :aria-label="label"
        aria-haspopup="menu" :aria-expanded="open" @click="toggle">
        <q-tooltip>{{ label }}</q-tooltip>
      </q-btn>
    </template>
  </ActionContextMenu>
</template>
<script setup lang="ts">
import { ActionContextMenu, type ContextAction } from '@/core/util'
defineProps<{ label: string; actions: ContextAction[] }>()
</script>

<style scoped>
@media (hover: hover) and (min-width: 1024px) {
  .mail-action-row.q-item:not(:hover, :focus-visible, :has(:focus-visible)) .mail-actions:not(.action-context-menu--open) {
    opacity: 0;
    pointer-events: none;
  }
}
</style>
