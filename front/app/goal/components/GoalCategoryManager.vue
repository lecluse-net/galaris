<template>
  <q-card flat bordered>
    <q-card-section>
      <p class="text-grey-7">{{ t('goal.categories.private') }}</p>
      <q-form class="row q-col-gutter-sm items-start" @submit="createCategory">
        <div class="col-12 col-sm">
          <q-input v-model="newLabel" outlined dense maxlength="200" :label="t('goal.categories.new')" :disable="busy" />
        </div>
        <div class="col-12 col-sm-auto">
          <q-btn type="submit" color="primary" icon="add" :label="t('goal.categories.add')" :disable="busy || !newLabel.trim()" />
        </div>
      </q-form>
    </q-card-section>
    <q-banner v-if="error" class="q-mx-md q-mb-md" role="alert">
      {{ error }}
      <template #action><q-btn outline color="primary" :label="t('common.retry')" @click="load" /></template>
    </q-banner>
    <q-card-section v-if="loading" class="text-center"><q-spinner color="primary" /></q-card-section>
    <q-list v-else-if="categories.length" separator>
      <q-item v-for="category in categories" :key="category.id">
        <q-item-section>
          <q-input v-model="drafts[category.id]" outlined dense maxlength="200" :aria-label="t('goal.categories.label')" :disable="busy" @keydown.enter.prevent="save(category)" />
        </q-item-section>
        <q-item-section side>
          <div class="row no-wrap">
            <q-btn flat round color="primary" icon="save" :aria-label="t('common.save')" :disable="busy || !drafts[category.id]?.trim() || drafts[category.id]?.trim() === category.label" @click="save(category)" />
            <q-btn flat round color="negative" icon="delete" :aria-label="t('goal.delete')" :disable="busy" @click="confirmDelete(category)" />
          </div>
        </q-item-section>
      </q-item>
    </q-list>
    <q-card-section v-else-if="!error" class="text-grey-7 text-center">{{ t('goal.categories.empty') }}</q-card-section>
  </q-card>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, reactive, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { apiErrorDetail } from '@/core/api'
import { captureAdministrationAccess } from '@/core/authorize/facade'
import { showConfirmationDialog } from '@/core/util'
import { useGoalCategoryStore } from '../stores/goalCategoryStore'
import type { GoalCategory } from '../types'

const { active } = defineProps<{ active: boolean }>()
const emit = defineEmits<{ changed: [] }>()
const { t } = useI18n()
const store = useGoalCategoryStore()
const categories = computed(() => store.categories)
const drafts = reactive<Record<number, string>>({})
const newLabel = ref('')
const loading = ref(false)
const busy = ref(false)
const error = ref('')
let generation = 0
let confirmation: ReturnType<typeof showConfirmationDialog> | undefined

watch(() => active, visible => {
  if (visible && !busy.value) void load()
}, { immediate: true })
onBeforeUnmount(() => {
  generation++
  confirmation?.hide()
})

async function load(): Promise<void> {
  const request = ++generation, current = captureAdministrationAccess(store)
  loading.value = true
  error.value = ''
  try {
    await store.load()
    if (request !== generation || !current()) return
    for (const key of Object.keys(drafts)) delete drafts[Number(key)]
    for (const category of categories.value) drafts[category.id] = category.label
  } catch (caught) {
    if (request === generation && current()) error.value = apiErrorDetail(caught) || t('goal.categories.error')
  } finally {
    if (request === generation) loading.value = false
  }
}

async function mutate(action: () => Promise<unknown>): Promise<void> {
  if (busy.value) return
  const request = generation, current = captureAdministrationAccess(store)
  busy.value = true
  error.value = ''
  try {
    await action()
    if (request !== generation || !current()) return
    emit('changed')
    newLabel.value = ''
    await load()
  } catch (caught) {
    if (request === generation && current()) error.value = apiErrorDetail(caught) || t('goal.categories.error')
  } finally {
    busy.value = false
  }
}

function createCategory(): void {
  const label = newLabel.value.trim()
  if (label) void mutate(() => store.create(label))
}
function save(category: GoalCategory): void {
  const label = drafts[category.id]?.trim()
  if (label && label !== category.label) void mutate(() => store.update(category.id, label))
}
function confirmDelete(category: GoalCategory): void {
  const request = generation, current = captureAdministrationAccess(store)
  confirmation = showConfirmationDialog({ title: t('goal.categories.deleteTitle'), message: t('goal.categories.deleteConfirm', { label: category.label }), ok: t('goal.delete'), cancel: t('common.cancel'), color: 'negative' })
    .onOk(() => {
      if (active && request === generation && current()) void mutate(() => store.remove(category.id))
    })
  confirmation.onDismiss(() => { confirmation = undefined })
}
</script>
