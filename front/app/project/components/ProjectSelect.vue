<template>
  <q-select :dense="!large || $q.screen.lt.md" outlined emit-value map-options option-value="id" option-label="label"
    :model-value="modelValue" :options="options" :label="large ? undefined : t('project.project')"
    :aria-label="t('project.project')"
    @update:model-value="emit('update:modelValue', $event)">
    <template v-if="$slots.append" #append><slot name="append" /></template>
    <template #selected-item="{ opt }">
      <span class="row items-center no-wrap full-width" :class="{ 'text-h6 text-weight-medium': large }">
        <LibraryIcon v-if="opt.id" :icon="opt.icon" :size="large ? '28px' : '18px'" class="q-mr-sm" />
        <span class="ellipsis">{{ opt.label }}</span>
      </span>
    </template>
    <template #option="{ itemProps, opt }">
      <q-item v-bind="itemProps">
        <q-item-section side>
          <LibraryIcon v-if="opt.id" :icon="opt.icon" />
          <q-icon v-else name="folder_copy" color="primary" />
        </q-item-section>
        <q-item-section>{{ opt.label }}</q-item-section>
      </q-item>
    </template>
  </q-select>
</template>

<script setup lang="ts">
import { useI18n } from 'vue-i18n'
import { LibraryIcon } from '@/core/util'
import type { ProjectOption } from '../service'

defineProps<{ large?: boolean; modelValue?: number; options: Pick<ProjectOption, 'id' | 'label' | 'icon'>[] }>()
const emit = defineEmits<{ 'update:modelValue': [id: number] }>()
const { t } = useI18n()
</script>
