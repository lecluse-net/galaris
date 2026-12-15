<template>
  <div class="attachment-upload" :class="[`attachment-upload--${layout}`, { 'attachment-upload--disabled': disabled }]" @click.stop="pick">
    <div class="attachment-controls">
      <q-btn flat round dense color="primary" icon="upload_file" :disable="disabled"
        :aria-label="externalLabel || t('documents.addAttachments')" @click.stop="pick">
        <q-tooltip>{{ externalHint || externalLabel || t('documents.addAttachments') }}</q-tooltip>
      </q-btn>
      <span class="attachment-caption text-weight-medium">{{ t('attachmentUpload') }}</span>
      <q-btn v-if="internal" flat round dense color="primary" icon="folder_shared" :disable="disabled"
        :aria-label="internalLabel || t('documents.internalAttachments.add')" @click.stop="emit('browse')">
        <q-tooltip>{{ internalLabel || t('documents.internalAttachments.add') }}</q-tooltip>
      </q-btn>
    </div>
  </div>
</template>

<script setup lang="ts">
import { useI18n } from 'vue-i18n'
const { layout = 'large', disabled = false, internal = true, externalLabel, externalHint, internalLabel } = defineProps<{
  layout?: 'large' | 'small' | 'vertical'
  disabled?: boolean
  internal?: boolean
  externalLabel?: string
  externalHint?: string
  internalLabel?: string
}>()
const emit = defineEmits<{ pick: []; browse: [] }>()
const { t } = useI18n()
function pick() { if (!disabled) emit('pick') }
</script>

<style scoped>
.attachment-upload {
  max-width: 100%;
  min-width: 0;
  padding: 4px;
  border: 1px dashed color-mix(in srgb, currentColor 24%, transparent);
  border-radius: 5px;
  color: var(--chat-text-secondary, var(--solaire-gray-accent));
  background: var(--chat-surface-soft, var(--solaire-gray-light));
  cursor: pointer;
}
.body--dark .attachment-upload { background: var(--chat-surface-soft, var(--solaire-gray-dark)); }
.attachment-upload:is(:hover, :focus-within) { border-color: var(--q-primary); }
.attachment-upload--disabled { cursor: default; }
.attachment-controls { position: relative; display: flex; align-items: center; justify-content: space-between; gap: 2px; }
.attachment-caption { position: absolute; left: 50%; transform: translateX(-50%); white-space: nowrap; }
.attachment-upload--large { container: upload / inline-size; width: 220px; margin-left: auto; }
.attachment-upload--small { width: max-content; }
.attachment-upload--small .attachment-caption { position: static; transform: none; display: var(--attachment-caption-display, block); }
.attachment-upload--vertical { width: 44px; }
.attachment-upload--vertical .attachment-controls { flex-direction: column; }
.attachment-upload--vertical .attachment-caption { display: none; }
@media (max-width: 1023.98px) {
  .attachment-upload--small .attachment-caption { display: none; }
}
@container attachment-space (width < 480px) {
  .attachment-upload--small .attachment-caption { display: none; }
}
@container upload (width < 168px) {
  .attachment-upload--large .attachment-caption { display: none; }
}
@container upload (width < 70px) {
  .attachment-upload--large .attachment-controls { flex-direction: column; }
}
</style>
