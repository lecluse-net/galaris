<template>
  <div v-if="items.length" ref="list" class="attachment-list" @click.stop>
    <div v-for="item in items" :key="item.id" class="attachment-item resource-preview-block">
      <PendingAttachmentThumbnail :file="item.file" :load="item.load" :uri="item.uri" :agent-id="item.agentId" :media-type="item.media_type" :name="item.name" />
      <span class="attachment-name">{{ item.name }}</span>
      <button type="button" class="resource-preview-main" :title="item.name"
        :aria-label="t('documents.openAttachment', { name: item.name })" @click="open(item)" />
      <div class="resource-preview-actions">
        <AttachmentActions :name="item.name" :uri="item.uri" target=".attachment-item"
          :open="() => open(item)" :download="item.file || item.load || item.agentId != null ? () => viewer!.download(item) : undefined"
          :remove="sending ? undefined : () => remove(item)" />
      </div>
    </div>
    <ResourceAttachments @previewing="emit('previewing', $event)" ref="viewer" preview-only resource-id="draft" :attachments="items" :resource-source="source" />
    <ResourceDetailDialog v-if="detail" :target="detail" @close="detail = undefined" />
  </div>
</template>
<script setup lang="ts">
import { computed, ref, useTemplateRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { AttachmentActions, ResourceAttachments, ResourceDetailDialog, richLinkTarget,
  type ResourceAttachment, type ResourceDetailTarget, type AttachmentSource } from '@/core/util'
import { fileBrowserService } from '../services/fileBrowserService'
import PendingAttachmentThumbnail from './PendingAttachmentThumbnail.vue'

export interface PendingResource {
  uri: string; name: string; agentId?: number | null; mediaType?: string; size?: number | null
  load?: (signal?: AbortSignal) => Promise<Blob>
}
interface PendingItem extends ResourceAttachment { file?: File; agentId?: number | null; load?: PendingResource['load'] }
const props = defineProps<{
  files: File[]; agentId?: number | null; sending: boolean
  resources: PendingResource[]
}>()
const emit = defineEmits<{ previewing: [value: boolean]; removeFile: [index: number]; removeResource: [uri: string] }>()
const { t } = useI18n()
const viewer = ref<{ openById(id: string): Promise<void>; download(item: PendingItem): Promise<void> }>()
const detail = ref<ResourceDetailTarget>()
const pendingFileKeys = new WeakMap<File, number>()
let nextFileKey = 0
function pendingFileKey(file: File): number {
  let key = pendingFileKeys.get(file)
  if (key === undefined) { key = ++nextFileKey; pendingFileKeys.set(file, key) }
  return key
}
function mediaType(name: string, type?: string) {
  if (type && type !== 'application/octet-stream') return type
  const image = /\.(png|jpe?g|gif|webp|bmp|avif|ico)$/i.exec(name)?.[1]?.toLowerCase()
  return image ? 'image/' + (image === 'jpg' ? 'jpeg' : image) : type ?? ''
}
const items = computed<PendingItem[]>(() => [
  ...props.files.map(file => ({ id: String(pendingFileKey(file)), file, name: file.name, size_bytes: file.size, media_type: mediaType(file.name, file.type) })),
  ...props.resources.map(resource => {
    const agentId = resource.agentId ?? props.agentId
    return { id: `${agentId}:${resource.uri}`, agentId, uri: resource.uri, name: resource.name,
      media_type: mediaType(resource.name, resource.mediaType), size_bytes: resource.size ?? 0, load: resource.load }
  }),
])
const list = useTemplateRef<HTMLDivElement>('list')
watch([list, items], ([element], _, onCleanup) => {
  const first = element?.firstElementChild
  if (!element || !(first instanceof HTMLElement)) return
  // Measure before creating a scroll container so short lists still wrap around the publish button.
  const fitRows = () => {
    const scrollTop = element.scrollTop
    element.classList.remove('attachment-list--scroll')
    const rows = new Set<number>()
    for (const child of element.querySelectorAll<HTMLElement>(':scope > .attachment-item')) {
      const top = child.offsetTop
      rows.add(top)
      if (rows.size <= 3) continue
      element.style.setProperty('--visible-rows-height', `${top - first.offsetTop}px`)
      element.classList.add('attachment-list--scroll')
      element.scrollTop = scrollTop
      break
    }
  }
  const observer = new ResizeObserver(fitRows)
  observer.observe(first)
  observer.observe(element)
  onCleanup(() => observer.disconnect())
}, { flush: 'post' })
const source: AttachmentSource<PendingItem> = {
  async content(item, preview, signal) {
    if (item.file) return item.file
    if (item.load) return item.load(signal)
    if (!item.uri || item.agentId == null) throw new Error(t('documents.attachmentError'))
    return fileBrowserService.content(item.agentId, item.uri, preview, signal, true)
  },
}
function open(item: PendingItem) {
  const target = item.uri && richLinkTarget(item.uri, item.name, item.agentId)
  if (target) detail.value = target
  else return viewer.value?.openById(item.id)
}
function remove(item: PendingItem) {
  if (item.file) emit('removeFile', props.files.indexOf(item.file))
  else if (item.uri) emit('removeResource', item.uri)
}
</script>
<style scoped>
.attachment-list { margin-left: -4px; line-height: 0; }
.attachment-list--scroll {
  max-height: var(--visible-rows-height);
  overflow-y: auto;
  overscroll-behavior-y: contain;
  scrollbar-width: thin;
}
.attachment-item {
  position: relative;
  display: inline-flex;
  vertical-align: top;
  box-sizing: border-box;
  width: var(--pending-attachment-width, 180px);
  max-width: calc(100% - 4px);
  min-height: 26px;
  margin: 0 0 4px 4px;
  padding-inline: 5px 2px;
  align-items: center;
  gap: 3px;
  line-height: 1.4;
  border: 1px solid var(--chat-received-border, color-mix(in srgb, var(--solaire-gray-accent) 24%, transparent));
  border-radius: 4px;
  background: var(--chat-surface, #fff);
}
.body--dark .attachment-item { background: var(--chat-surface, var(--solaire-gray-dark)); }
.attachment-item:is(:hover, :focus-within) { border-color: var(--q-primary); }
.attachment-name {
  min-width: 0;
  flex: 1 1 auto;
  font-size: 13px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.attachment-item .resource-preview-actions { top: 50%; right: 1px; transform: translateY(-50%); }
.attachment-item .resource-preview-actions :deep(.q-btn) { font-size: 10px; }
@media (hover: none), (pointer: coarse) {
  .attachment-item { flex-wrap: wrap; }
  .attachment-item .resource-preview-actions { position: relative; inset: auto; transform: none; margin-left: auto; box-shadow: none; }
  .attachment-name { flex-basis: calc(100% - 22px); }
}
</style>
