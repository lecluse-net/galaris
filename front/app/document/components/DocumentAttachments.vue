<template>
  <ResourceAttachments ref="list" :resource-id="documentId" :agent-id="agentId" :attachments="files"
    :editable="editable" :compact="editable" :loading="loading" :content="content" :allow-insertion="allowInsertion"
    :preview-only="previewOnly" :show-heading="showHeading" :resource-source="source"
    :drag-html="resourceSource ? undefined : attachmentHtml"
    :heading="t(resourceSource ? 'document.fileLocations' : 'documents.attachments')"
    :empty-label="t(resourceSource ? 'document.noFileLocations' : 'documents.noAttachments')"
    @insert="emit('insert', $event)" @added="emit('added', $event)" @removed="emit('removed', $event)" @renamed="emit('renamed', $event)">
    <template #upload="{ pick, uploading }">
      <AttachmentUpload :internal="allowInsertion" :disabled="uploading" @pick="pick" @browse="emit('browse')" />
    </template>
  </ResourceAttachments>
</template>

<script setup lang="ts">
import { computed, useTemplateRef } from 'vue'
import { useI18n } from 'vue-i18n'
import { AttachmentUpload, ResourceAttachments, documentResourceHtml, type AttachmentSource } from '@/core/util'
import { documentService } from '../services/documentService'
import type { DocumentAttachment } from '../types'

const props = withDefaults(defineProps<{
  documentId: string
  agentId: number | null
  attachments: (DocumentAttachment & { uri?: string })[]
  editable?: boolean
  loading?: boolean
  content?: string
  contentMediaType?: string
  allowInsertion?: boolean
  previewOnly?: boolean
  showHeading?: boolean
  resourceSource?: AttachmentSource<DocumentAttachment>
}>(), { editable: false, loading: false, content: '', contentMediaType: 'text/html', allowInsertion: false, previewOnly: false, showHeading: true })
const emit = defineEmits<{
  browse: []
  insert: [attachment: DocumentAttachment]
  added: [attachment: DocumentAttachment]
  removed: [attachmentId: string]
  renamed: [attachment: DocumentAttachment]
}>()
const { t } = useI18n()
const files = computed(() => {
  if (props.resourceSource) return props.attachments
  let visible = props.attachments
  if (props.contentMediaType === 'text/html' && visible.some(attachment => attachment.media_type.startsWith('image/')) && /<img\b/i.test(props.content)) {
    const fragment = document.createElement('template')
    fragment.innerHTML = props.content
    const embedded = new Set([...fragment.content.querySelectorAll('img[src]')].map(image => image.getAttribute('src')))
    visible = visible.filter(attachment => !embedded.has(`document://${props.documentId}/attachments/${attachment.id}`))
  }
  return visible.map(attachment => ({ ...attachment, uri: `file://${attachment.id}` }))
})
function attachmentHtml(attachment: DocumentAttachment): string {
  return documentResourceHtml({ uri: `document://${props.documentId}/attachments/${attachment.id}`, name: attachment.name, size: attachment.size_bytes, mediaType: attachment.media_type })
}
const list = useTemplateRef<{ uploadFiles: (files: File[]) => Promise<void>; openById: (id: string) => Promise<void> }>('list')
const source = computed<AttachmentSource<DocumentAttachment>>(() => {
  const id = props.documentId, agent = props.agentId
  return {
    ...props.resourceSource ?? {
      content: (attachment, preview, signal) => documentService.documentAttachmentBlob(id, attachment.id, agent, signal, preview),
      thumbnail: (attachment, signal) => documentService.documentAttachmentThumbnailBlob(id, attachment.id, agent, signal),
    },
    add: (file, signal, progress) => documentService.addDocumentAttachment(id, agent, file, signal, progress),
    remove: attachment => documentService.deleteDocumentAttachment(id, attachment.id, agent),
    info: attachmentId => documentService.documentAttachmentInfo(id, attachmentId, agent),
    rename: props.editable && !props.resourceSource
      ? (attachment, name) => documentService.renameDocumentAttachment(id, attachment.id, agent, name)
      : props.resourceSource?.rename,
  }
})
defineExpose({ uploadFiles: (files: File[]) => list.value?.uploadFiles(files), openById: (id: string) => list.value?.openById(id) })
</script>
