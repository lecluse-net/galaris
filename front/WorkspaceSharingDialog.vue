<template>
  <q-dialog v-model="open" :maximized="$q.screen.lt.md">
    <q-card class="galaris-dialog-card workspace-sharing">
      <DialogHeader icon="share" :title="t('connection.personal.share', { name })" />
      <q-card-section class="galaris-dialog-body scroll">
        <slot />
        <ResourceSharingPanel :item-id="locator" :reader="read" :writer="save" editable />
      </q-card-section>
    </q-card>
  </q-dialog>
</template>

<script setup lang="ts">
import { useI18n } from 'vue-i18n'
import { DialogHeader } from '@/core/util'
import { ResourceSharingPanel, type SharingUpdate } from '@/app/share'
import { workspaceSharing, type ResourceKind } from '@/workspaceSharing'

const props = defineProps<{ connectionId: number; kind: ResourceKind; name: string; locator: string }>()
const open = defineModel<boolean>({ required: true })
const { t } = useI18n()
const read = (locator: string) => workspaceSharing.read(props.connectionId, props.kind, locator)
const emit = defineEmits<{ saved: [] }>()
async function save(locator: string, data: SharingUpdate) {
  const result = await workspaceSharing.save(props.connectionId, props.kind, locator, data)
  emit('saved')
  return result
}
</script>

<style scoped>
.workspace-sharing { width: 720px; max-width: 100vw; }
</style>
