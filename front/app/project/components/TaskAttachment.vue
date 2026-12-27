<template>
  <div :inert="busy && !pending || undefined">
    <ResourceAttachments @previewing="emit('previewing', $event)" :resource-id="task.resource_uri" :attachments="attachments" :resource-source="source"
      :removal-message="name => t('project.detail.removeFile', { name })"
      :editable="editable" :show-heading="!commentId && !draft" compact>
      <template #upload="{ pick, upload, uploading }">
        <Teleport :to="inputTarget ?? 'body'" :disabled="!inputTarget">
          <ResourceAttachmentInput :small="draft" :disabled="busy || pending || uploading" :can-browse="canBrowse"
            :choose="choose" @pick="pick" @upload="upload" />
        </Teleport>
      </template>
    </ResourceAttachments>
    <PendingAttachmentList v-if="draft" @previewing="emit('previewing', $event)" :files="files" :resources="resources" :sending="busy || pending"
      @remove-file="index => files = files.filter((_, i) => i !== index)"
      @remove-resource="uri => resources = resources.filter(item => item.uri !== uri)" />
    <template v-for="{ file, reference } in links" :key="file.id">
      <q-item v-if="reference" clickable class="q-my-xs rounded-borders" :href="reference.href"
        @click.prevent="detail = { kind: reference.kind, id: String(reference.id), title: '' }">
        <q-item-section><ProjectResourceCard :task-id="reference.id" :project="reference.project" /></q-item-section>
      </q-item>
      <router-link v-else class="block" :to="{ path: '/files', query: { uri: file.resource_uri } }">
        {{ file.resource_uri }}
      </router-link>
    </template>
    <ResourceDetailDialog v-if="detail" :target="detail" @close="detail = undefined" />
  </div>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, shallowRef } from 'vue'
import { useI18n } from 'vue-i18n'
import { projectReference, projectUri } from '../reference'
import ProjectResourceCard from './ProjectResourceCard.vue'
import ResourceAttachmentInput from '@/core/util/composition/resources/resourceAttachmentInput.vue'
import { PendingAttachmentList, type PendingResource } from '@/app/file_share/interface'
import { ResourceDetailDialog, type ResourceDetailTarget, ResourceAttachments, type AttachmentSource, type ResourceAttachment } from '@/core/util'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { projectService, type ProjectDetail } from '../service'
import type { TaskMutation } from '../detailTypes'

const { task, busy, mutate, editable = false, draft = false, inputTarget, commentId = null } = defineProps<{
  task: ProjectDetail; busy: boolean; mutate: TaskMutation; editable?: boolean; draft?: boolean; inputTarget?: HTMLElement; commentId?: string | null
}>()
const emit = defineEmits<{ previewing: [value: boolean] }>()
const { t } = useI18n()
const access = usePrivilegeStore()
const canBrowse = computed(() => access.hasAnyPrivilege([privileges.FILE_ACCESS, privileges.FILE_EDIT]))
const pending = ref(false)
const files = shallowRef<File[]>([])
const resources = ref<PendingResource[]>([])
const saved = computed(() => draft ? [] : task.attachments.filter(file => file.comment_id === commentId))
const detail = ref<ResourceDetailTarget>()
const links = computed(() => saved.value.filter(file => !file.name)
  .map(file => ({ file, reference: projectReference(file.resource_uri) })))
const describe = (id: string, file: File) => ({
  id, name: file.name, size_bytes: file.size, media_type: file.type || 'application/octet-stream',
})
const attachments = computed<ResourceAttachment[]>(() => saved.value.flatMap(file => file.name ? [{ ...file, name: file.name, media_type: file.media_type!,
      size_bytes: file.size_bytes!, uri: file.resource_uri }] : []))
let disposed = false
onBeforeUnmount(() => { disposed = true })
function stageFiles(incoming: File[]) {
  if (draft && editable && !busy && !pending.value) files.value = [...files.value, ...incoming]
}
defineExpose({ files, resources, pending, stageFiles, clear() { files.value = []; resources.value = [] } })

function loadAttachment(taskId: number, id: string, mediaType: string, signal?: AbortSignal) {
  return projectService.attachment(taskId, id, signal).then(blob => blob.slice(0, blob.size, mediaType))
}
type TaskFile = ResourceAttachment & { source_task_id?: number; source_file_id?: string }
const source: AttachmentSource<TaskFile> = {
  async content(item, _preview, signal) {
    return loadAttachment(item.source_task_id ?? task.id, item.source_file_id ?? item.id, item.media_type, signal)
  },
  async add(file, signal, progress) {
    if (busy || pending.value || !editable) throw new Error(t('project.saveError'))
    const id = crypto.randomUUID()
    if (draft) stageFiles([file])
    else {
      pending.value = true
      try {
        if (!await mutate('attach', {}, { files: [file], signal, progress })) throw new Error(t('project.saveError'))
      } finally { pending.value = false }
    }
    return describe(id, file)
  },
  async remove(item) {
    if (!await mutate('detach', { attachment_id: item.id })) throw new Error(t('project.saveError'))
  },
  canRename: item => editable && !draft && (!item.source_file_id || item.source_file_id === item.id),
  async rename(item, name) {
    if (!await mutate('rename_attachment', { attachment_id: item.id, name })) throw new Error(t('project.saveError'))
    return { ...item, name }
  },
}


async function choose(entries: PendingResource[]) {
  if (busy || pending.value || !editable) return false
  pending.value = true
  try {
    for (const [resource, entry] of new Map(entries.map(entry => [projectUri(entry.uri) ?? entry.uri, entry]))) {
      if (disposed) return false
      if (draft) {
        if (!resources.value.some(item => item.uri === resource)) resources.value.push({ ...entry, uri: resource, name: entry.name || resource })
      } else if (!await mutate('attach', { resource_uri: resource })) return false
    }
    return true
  } finally { pending.value = false }
}
</script>
