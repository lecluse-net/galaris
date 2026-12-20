<template>
  <div class="folders">
    <div v-if="$q.screen.lt.md" class="row items-center no-wrap mail-action-row">
      <q-select class="col" :model-value="location" :options="choices" :label="t('webmail.folder')"
        outlined dense emit-value map-options options-dense @update:model-value="emit('navigate', $event)" />
      <q-btn v-if="manageable" flat round color="primary" icon="create_new_folder" :aria-label="t('webmail.addFolder')" @click="edit('addFolder')" />
      <MailActions v-if="current" :label="t('common.actions')" :actions="actions(current)" />
    </div>
    <template v-else>
      <div class="row items-center q-px-xs q-mb-xs">
        <span class="col text-caption text-weight-bold">{{ t('webmail.folders') }}</span>
        <q-btn dense flat round icon="sync" color="primary" :aria-label="t('webmail.sync')" :disable="busy || saving" @click="emit('reload')">
          <q-tooltip>{{ t('webmail.sync') }}</q-tooltip>
        </q-btn>
        <q-btn v-if="manageable" flat round dense color="primary" icon="create_new_folder" :aria-label="t('webmail.addFolder')"
          :disable="busy || saving" @click="edit('addFolder')"><q-tooltip>{{ t('webmail.addFolder') }}</q-tooltip></q-btn>
      </div>
      <q-list class="folder-tree">
        <q-item v-for="{ item, depth, branch } in tree" :key="item.value" dense clickable :aria-label="item.label"
          class="mail-action-row rounded-borders" :style="{ paddingInlineStart: 2 + Math.min(depth, 5) * 12 + 'px' }"
          :active="location === item.value" active-class="bg-solaire-blue-light text-primary text-weight-bold"
          @click="activate(item)" :class="{ 'bg-solaire-blue-light': target === item.value }"
          @mouseenter="emit('preview', item.folder)" @mouseleave="emit('preview')"
          @focus="emit('preview', item.folder)" @blur="emit('preview')"
          @dragover="dragOver($event, item)" @dragleave="target = ''" @drop="drop($event, item)">
          <q-btn v-if="branch" dense round flat size="xs" :aria-label="item.label" :aria-expanded="!collapsed.has(item.value)"
            :icon="collapsed.has(item.value) ? 'chevron_right' : 'expand_more'" @click.stop="toggle(item.value)" />
          <span v-else class="spacer" />
          <q-icon class="q-mr-xs" :name="item.icon" size="18px" />
          <span class="col ellipsis" :title="item.label">{{ depth && item.folder?.leaf || item.label }}</span>
          <q-badge v-if="item.folder?.unread" rounded color="primary">{{ item.folder.unread }}</q-badge>
          <MailActions :label="t('common.actions') + ' · ' + item.label" :actions="actions(item)" />
        </q-item>
      </q-list>
    </template>
    <q-linear-progress v-if="saving" indeterminate />
    <q-dialog v-if="editor" :model-value="true" @update:model-value="editor = null">
      <q-card class="galaris-dialog-card folder-editor">
        <DialogHeader :title="t('webmail.' + editor.mode)" icon="folder" />
        <q-card-section class="galaris-dialog-body scroll q-gutter-y-md">
          <q-input v-model="editor.name" :autofocus="editor.mode !== 'moveFolder'" outlined dense
            :disable="saving" :label="t('webmail.folderName')" @keyup.enter="save" />
          <q-select v-model="editor.parent" outlined dense emit-value map-options :options="parents" :disable="saving"
            :label="t('webmail.parentFolder')" :autofocus="editor.mode === 'moveFolder'" />
          <div v-if="editor.source && canShare" class="text-body2">{{ t('webmail.onMove') }}</div>
          <q-banner v-if="inherited" dense class="bg-solaire-blue-light">{{ t('webmail.inherited', { name: inherited }) }}</q-banner>
          <q-banner v-if="error" dense role="alert" class="bg-solaire-red-light">{{ error }}</q-banner>
        </q-card-section>
        <q-card-actions align="right" class="galaris-dialog-actions">
          <q-btn v-close-popup color="secondary" :label="t('common.cancel')" />
          <q-btn color="primary" :label="t('common.save')" :disable="!valid" :loading="saving" @click="save" />
        </q-card-actions>
      </q-card>
    </q-dialog>
  </div>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useQuasar } from 'quasar'
import { useI18n } from 'vue-i18n'
import { DialogHeader, showConfirmationDialog, type ContextAction } from '@/core/util'
import { webmail, type Folder, type FolderEdit } from '../../services/webmail'
import MailActions from './MailActions.vue'

