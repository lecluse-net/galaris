<template>
  <q-tabs :model-value="kind" class="text-primary" inline-label align="left" active-color="primary" indicator-color="primary"
    :aria-label="t('project.detail.settings')" @update:model-value="kind = $event; orderFailed = false">
    <q-tab v-for="name in kinds" :key="name" :name="name" :icon="$q.screen.lt.md ? undefined : icons[name]" :label="t('project.detail.' + name)" :disable="saving" />
  </q-tabs>
  <q-separator class="q-mb-md" />
  <div class="row justify-end">
    <q-btn color="primary" icon="add" :label="t('project.detail.addEntry')" :disable="busy" @click="open()" />
  </div>
  <q-banner v-if="orderFailed" role="alert" class="text-negative">{{ t('project.detail.orderFailed') }}</q-banner>
  <q-markup-table v-if="items.length" flat bordered separator="cell" wrap-cells :dense="$q.screen.lt.md"
    class="q-mt-md" :aria-label="t('project.detail.' + kind)">
    <thead class="text-left">
      <tr>
        <th scope="col" class="auto-width" :aria-label="t('project.detail.moveHint')" />
        <th scope="col">{{ t('project.detail.code') }}</th>
        <th scope="col">{{ t('project.detail.label') }}</th>
        <th scope="col" :aria-label="t('project.detail.entry')" />
      </tr>
    </thead>
    <tbody>
      <tr v-for="(item, index) in items" :key="item.id" class="cursor-pointer"
        :class="{ 'drop-before': drag?.to === index && index < drag.from, 'drop-after': drag?.to === index && index > drag.from }"
        @click="open(item)">
        <td class="auto-width" @click.stop>
          <q-btn flat dense round icon="drag_indicator" class="handle" :disable="busy || items.length < 2"
            :aria-label="t('project.detail.moveEntry', { name: catalogLabel(item) })" aria-keyshortcuts="ArrowUp ArrowDown"
            @pointerdown="startDrag($event, index)" @pointermove="moveDrag" @pointerup="finishDrag"
            @pointercancel="drag = null" @lostpointercapture="drag = null" @keydown.esc="drag = null"
            @keydown.up.prevent="move(index, index - 1)" @keydown.down.prevent="move(index, index + 1)">
            <q-tooltip v-if="!drag" anchor="top middle" self="bottom middle">{{ t('project.detail.moveHint') }}</q-tooltip>
          </q-btn>
        </td>
        <td>{{ item.code }}</td>
        <td><LibraryIcon v-if="kind === 'categories'" :icon="item.icon" class="q-mr-sm" />{{ catalogLabel(item) }} <q-badge v-if="item.archived_at" :label="t('project.detail.archived')" /></td>
        <td class="text-right auto-width">
          <q-btn flat dense round color="primary" icon="edit" :disable="busy"
            :aria-label="t('project.detail.entry') + ' ' + catalogLabel(item)" @click.stop="open(item)" />
        </td>
      </tr>
    </tbody>
  </q-markup-table>
  <CategoryDialog v-if="editing && kind === 'categories'" :categories="catalog.categories" :item="selected"
    @close="editing = false" @saved="editing = false; emit('saved')" />
  <q-dialog v-else v-model="editing" :aria-label="title">
    <q-card class="galaris-dialog-card catalog-dialog">
      <DialogHeader :title="title" :icon="icons[kind]" />
      <div class="galaris-dialog-body q-pa-md">
        <q-form :id="formId" class="q-gutter-y-md" @submit="save">
          <q-input v-model.trim="code" outlined dense required maxlength="60" :autofocus="!selected" :readonly="!!selected || saving"
            :label="t('project.detail.code')" />
          <q-input v-model.trim="label" outlined dense required maxlength="150" :autofocus="!!selected" :readonly="saving"
            :label="t('project.detail.label')" />
          <q-toggle v-if="selected" v-model="archived" :disable="saving || !!selected.is_default || (kind === 'statuses' && isBaseStatus(selected.code))"
            :label="t('project.detail.archive')" />
          <div v-if="error" role="alert" class="text-negative">{{ t('project.detail.failed') }}</div>
        </q-form>
      </div>
      <q-card-actions align="right" class="galaris-dialog-actions">
        <q-btn v-close-popup color="primary" :label="t('common.cancel')" />
        <q-btn color="primary" type="submit" :form="formId" :label="t('common.save')" :loading="saving" :disable="loading || !valid" />
      </q-card-actions>
    </q-card>
  </q-dialog>
