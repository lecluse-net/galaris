<template>
  <div @paste="paste">
    <ResourceAttachments :resource-id="task.resource_uri" :attachments="attachments" :resource-source="source"
      :removal-message="name => t('project.detail.removeFile', { name })"
      :editable="editable" :show-heading="!commentId" compact :inert="busy && !pending || undefined">
      <template v-if="editable && canBrowse" #actions>
        <q-btn flat round dense color="primary" icon="folder_shared" :disable="busy || pending"
          :aria-label="t('documents.internalAttachments.add')" @click="open = true">
          <q-tooltip>{{ t('documents.internalAttachments.add') }}</q-tooltip>
        </q-btn>
      </template>
    </ResourceAttachments>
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
    <DocumentResourceReferences v-if="open" v-model:picker-open="open" :agent-id="null"
      :editable="editable && !busy" resources-only @resources-picked="choose" />
    <q-input v-if="editable && (!canBrowse || uri)" v-model="uri" outlined dense maxlength="4096"
      :label="t('project.detail.file')" :disable="busy || pending" @keydown.enter.stop.prevent="addUri">
      <template #append>
        <q-btn flat round dense color="primary" icon="attach_file" :aria-label="t('project.detail.attach')" @click="addUri" />
      </template>
    </q-input>
  </div>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, shallowRef } from 'vue'
import { useI18n } from 'vue-i18n'
import { projectReference, projectUri } from '../reference'
import ProjectResourceCard from './ProjectResourceCard.vue'
import { ResourceDetailDialog, type ResourceDetailTarget, DocumentResourceReferences, ResourceAttachments, type AttachmentSource, type ResourceAttachment } from '@/core/util'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { projectService, type ProjectDetail } from '../service'
import type { TaskMutation } from '../detailTypes'

const { task, busy, mutate, editable = false, draft = false, commentId = null } = defineProps<{
  task: ProjectDetail; busy: boolean; mutate: TaskMutation; editable?: boolean; draft?: boolean; commentId?: string | null
}>()
const emit = defineEmits<{ link: [uri: string] }>()
const { t } = useI18n()
const access = usePrivilegeStore()
const canBrowse = computed(() => access.hasAnyPrivilege([privileges.FILE_ACCESS, privileges.FILE_EDIT]))
const open = ref(false), pending = ref(false), uri = ref('')
const staged = shallowRef(new Map<string, File>())
const files = computed(() => [...staged.value.values()])
const saved = computed(() => draft ? [] : task.attachments.filter(file => file.comment_id === commentId))
const detail = ref<ResourceDetailTarget>()
const links = computed(() => saved.value.filter(file => !file.name)
  .map(file => ({ file, reference: projectReference(file.resource_uri) })))
const describe = (id: string, file: File) => ({
  id, name: file.name, size_bytes: file.size, media_type: file.type || 'application/octet-stream',
})
const attachments = computed<ResourceAttachment[]>(() => draft
  ? [...staged.value].map(([id, file]) => describe(id, file))
  : saved.value.flatMap(file => file.name ? [{ ...file, name: file.name, media_type: file.media_type!,
      size_bytes: file.size_bytes!, uri: file.resource_uri }] : []))
let disposed = false
onBeforeUnmount(() => { disposed = true })
defineExpose({ files, pending,
  clear: () => { staged.value = new Map() } })

const source: AttachmentSource = {
  async content(item, _preview, signal) {
    const file = staged.value.get(item.id)
    if (file) return file
    const blob = await projectService.attachment(task.id, item.id, signal)
    return blob.slice(0, blob.size, item.media_type)
  },
  async add(file, signal, progress) {
    if (busy || pending.value || !editable) throw new Error(t('project.saveError'))
    const id = crypto.randomUUID()
    if (draft) staged.value = new Map(staged.value).set(id, file)
    else {
      pending.value = true
      try {
        if (!await mutate('attach', {}, { files: [file], signal, progress })) throw new Error(t('project.saveError'))
      } finally { pending.value = false }
    }
    return describe(id, file)
  },
  async remove(item) {
    if (draft) {
      const next = new Map(staged.value)
      next.delete(item.id)
      staged.value = next
    } else if (!await mutate('detach', { attachment_id: item.id })) throw new Error(t('project.saveError'))
  },
  canRename: () => editable && !draft,
  async rename(item, name) {
    if (!await mutate('rename_attachment', { attachment_id: item.id, name })) throw new Error(t('project.saveError'))
    return { ...item, name }
  },
}

function paste(event: ClipboardEvent) {
  if (!editable || busy || pending.value || event.target instanceof HTMLInputElement) return
  const text = event.clipboardData?.getData('text/plain').trim()
  if (text?.includes('://')) { event.preventDefault(); uri.value = text }
}

async function addUri() {
  if (uri.value.trim() && await choose([{ uri: uri.value.trim() }])) uri.value = ''
}

async function choose(entries: { uri: string }[]) {
  if (busy || pending.value || !editable) return false
  pending.value = true
  try {
    for (const resource of new Set(entries.map(entry => projectUri(entry.uri) ?? entry.uri))) {
      if (disposed) return false
      if (draft) emit('link', resource)
      else if (!await mutate('attach', { resource_uri: resource })) return false
    }
    return true
  } finally { pending.value = false }
}
</script>