type Item = { value: string; label: string; icon: string; folder?: Folder }
type Mode = 'addFolder' | 'addChild' | 'moveFolder' | 'renameFolder'
const props = defineProps<{ folders: Folder[]; choices: Item[]; location: string; connectionId: number; accountLabel: string
  dragging: boolean; manage: boolean; canShare: boolean; busy: boolean; delegated: boolean }>()
const emit = defineEmits<{ preview: [folder?: Folder]; drop: [dest: Folder]; reload: []; emptied: [name: string]; navigate: [key: string]; changed: [target: string | null, source?: string]; share: [folder: Folder] }>()
const { t } = useI18n()
const $q = useQuasar()
const collapsed = ref(new Set<string>())
const editor = ref<{ mode: Mode; source?: Folder; name: string; parent: string } | null>(null)
const saving = ref(false)
const error = ref('')
let disposed = false
onBeforeUnmount(() => { disposed = true })
const manageable = computed(() => props.manage && props.folders.some(folder => folder.manageable))
const current = computed(() => props.choices.find(item => item.value === props.location))

const target = ref('')
watch(() => props.dragging, () => { target.value = '' })
function dragOver(event: DragEvent, item: Item) {
  if (!props.dragging || !item.folder?.writable || item.value === props.location || props.busy || saving.value) return
  event.preventDefault()
  target.value = item.value
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'move'
}
function drop(event: DragEvent, item: Item) {
  event.preventDefault()
  if (props.dragging && item.folder?.writable && target.value === item.value) emit('drop', item.folder)
  target.value = ''
}