</template>

<script setup lang="ts">
import CategoryDialog from './CategoryDialog.vue'
import { DialogHeader, LibraryIcon } from '@/core/util'
import { computed, ref, useId, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { projectService, type ProjectCatalog, type CatalogItem } from '../service'
import { isBaseStatus, useProjectLabels } from '../presentation'

const { catalog, loading } = defineProps<{ catalog: ProjectCatalog; loading: boolean }>()
const emit = defineEmits<{ saved: [] }>()
const { t } = useI18n()
const { catalogLabel: defaultLabel, statusOptionLabel } = useProjectLabels()
function catalogLabel(item: CatalogItem) {
  if (kind.value === 'statuses') return statusOptionLabel(item)
  return kind.value === 'categories' ? item.label : defaultLabel(item)
}
const kinds = ['trackers', 'categories', 'statuses'] as const
const icons = { trackers: 'assignment', categories: 'category', statuses: 'check_circle' }
const kind = ref<typeof kinds[number]>('trackers')
const selected = ref<CatalogItem | null>(null)
const code = ref(''), label = ref('')
const formId = useId()
const editing = ref(false)
const title = computed(() => t('project.detail.' + kind.value) + ' · ' + t(selected.value ? 'project.detail.entry' : 'project.detail.addEntry'))
const archived = ref(false), saving = ref(false), error = ref(false)

const busy = computed(() => saving.value || loading)
const items = computed(() => catalog[kind.value])
const orderFailed = ref(false)
const drag = ref<{ pointer: number; from: number; to: number } | null>(null)
watch([items, busy], () => { drag.value = null })

function startDrag(event: PointerEvent, from: number) {
  if (busy.value || event.button !== 0 || !event.isPrimary) return
  const handle = event.currentTarget as HTMLElement
  handle.setPointerCapture(event.pointerId)
  drag.value = { pointer: event.pointerId, from, to: from }
}

function moveDrag(event: PointerEvent) {
  if (drag.value?.pointer !== event.pointerId) return
  const body = (event.currentTarget as HTMLElement).closest('tbody')
  const row = document.elementFromPoint(event.clientX, event.clientY)?.closest('tr')
  drag.value.to = row && row.parentElement === body ? row.sectionRowIndex : -1
}

function finishDrag(event: PointerEvent) {
  if (drag.value?.pointer !== event.pointerId) return
  moveDrag(event)
  const { from, to } = drag.value
  drag.value = null
  void move(from, to)
}

async function move(from: number, to: number) {
  if (busy.value || from === to || to < 0 || to >= items.value.length) return
  orderFailed.value = false
  saving.value = true
  try {
    await projectService.reorderCatalog(kind.value, items.value.map(item => item.id), from, to)
  } catch {
    orderFailed.value = true
  } finally {
    saving.value = false
    emit('saved')
  }
}

const valid = computed(() => code.value && label.value
  && (selected.value || !catalog[kind.value].some(item => item.code === code.value)))

function open(item: CatalogItem | null = null) {
  if (busy.value) return
  editing.value = true
  selected.value = item
  code.value = item?.code ?? ''
  label.value = item ? catalogLabel(item) : ''
  archived.value = !!item?.archived_at
  error.value = false
}

async function save() {
  if (saving.value || loading || !valid.value) return
  saving.value = true
  error.value = false
  try {
    const item = selected.value
    await projectService.saveCatalog({
      catalog: kind.value, id: item?.id, code: code.value, archived: archived.value,
      label: item && label.value === catalogLabel(item) ? item.label : label.value,
    }, crypto.randomUUID())
    editing.value = false
    emit('saved')
  } catch {
    error.value = true
  } finally {
    saving.value = false
  }
}
</script>

<style scoped>
.catalog-dialog { width: 30rem; }
.auto-width { width: 1%; }
.handle { touch-action: none; cursor: grab; }
.handle:active { cursor: grabbing; }
.drop-before { box-shadow: inset 0 2px var(--solaire-blue-accent); }
.drop-after { box-shadow: inset 0 -2px var(--solaire-blue-accent); }
td { overflow-wrap: anywhere; }
</style>
