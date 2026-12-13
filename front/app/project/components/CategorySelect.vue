<template>
  <q-select v-bind="$attrs" :model-value="value" outlined dense clearable emit-value map-options :readonly="readonly"
    :options="options" option-label="label" option-value="id" option-disable="disabled"
    :label="t('project.category')" @update:model-value="select">
    <template #option="{ opt, itemProps }">
      <q-item v-bind="itemProps" :class="{ 'text-primary': !opt.id }">
        <q-item-section side>
          <LibraryIcon v-if="opt.id" :icon="opt.icon" />
          <q-icon v-else name="add" color="primary" />
        </q-item-section>
        <q-item-section>{{ opt.label }}</q-item-section>
      </q-item>
    </template>
    <template #prepend v-if="selected"><LibraryIcon :icon="selected.icon" size="20px" /></template>
  </q-select>
  <CategoryDialog v-if="creating" :categories="items" @close="creating = false" @saved="created" />
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { LibraryIcon } from '@/core/util'
import type { CatalogItem } from '../service'
import CategoryDialog from './CategoryDialog.vue'

defineOptions({ inheritAttrs: false })
const { categories, filter, readonly } = defineProps<{ categories: CatalogItem[]; filter?: boolean; readonly?: boolean }>()
const value = defineModel<number | null>()
const { t } = useI18n()
const access = usePrivilegeStore()
const creating = ref(false)
const added = ref<CatalogItem[]>([])
const items = computed(() => [...categories, ...added.value.filter(item => !categories.some(c => c.id === item.id))])
const selected = computed(() => items.value.find(c => c.id === value.value))
const options = computed(() => [
  ...(access.hasPrivilege(privileges.PROJECT_CONFIG_EDIT) ? [{ id: 0, label: t('project.detail.newCategory') }] : []),
  ...items.value.map(item => ({ ...item, disabled: !filter && !!item.archived_at })),
])
function select(id: number | null) {
  if (id === 0) creating.value = true
  else value.value = id
}
function created(item: CatalogItem) {
  creating.value = false
  added.value.push(item)
  value.value = item.id
}
</script>
