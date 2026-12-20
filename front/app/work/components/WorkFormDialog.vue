<template>
  <q-dialog allow-focus-outside v-model="dialogOpen">
    <q-card class="work-form-dialog galaris-dialog-card">
      <DialogHeader :title="isEdit ? $t('work.form.editTitle') : $t('work.form.createTitle')" />

      <q-separator />

      <q-card-section class="galaris-dialog-body">
        <q-form @submit="onSubmit()" class="q-gutter-y-md">
          <q-input
            v-model="form.label"
            :label="$t('work.form.label')"
            filled
            :rules="[val => !!val || $t('work.form.labelRequired')]"
            maxlength="400"
            counter
            hide-bottom-space
          />

          <AgentSelect
            :model-value="form.agent_id ?? null"
            @update:model-value="value => form.agent_id = value ?? undefined"
            :load-agents="false"
            :use-remembered="!initial"
            :label="$t('work.form.assignedAgent')"
            filled
            emit-value
            map-options
            clearable
          />

          <RichTextEditor v-model="form.objective" toolbar-mode="simple" :aria-label="$t('work.form.objective')" />

          <div class="row q-col-gutter-md q-mt-none">
            <div class="col-6">
              <q-select
                v-model="form.forced_route"
                :options="routeOptions"
                :label="$t('work.form.forcedRoute')"
                :hint="$t('work.form.forcedHint')"
                filled
                emit-value
                map-options
              />
            </div>
            <div class="col-6">
              <q-select
                v-model="form.forced_effort"
                :options="effortOptions"
                :label="$t('work.form.forcedEffort')"
                :hint="$t('work.form.forcedHint')"
                filled
                emit-value
                map-options
              />
            </div>
          </div>

        </q-form>
      </q-card-section>

      <q-card-actions align="right" class="galaris-dialog-actions">
        <!-- eslint-disable-next-line galaris/ui-conventions -- Restore the borderless work-form cancellation. -->
        <q-btn flat :label="$t('common.cancel')" color="grey" v-close-popup />
        <q-btn
          v-if="canEdit && !isEdit"
          outline
          color="solaire-green"
          icon="play_arrow"
          :label="$t('work.form.createAndRun')"
          :disable="!!initial && !form.agent_id"
          :loading="loading"
          @click="onSubmit(true)"
        />
        <q-btn v-if="canEdit" :disable="!!initial && !form.agent_id" :label="isEdit ? $t('common.edit') : $t('common.create')" color="primary" :loading="loading" @click="onSubmit()" />
      </q-card-actions>
    </q-card>
  </q-dialog>
</template>

<script setup lang="ts">
import { DialogHeader, RichTextEditor } from '@/core/util'
import { ref, computed, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import type { Work, WorkCreate, WorkUpdate, ForcedRoute, Effort } from '../types'
import { AgentSelect } from '@/app/agent'

interface FormData {
  label: string
  agent_id?: number
  objective: string
  forced_route: ForcedRoute | null
  forced_effort: Effort | null
}

const props = defineProps<{
  modelValue: boolean
  initial?: { label: string; objective: string; agent_id?: number }
  work?: Work | null
  loading?: boolean
}>()

const emit = defineEmits<{
  'update:modelValue': [value: boolean]
  'submit': [data: WorkCreate | WorkUpdate, options?: { runAfterCreate?: boolean }]
}>()

const dialogOpen = computed({
  get: () => props.modelValue,
  set: (val) => emit('update:modelValue', val)
})

const isEdit = computed(() => !!props.work)

const defaultForm: FormData = {
  label: '',
  agent_id: undefined,
  objective: '',
  ...props.initial,
  forced_route: null,
  forced_effort: null
}

const form = ref<FormData>({ ...defaultForm })
const { t } = useI18n()
const privilegeStore = usePrivilegeStore()
const canEdit = computed(() => privilegeStore.hasPrivilege(privileges.WORK_EDIT))

const routeOptions = computed(() => [
  { label: t('work.form.auto'), value: null },
  { label: t('work.form.routeExec'), value: 'EXEC' },
  { label: t('work.form.routePlan'), value: 'PLAN' }
])

const effortOptions = computed(() => [
  { label: t('work.form.auto'), value: null },
  { label: t('work.dispatch.effortLevels.standard'), value: 'standard' },
  { label: t('work.dispatch.effortLevels.high'), value: 'high' }
])

watch(() => props.work, (work) => {
  if (work) {
    form.value = {
      label: work.label,
      agent_id: work.agent_id,
      objective: work.objective || '',
      forced_route: work.forced_route ?? null,
      forced_effort: work.forced_effort ?? null
    }
  } else {
    form.value = { ...defaultForm }
  }
}, { immediate: true })

watch(() => props.modelValue, (open) => {
  if (open && !props.work) {
    form.value = { ...defaultForm }
  }
})

function onSubmit(runAfterCreate = false) {
  if (!form.value.label.trim() || (props.initial && !form.value.agent_id)) return

  const data: WorkCreate | WorkUpdate = {
    ...(isEdit.value && props.work ? { expected_revision: props.work.revision } : {}),
    label: form.value.label.trim(),
    agent_id: form.value.agent_id || undefined,
    objective: form.value.objective.trim() || undefined,
    // Explicit null returns to automatic routing and clears the backend override.
    forced_route: form.value.forced_route,
    forced_effort: form.value.forced_effort,
    // New work_items start human-paused unless they are run immediately. The backend derives
    // the "user" pause reason from paused.
    status: isEdit.value ? undefined : 'CREATE',
    paused: isEdit.value ? undefined : !runAfterCreate,
  }

  emit('submit', data, { runAfterCreate })
}
</script>

<style scoped>
.work-form-dialog {
  width: min(720px, calc(100vw - 32px));
  max-width: 720px;
}
</style>
