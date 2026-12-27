<template>
  <section class="personal-browser q-pr-md q-pb-md scroll" :aria-label="account.label">
    <div class="row items-center no-wrap q-mb-sm">
      <q-breadcrumbs class="col" :aria-label="t('files.navigation')">
        <q-breadcrumbs-el v-for="crumb in crumbs" :key="crumb.path" :label="crumb.label"
          :icon="crumb.path ? undefined : 'home'" tag="button" class="crumb"
          @click="emit('navigate', crumb.path)" />
      </q-breadcrumbs>
      <q-btn flat round color="primary" icon="refresh" :aria-label="t('files.refresh')" :disable="busy || loading" @click="emit('refresh')" />
      <q-btn v-if="manage && !failed && !loading" flat round color="primary" icon="share"
        :aria-label="t('connection.personal.share', { name: crumbs.at(-1)?.label })" @click="share()" />
    </div>
    <q-linear-progress v-if="loading" indeterminate :aria-label="t('files.loading')" />
    <q-banner v-else-if="failed" role="alert">
      {{ t('files.loadError') }}
      <template #action><q-btn color="primary" :label="t('common.retry')" @click="emit('refresh')" /></template>
    </q-banner>
    <q-card v-else-if="!items.length" flat bordered class="text-center q-pa-xl">
      <FolderIcon size="48px" />
      <div class="q-mt-sm">{{ t('files.empty') }}</div>
    </q-card>
    <q-list v-else separator bordered class="rounded-borders">
      <q-item v-for="item in items" :key="item.locator" class="items-center file-entry">
        <q-item-section avatar>
          <FolderIcon v-if="item.is_collection" size="32px" />
          <q-icon v-else name="insert_drive_file" size="28px" color="primary" />
        </q-item-section>
        <q-item-section class="file-info">
          <button type="button" class="file-name text-left" :disabled="busy" @click="open(item)">{{ item.name }}</button>
          <q-item-label v-if="details(item)" caption>{{ details(item) }}</q-item-label>
        </q-item-section>
        <div class="file-actions row items-center justify-end">
          <q-icon v-if="!writable(item)" name="lock" size="16px" class="q-mr-sm" role="img" :aria-label="t('connection.readOnly')" />
          <q-btn flat round color="primary" :icon="item.is_collection ? 'folder_open' : 'download'"
            :aria-label="t(item.is_collection ? 'files.openItem' : 'files.personal.download', { name: item.name })"
            :disable="busy" :loading="downloading === item.locator" @click="open(item)" />
          <q-btn v-if="manage" flat round color="primary" icon="share" :disable="busy"
            :aria-label="t('connection.personal.share', { name: item.name })" @click="share(item)" />
          <q-btn v-if="canRename" flat round color="primary" icon="edit" :disable="busy"
            :aria-label="t('files.personal.rename', { name: item.name })" @click="rename(item)" />
          <q-btn v-if="!item.is_collection && writable(item)" flat round color="negative" icon="delete" :disable="busy"
            :aria-label="t('files.personal.delete', { name: item.name })" @click="remove(item)" />
        </div>
      </q-item>
    </q-list>
    <ListPagination :page="page" :page-size="size" :total="total" :loading="loading || busy"
      :label="t('files.navigation')" :page-size-label="t('files.personal.pageSize')"
      @update:page="page = $event" @update:page-size="page = 1; size = $event" />

    <WorkspaceSharingDialog v-if="sharing && manage" v-model="sharingOpen" :connection-id="account.id"
      :name="sharing.name" :locator="sharing.locator" :kind="sharing.kind" />
    <q-dialog v-model="renameOpen" @hide="renaming = null">
      <q-card class="galaris-dialog-card rename-card">
        <DialogHeader :title="t('files.personal.rename', { name: renaming?.name })" icon="edit" />
        <q-form class="galaris-dialog-form" @submit="submitRename">
          <q-card-section class="galaris-dialog-body">
            <q-input v-model="newName" autofocus outlined :label="t('files.personal.name')" />
            <p class="text-caption q-mt-md q-mb-none">{{ t('files.personal.locationHint') }}</p>
          </q-card-section>
          <q-card-actions align="right" class="galaris-dialog-actions">
            <q-btn v-close-popup color="primary" :label="t('common.cancel')" />
            <q-btn type="submit" color="primary" :label="t('common.save')" :disable="!validName" :loading="busy" />
          </q-card-actions>
        </q-form>
      </q-card>
    </q-dialog>
  </section>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import { useQuasar } from 'quasar'
import { useI18n } from 'vue-i18n'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { DialogHeader, FolderIcon, ListPagination, formatFileSize, saveBlobAsResource, showConfirmationDialog } from '@/core/util'
import WorkspaceSharingDialog from '@/core/util/composition/workspace/WorkspaceSharingDialog.vue'
import type { WorkspaceAccount } from '@/core/util/composition/workspace/workspaceAccounts'
import type { ResourceKind } from '@/core/util/composition/workspace/workspaceSharing'
import { canWriteFile, folderAccess, personalFiles, type PersonalEntry } from '../services/personalFiles'