function parentOf(folder: Folder) {
  const pos = folder.delimiter ? folder.name.lastIndexOf(folder.delimiter) : -1
  return pos > 0 ? folder.name.slice(0, pos) : ''
}
function below(folder: Folder, parent: Folder) {
  return !!parent.delimiter && folder.name.startsWith(parent.name + parent.delimiter)
}
const descendants = computed(() => {
  const parents = new Set<string>(), protectedParents = new Set<string>()
  for (const { name, delimiter, role } of props.folders) {
    if (!delimiter) continue
    for (let i = name.indexOf(delimiter); i >= 0; i = name.indexOf(delimiter, i + delimiter.length)) {
      parents.add(name.slice(0, i))
      if (role) protectedParents.add(name.slice(0, i))
    }
  }
  return { parents, protectedParents }
})
const tree = computed(() => {
  const items = new Map(props.choices.map(item => [item.value, item]))
  for (const folder of props.folders) {
    const value = 'folder:' + folder.name
    if (!items.has(value)) items.set(value, { value, label: folder.label, icon: 'folder_open', folder })
  }
  const children = new Map<string, Item[]>()
  for (const item of items.values()) {
    const parent = item.folder && items.get('folder:' + parentOf(item.folder))
    const key = parent?.value ?? ''
    if (!children.has(key)) children.set(key, [])
    children.get(key)!.push(item)
  }
  const result: { item: Item; depth: number; branch: boolean }[] = []
  function visit(key: string, depth: number) {
    for (const item of children.get(key) ?? []) {
      result.push({ item, depth, branch: children.has(item.value) })
      if (!collapsed.value.has(item.value)) visit(item.value, depth + 1)
    }
  }
  visit('', 0)
  return result
})
watch(current, item => {
  if (item?.folder) for (const parent of props.folders) {
    if (below(item.folder, parent)) collapsed.value.delete('folder:' + parent.name)
  }
})
function toggle(value: string) {
  if (!collapsed.value.delete(value)) collapsed.value.add(value)
}
function activate(item: Item) {
  if (item.folder?.selectable === false) toggle(item.value)
  else emit('navigate', item.value)
}
function actions(item: Item) {
  const f = item.folder
  const result: ContextAction[] = []
  if (!f || f.selectable) result.push({ key: 'open', label: t('webmail.openItem'), icon: item.icon, run: () => activate(item) })
  if (!f) return result
  const disabled = props.busy || saving.value
  result.push({ key: 'share', icon: 'share', label: t('webmail.sharingRules'), disabled, run: () => emit('share', f) })
  if (props.manage && f.manageable && f.delimiter) {
    result.push({ key: 'create', icon: 'create_new_folder', label: t('webmail.addChild'), disabled, run: () => edit('addChild', f) })
  }
  if (canEmpty(f)) {
    const label = t(f.role === 'trash' ? 'webmail.emptyTrash' : 'webmail.emptySpam')
    result.push({ key: 'empty', icon: 'delete_sweep', negative: true, separator: true, label, disabled, run: () => confirmEmpty(f, label) })
  }
  if (!props.manage || !f.manageable) return result
  const { parents, protectedParents } = descendants.value
  if (f.role || protectedParents.has(f.name)) return result
  result.push({ key: 'rename', icon: 'edit', label: t('webmail.renameFolder'), disabled, run: () => edit('renameFolder', f) })
  if (f.delimiter) result.push({ key: 'move', icon: 'drive_file_move', label: t('webmail.moveFolder'), disabled, run: () => edit('moveFolder', f) })
  result.push({ key: 'delete', icon: 'delete', negative: true, separator: true, label: t('webmail.deleteFolder'),
    disabled: disabled || parents.has(f.name), run: () => confirmDelete(f) })
  return result
}
function edit(mode: Mode, folder?: Folder) {
  error.value = ''
  const source = mode === 'addChild' ? undefined : folder
  editor.value = { mode, source, name: source?.leaf ?? source?.label ?? '', parent: source ? parentOf(source) : folder?.name ?? '' }
}
const parents = computed(() => {
  const source = editor.value?.source
  return [{ value: '', label: t('webmail.root') }, ...props.folders.filter(f => f.delimiter &&
    (!source || (source.delimiter === f.delimiter && source.name !== f.name && !below(f, source))))
    .map(f => ({ value: f.name, label: f.label }))]
})
const inherited = computed(() => {
  const parent = props.folders.find(f => f.name === editor.value?.parent)
  return parent?.shared ? parent.label : parent?.inherited_from
})
const valid = computed(() => {
  if (!editor.value || !manageable.value || props.busy || saving.value) return false
  const { name, parent, source } = editor.value
  const sep = source?.delimiter ?? props.folders.find(f => f.name === parent)?.delimiter ?? props.folders[0]?.delimiter
  return !!name.trim() && !(sep && name.includes(sep)) && (!source || name.trim() !== source.leaf || parent !== parentOf(source))
})
function save() {
  if (!editor.value || !valid.value) return
  const { source, parent, name } = editor.value
  void submit(source ? { action: 'rename', source: source.name, name, parent: parent || null } :
    { action: 'create', parent: parent || null, name })
}
function canEmpty(folder: Folder) {
  return props.manage && !props.delegated && folder.selectable && folder.writable &&
    folder.name.toUpperCase() !== 'INBOX' && (folder.role === 'trash' || folder.role === 'junk')
}
function confirmEmpty(folder: Folder, title: string) {
  const role = folder.role
  if (role !== 'trash' && role !== 'junk') return
  showConfirmationDialog({
    title, message: t('webmail.emptyConfirm', { name: folder.label, account: props.accountLabel }),
    ok: { color: 'negative', label: title }, cancel: true,
  }).onOk(async () => {
    const currentFolder = props.folders.find(f => f.name === folder.name && f.role === role)
    if (disposed || props.busy || saving.value || !currentFolder || !canEmpty(currentFolder)) return
    saving.value = true
    try {
      await webmail.editFolder(props.connectionId, { action: 'empty', source: folder.name, role })
      if (disposed) return
      $q.notify({ type: 'positive', message: t('webmail.emptyDone', { name: folder.label }) })
    } catch (reason) {
      if (disposed) return
      const status = (reason as { response?: { status?: number } }).response?.status
      $q.notify({ type: 'negative', message: t(status === 422 ? 'webmail.emptyUnavailable' :
        status === 409 ? 'webmail.folderConflict' : 'webmail.emptyFailed') })
    } finally {
      saving.value = false
      // An interrupted response may follow a successful expunge. Never retry a write.
      if (!disposed) emit('emptied', folder.name)
    }
  })
}
function confirmDelete(folder: Folder) {
  showConfirmationDialog({ title: t('webmail.deleteFolder'), message: t('webmail.deleteWarning', { name: folder.label }),
    ok: { color: 'negative', label: t('common.delete') }, cancel: true })
    .onOk(() => submit({ action: 'delete', source: folder.name }))
}
async function submit(input: FolderEdit) {
  if (disposed || saving.value || !manageable.value || props.busy) return
  saving.value = true
  try {
    const target = await webmail.editFolder(props.connectionId, input)
    if (disposed) return
    editor.value = null
    emit('changed', target, 'source' in input ? input.source : undefined)
  } catch (reason) {
    if (disposed) return
    const status = (reason as { response?: { status?: number } }).response?.status
    error.value = t(status === 422 ? 'webmail.invalidFolder' : status === 409 ? 'webmail.folderConflict' : 'webmail.folderFailure')
    if (!editor.value) $q.notify({ type: 'negative', message: error.value })
  } finally { saving.value = false }
}
</script>

<style scoped>
.folders { display: flex; flex-direction: column; min-height: 0; }
.folder-tree { overflow-y: auto; }
.mail-action-row.q-item { padding-block: 0; padding-inline-end: 2px; min-height: 30px; align-items: center; flex-wrap: nowrap; }
.spacer { width: 18px; }
.folder-editor { width: 460px; max-width: 100%; }
</style>
