<template>
  <div class="attachment-input row items-center" :class="{ small }">
    <AttachmentUpload :layout="small ? 'vertical' : 'large'" :internal="canBrowse" :disabled="disabled" @pick="emit('pick')" @browse="open = true" />
    <q-input v-if="!canBrowse" v-model="value" class="col" outlined dense hide-bottom-space :disable="disabled"
      :placeholder="t('project.detail.pasteShort')" :aria-label="t('attachmentLink.pasteFile')"
      :loading="checking" :error="!!error" :error-message="error"
      @paste.stop.prevent="paste" @keydown.enter.stop.prevent="verify" />
  </div>
  <ResourcePicker v-if="canBrowse && open" v-model="open" :agent-id="agentId" :busy="disabled" :error="error" @select="select" @files="upload" />
</template>

<script setup lang="ts">
import { onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { AttachmentUpload } from '@/core/util'
import { attachmentFile, type AttachmentFile, attachmentUri, pendingResource, resolveAttachment, type AttachmentEntry } from '@/attachmentUri'
import type { PendingResource } from '@/app/file_share/interface'
import ResourcePicker from '@/resourcePicker.vue'

const { small, disabled, canBrowse, choose, agentId = null, chooseFiles, failure, fileOnly } = defineProps<{
  agentId?: number | null
  chooseFiles?: (entries: AttachmentFile[]) => Promise<boolean>
  fileOnly?: string
  failure?: string
  small: boolean
  disabled: boolean
  canBrowse: boolean
  choose?: (entries: PendingResource[]) => Promise<boolean>
}>()
const emit = defineEmits<{ pick: []; upload: [files: File[]] }>()
const { t } = useI18n()
const open = ref(false), checking = ref(false), error = ref(''), value = ref('')
let request: AbortController | undefined
onBeforeUnmount(() => request?.abort())
watch([value, open], () => { request?.abort(); checking.value = false; error.value = '' }, { flush: 'sync' })

function upload(files: File[]) {
  if (disabled) return
  const stamp = new Date().toISOString().replaceAll(':', '-')
  emit('upload', files.map((file, index) =>
    file.type === 'image/png' && (!file.name || file.name === 'image.png')
      ? new File([file], `capture-${stamp}-${index + 1}.png`, { type: file.type })
      : file))
  value.value = ''
  open.value = false
}

function paste(event: ClipboardEvent) {
  const data = event.clipboardData
  if (disabled || !data) return
  if (data.files.length) return upload(Array.from(data.files))
  value.value = data.getData('text/plain').trim()
  void verify()
}

async function verify() {
  if (disabled || checking.value) return
  const uri = attachmentUri(value.value)
  if (!uri) { error.value = t('attachmentLink.invalid'); return }
  const controller = new AbortController()
  request = controller
  checking.value = true
  const entry = await resolveAttachment(uri, agentId, controller.signal, true).catch(() => null)
  if (controller.signal.aborted) return
  checking.value = false
  if (!entry) error.value = t('attachmentLink.unavailable')
  else await select([entry], agentId)
}

async function select(entries: AttachmentEntry[], owner: number | null) {
  if (disabled) return
  let accepted = false
  if (chooseFiles) {
    const files = entries.map(entry => attachmentFile(entry, owner))
    if (!files.every(file => file !== null)) { error.value = fileOnly || t('attachmentLink.invalid'); return }
    accepted = await chooseFiles(files)
  } else if (choose) accepted = await choose(entries.map(entry => pendingResource(entry, owner)))
  if (accepted) {
    value.value = ''
    open.value = false
  } else error.value = failure || t('project.saveError')
}
</script>

<style scoped>
.attachment-input { width: 220px; margin-left: auto; min-width: 0; max-width: 100%; gap: 4px; flex-wrap: nowrap; }
.attachment-input:not(.small) .q-field { flex: 0 1 108px; width: 108px; min-width: 0; }
.attachment-input :deep(.q-field__control),
.attachment-input :deep(.q-field__marginal) { height: 32px; min-height: 32px; }
.attachment-input :deep(.q-field__native) { padding-block: 0; min-height: 0; }
.attachment-input.small { width: 100%; flex-wrap: wrap; justify-content: center; }
.attachment-input.small .q-field { flex: 0 0 100%; min-width: 0; }
</style>