const props = defineProps<{ account: WorkspaceAccount; path: string }>()
const emit = defineEmits<{ navigate: [path: string]; refresh: [] }>()
const { t, locale } = useI18n()
const $q = useQuasar()
const access = usePrivilegeStore()
const editable = computed(() => access.hasPrivilege(privileges.FILE_EDIT))
const manage = computed(() => editable.value && props.account.kind === 'personal')
const canRename = computed(() => editable.value && folderAccess(props.account, props.path, true))
const writable = (item: PersonalEntry) => editable.value && canWriteFile(props.account, item.locator)
const page = ref(1), size = ref(50), total = ref(0)
const items = shallowRef<PersonalEntry[]>([])
const loading = ref(false), failed = ref(false), busy = ref(false)
const downloading = ref('')
const sharing = ref<{ locator: string; name: string; kind: ResourceKind } | null>(null)
const sharingOpen = ref(false), renameOpen = ref(false)
const renaming = ref<PersonalEntry | null>(null), newName = ref('')
const validName = computed(() => {
  const name = newName.value.trim()
  return !!name && !['.', '..', renaming.value?.name].includes(name) && !/[\\/]/.test(name)
})
const crumbs = computed(() => {
  const parts = props.path.split('/').filter(Boolean)
  const entries = [{ path: '', label: props.account.label }]
  for (const [index, label] of parts.entries()) {
    const path = parts.slice(0, index + 1).join('/')
    if (folderAccess(props.account, path)) entries.push({ path, label })
  }
  return entries
})
const lifetime = new AbortController()
let pending: AbortController | undefined
onBeforeUnmount(() => { lifetime.abort(); pending?.abort() })
watch(editable, () => { sharingOpen.value = renameOpen.value = false })

function details(item: PersonalEntry) {
  const date = item.modified_at ? new Date(item.modified_at) : null
  return [item.size !== null && !item.is_collection && formatFileSize(item.size, locale.value),
    date && Number.isFinite(date.getTime()) && date.toLocaleString(locale.value)].filter(Boolean).join(' · ')
}
async function load() {
  pending?.abort()
  const request = new AbortController()
  pending = request
  loading.value = true
  failed.value = false
  items.value = []
  try {
    const result = await personalFiles.browse(props.account, props.path, (page.value - 1) * size.value, size.value, request.signal)
    if (request.signal.aborted) return
    total.value = result.total
    const last = Math.max(1, Math.ceil(result.total / size.value))
    if (page.value > last) page.value = last
    else items.value = result.items
  } catch {
    if (!request.signal.aborted) { failed.value = true; total.value = 0 }
  } finally { if (!request.signal.aborted) loading.value = false }
}
watch([page, size], load, { immediate: true })

async function perform(action: () => Promise<void>, error = 'files.personal.actionError') {
  if (busy.value || lifetime.signal.aborted) return
  busy.value = true
  try { await action() }
  catch {
    if (!lifetime.signal.aborted) {
      $q.notify({ type: 'negative', message: t(error) })
      if (props.account.kind === 'shared') emit('refresh')
    }
  } finally { busy.value = false; downloading.value = '' }
}
function open(item: PersonalEntry) {
  if (item.is_collection) return emit('navigate', item.locator)
  void perform(async () => {
    downloading.value = item.locator
    const blob = await personalFiles.download(props.account.id, item.locator, lifetime.signal)
    if (!lifetime.signal.aborted) saveBlobAsResource(blob, item.locator.split('/').pop() || item.name)
  })
}
function share(item?: PersonalEntry) {
  sharing.value = {
    locator: item?.locator ?? (props.path || '/'),
    kind: item && !item.is_collection ? 'file' : 'file_folder',
    name: item?.name ?? crumbs.value.at(-1)!.label,
  }
  sharingOpen.value = true
}
function rename(item: PersonalEntry) {
  renaming.value = item
  newName.value = item.name
  renameOpen.value = true
}
function submitRename() {
  const item = renaming.value
  if (!item || !validName.value || !canRename.value) return
  void perform(async () => {
    await personalFiles.rename(props.account.id, item.locator, newName.value.trim())
    if (lifetime.signal.aborted) return
    renameOpen.value = false
    await load()
  })
}
function remove(item: PersonalEntry) {
  showConfirmationDialog({ title: t('files.deleteTitle'), message: t('files.deleteFile', { name: item.name }),
    ok: { label: t('common.delete'), color: 'negative' }, cancel: t('common.cancel') })
    .onOk(() => {
      if (!writable(item)) return
      return perform(async () => {
        await personalFiles.remove(props.account.id, item.locator)
        if (!lifetime.signal.aborted) emit('refresh')
      }, 'files.deleteError')
    })
}
</script>

<style scoped>
.personal-browser { flex: 1 1 0; min-height: 0; }
.crumb, .file-name { border: 0; padding: 0; background: transparent; color: inherit; cursor: pointer; font: inherit; overflow-wrap: anywhere; }
.file-name:hover, .crumb:hover { text-decoration: underline; }
.file-info { min-width: 0; }
@media (max-width: 1023px) {
  .q-item.file-entry { flex-wrap: wrap; }
  .file-actions { width: 100%; }
}
.rename-card { width: 460px; max-width: 96vw; }
</style>
