<template>
  <q-dialog v-model="open">
    <q-card class="category-dialog galaris-dialog-card">
      <q-toolbar class="galaris-dialog-title bg-primary text-white">
        <q-toolbar-title>{{ t('skills.categories.manageTitle') }}</q-toolbar-title>
        <q-btn
          v-close-popup
          flat
          round
          dense
          icon="close"
          :aria-label="t('skills.cancel')"
        />
      </q-toolbar>

      <div class="galaris-dialog-body">
        <q-card-section>
          <div class="row q-col-gutter-sm items-start">
            <div class="col">
              <q-input
                v-model="newLabel"
                outlined
                dense
                :label="t('skills.categories.newLabel')"
                @keydown.enter.prevent="createCategory"
              />
            </div>
            <div class="col-auto">
              <q-btn
                color="primary"
                icon="add"
                :label="t('skills.categories.create')"
                :disable="!newLabel.trim()"
                @click="createCategory"
              />
            </div>
          </div>
        </q-card-section>

        <q-separator />

        <q-list v-if="store.categories.length" separator class="category-list scroll">
          <q-item v-for="category in store.categories" :key="category.id">
            <q-item-section>
              <q-input
                :model-value="draftLabels[category.id] ?? category.label"
                @update:model-value="draftLabels[category.id] = String($event ?? '')"
                dense
                borderless
                :aria-label="t('skills.categories.label')"
                @keydown.enter.prevent="saveCategory(category)"
              />
              <q-item-label caption>
                {{ t('skills.categories.skillCount', { count: category.skill_count }) }}
              </q-item-label>
            </q-item-section>
            <q-item-section side>
              <div class="row no-wrap q-gutter-xs">
                <q-btn :aria-label="t('skills.save')"
                  flat
                  round
                  color="primary"
                  icon="save"
                  :disable="!canSave(category)"
                  @click="saveCategory(category)"
                >
                  <q-tooltip>{{ t('skills.save') }}</q-tooltip>
                </q-btn>
                <q-btn :aria-label="t('skills.delete')"
                  flat
                  round
                  color="negative"
                  icon="delete"
                  @click="categoryToDelete = category"
                >
                  <q-tooltip>{{ t('skills.delete') }}</q-tooltip>
                </q-btn>
              </div>
            </q-item-section>
          </q-item>
        </q-list>
        <q-card-section v-else class="text-grey-7 text-center">
          {{ t('skills.categories.empty') }}
        </q-card-section>
      </div>

      <q-separator />
      <q-card-actions class="galaris-dialog-actions" align="right">
        <q-btn outline color="primary"  :label="t('skills.categories.close')" v-close-popup />
      </q-card-actions>
    </q-card>
  </q-dialog>

  <q-dialog data-confirmation :model-value="categoryToDelete !== null" @hide="categoryToDelete = null">
    <q-card class="galaris-dialog-card" style="width: 520px; max-width: 95vw">
      <q-toolbar class="galaris-dialog-title bg-primary text-white">
        <q-toolbar-title>{{ t('skills.categories.deleteTitle') }}</q-toolbar-title>
        <q-btn
          v-close-popup
          flat
          round
          dense
          icon="close"
          :aria-label="t('skills.cancel')"
        />
      </q-toolbar>
      <q-card-section class="galaris-dialog-body">
        {{ t('skills.categories.deleteConfirm', { label: categoryToDelete?.label || '' }) }}
      </q-card-section>
      <q-card-actions class="galaris-dialog-actions" align="right">
        <q-btn outline color="primary"  :label="t('skills.cancel')" v-close-popup />
        <q-btn data-autofocus
          color="negative"
          :label="t('skills.delete')"
          @click="deleteCategory"
        />
      </q-card-actions>
    </q-card>
  </q-dialog>
</template>

<script setup lang="ts">
import { reactive, ref, watch } from 'vue'
import { useQuasar } from 'quasar'
import { useI18n } from 'vue-i18n'

import type { SkillCategory } from '../services/skillService'
import { captureAccess, useSkillStore } from '../stores/skillStore'

const open = defineModel<boolean>({ default: false })
const $q = useQuasar()
const { t } = useI18n()
const store = useSkillStore()
const newLabel = ref('')
const draftLabels = reactive<Record<number, string>>({})
const categoryToDelete = ref<SkillCategory | null>(null)

watch(() => store.accessRevision, () => {
  categoryToDelete.value = null
  newLabel.value = ''
  for (const key of Object.keys(draftLabels)) delete draftLabels[Number(key)]
})

function canSave(category: SkillCategory): boolean {
  const label = draftLabels[category.id]?.trim() || ''
  return Boolean(label) && label !== category.label
}

async function createCategory(): Promise<void> {
  const label = newLabel.value.trim()
  if (!label) return
  const current = captureAccess(store)
  try {
    await store.createCategory(label)
    if (!current()) return
    if (newLabel.value.trim() === label) newLabel.value = ''
    $q.notify({ type: 'positive', message: t('skills.categories.created') })
  } catch (error) {
    if (!current()) return
    console.error('Error creating skill category:', error)
    $q.notify({ type: 'negative', message: t('skills.categories.error') })
  }
}

async function saveCategory(category: SkillCategory): Promise<void> {
  const label = draftLabels[category.id]?.trim() || ''
  if (!label || label === category.label) return
  const current = captureAccess(store)
  try {
    await store.updateCategory(category.id, label)
    if (!current()) return
    if (draftLabels[category.id]?.trim() === label) delete draftLabels[category.id]
    $q.notify({ type: 'positive', message: t('skills.categories.updated') })
  } catch (error) {
    if (!current()) return
    console.error('Error updating skill category:', error)
    if (draftLabels[category.id]?.trim() === label) delete draftLabels[category.id]
    $q.notify({ type: 'negative', message: t('skills.categories.error') })
  }
}

async function deleteCategory(): Promise<void> {
  const category = categoryToDelete.value
  if (!category) return
  const current = captureAccess(store)
  try {
    await store.deleteCategory(category.id)
    if (!current()) return
    delete draftLabels[category.id]
    if (categoryToDelete.value === category) categoryToDelete.value = null
    $q.notify({ type: 'positive', message: t('skills.categories.deleted') })
  } catch (error) {
    if (!current()) return
    console.error('Error deleting skill category:', error)
    $q.notify({ type: 'negative', message: t('skills.categories.error') })
  }
}
</script>

<style scoped>
.category-dialog {
  width: 680px;
  max-width: 95vw;
}

.category-list {
  max-height: 55vh;
}
</style>
