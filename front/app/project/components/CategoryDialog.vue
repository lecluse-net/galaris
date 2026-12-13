<template>
  <q-dialog :model-value="true" :aria-label="heading" @hide="emit('close')">
    <q-card class="galaris-dialog-card" style="width: 30rem">
      <DialogHeader :title="heading" icon="category" />
      <q-form class="galaris-dialog-form" @submit="save">
        <q-card-section class="galaris-dialog-body q-gutter-y-md">
          <div class="row items-center no-wrap q-gutter-x-sm">
            <q-btn flat round :disable="saving" :aria-label="t('project.detail.categoryIcon')" @click="picking = true">
              <LibraryIcon :icon="icon" />
              <LibraryIconPicker v-model="picking" :current-icon="icon" :busy="saving" :save="chooseIcon" />
            </q-btn>
            <q-input v-model.trim="label" class="col" autofocus outlined dense required maxlength="150"
              :readonly="saving" :label="t('project.detail.label')" />
          </div>
          <q-input v-model.trim="code" outlined dense required maxlength="60" :readonly="!!item || saving"
            :label="t('project.detail.code')" :error="duplicate" :error-message="t('project.detail.duplicateCode')" hide-bottom-space />
          <q-toggle v-if="item" v-model="archived" :disable="saving" :label="t('project.detail.archive')" />
          <div v-if="failed" role="alert" class="text-negative">{{ t('project.detail.failed') }}</div>
        </q-card-section>
        <q-card-actions align="right" class="galaris-dialog-actions">
          <q-btn v-close-popup color="primary" :disable="saving" :label="t('common.cancel')" />
          <q-btn color="primary" type="submit" :label="t('common.save')" :loading="saving" :disable="!valid" />
        </q-card-actions>
      </q-form>
    </q-card>
  </q-dialog>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { DialogHeader, LibraryIcon, LibraryIconPicker } from '@/core/util'
import { projectService, type CatalogItem } from '../service'

const { item, categories } = defineProps<{ item?: CatalogItem | null; categories: CatalogItem[] }>()
const emit = defineEmits<{ close: []; saved: [category: CatalogItem] }>()
const { t } = useI18n()
const heading = computed(() => item ? t('project.detail.categories') + ' · ' + t('project.detail.entry') : t('project.detail.newCategory'))
const label = ref(item?.label ?? ''), icon = ref(item?.icon ?? null), archived = ref(!!item?.archived_at)
const customCode = ref(item?.code)
const code = computed({
  get: () => customCode.value ?? label.value.toUpperCase().replace(/\s+/g, '_').slice(0, 60),
  set: (value: string) => { customCode.value = value },
})
const duplicate = computed(() => !item && categories.some(c => c.code === code.value))
const valid = computed(() => label.value && code.value && !duplicate.value)
const picking = ref(false), saving = ref(false), failed = ref(false)
async function chooseIcon(value: string | null) {
  icon.value = value
  return true
}
async function save() {
  if (saving.value || !valid.value) return
  saving.value = true
  failed.value = false
  const fields = { code: code.value, label: label.value, icon: icon.value }
  try {
    const { id } = await projectService.saveCatalog({
      ...fields, catalog: 'categories', id: item?.id, archived: archived.value,
    }, crypto.randomUUID())
    emit('saved', { ...fields, id, archived_at: null, is_default: false })
  } catch {
    failed.value = true
  } finally {
    saving.value = false
  }
}
</script>
