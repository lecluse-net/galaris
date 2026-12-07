<template>
  <div>
    <div class="text-h6 q-mb-xs">{{ t('params.logs.title') }}</div>
    <div class="text-body2 text-grey-7 q-mb-lg">{{ t('params.logs.subtitle') }}</div>

    <q-banner rounded class="logs-warning q-mb-lg">
      <template #avatar>
        <q-icon name="warning_amber" color="warning" size="28px" />
      </template>
      <div class="text-weight-medium">{{ t('params.logs.warningTitle') }}</div>
      <div class="text-caption q-mt-xs">{{ t('params.logs.warningText') }}</div>
    </q-banner>

    <div class="row q-col-gutter-md items-stretch">
      <div class="col-12 col-md-4">
        <q-card flat bordered class="cleanup-card full-height">
          <q-card-section class="row items-start no-wrap q-gutter-md">
            <q-avatar color="solaire-blue-light" text-color="primary" icon="task_alt" />
            <div>
              <div class="text-subtitle1 text-weight-medium">{{ t('params.logs.work_items.title') }}</div>
              <div class="text-body2 text-grey-7 q-mt-xs">{{ t('params.logs.work_items.description') }}</div>
            </div>
          </q-card-section>
          <q-space />
          <q-card-section class="q-pt-none">
            <div class="preserved-note">
              <q-icon name="shield" color="positive" size="18px" />
              <span>{{ t('params.logs.work_items.preserved') }}</span>
            </div>
          </q-card-section>
          <q-card-actions align="right" class="cleanup-actions">
            <q-btn
              v-if="canPurgeWorkItems"

              no-caps
              color="negative"
              icon="delete_sweep"
              :label="t('params.logs.work_items.button')"
              @click="openCleanup('work_items')"
            />
          </q-card-actions>
        </q-card>
      </div>

      <div class="col-12 col-md-4">
        <q-card flat bordered class="cleanup-card full-height">
          <q-card-section class="row items-start no-wrap q-gutter-md">
            <q-avatar color="solaire-iris-light" text-color="solaire-iris" icon="psychology" />
            <div>
              <div class="text-subtitle1 text-weight-medium">{{ t('params.logs.llm.title') }}</div>
              <div class="text-body2 text-grey-7 q-mt-xs">{{ t('params.logs.llm.description') }}</div>
            </div>
          </q-card-section>
          <q-space />
          <q-card-section class="q-pt-none">
            <div class="preserved-note">
              <q-icon name="shield" color="positive" size="18px" />
              <span>{{ t('params.logs.llm.preserved') }}</span>
            </div>
          </q-card-section>
          <q-card-actions align="right" class="cleanup-actions">
            <q-btn
              v-if="canPurgeLlmCalls"

              no-caps
              color="negative"
              icon="delete_sweep"
              :label="t('params.logs.llm.button')"
              @click="openCleanup('llm')"
            />
          </q-card-actions>
        </q-card>
      </div>

      <div class="col-12 col-md-4">
        <q-card flat bordered class="cleanup-card full-height">
          <q-card-section class="row items-start no-wrap q-gutter-md">
            <q-avatar color="solaire-red-light" text-color="negative" icon="error_outline" />
            <div>
              <div class="text-subtitle1 text-weight-medium">{{ t('params.logs.incidents.title') }}</div>
              <div class="text-body2 text-grey-7 q-mt-xs">{{ t('params.logs.incidents.description') }}</div>
            </div>
          </q-card-section>
          <q-space />
          <q-card-section class="q-pt-none">
            <div class="preserved-note">
              <q-icon name="shield" color="positive" size="18px" />
              <span>{{ t('params.logs.incidents.preserved') }}</span>
            </div>
          </q-card-section>
          <q-card-actions align="right" class="cleanup-actions">
            <q-btn
              v-if="canPurgeIncidents"

              no-caps
              color="negative"
              icon="delete_sweep"
              :label="t('params.logs.incidents.button')"
              @click="openCleanup('incidents')"
            />
          </q-card-actions>
        </q-card>
      </div>
    </div>

    <q-dialog data-confirmation :model-value="cleanupTarget !== null" @update:model-value="closeDialog">
      <q-card class="cleanup-dialog galaris-dialog-card">
        <q-card-section class="galaris-dialog-title row items-center no-wrap">
          <q-icon name="warning" size="28px" />
          <span class="q-ml-sm text-h6">{{ confirmationTitle }}</span>
          <q-space />
          <q-btn v-close-popup flat round dense icon="close" :aria-label="t('common.close')" />
        </q-card-section>
        <q-card-section class="galaris-dialog-body">
          <p>{{ confirmationMessage }}</p>
          <p class="text-caption text-grey-7">{{ t('params.logs.irreversible') }}</p>
        </q-card-section>
        <q-card-actions class="galaris-dialog-actions" align="right">
          <q-btn outline  no-caps :label="t('common.cancel')" color="grey-7" v-close-popup />
          <q-btn data-autofocus
            v-if="cleanupAllowed"

            no-caps
            :label="t('params.logs.confirm')"
            color="negative"
            :loading="cleanupLoading"
            @click="confirmCleanup"
          />
        </q-card-actions>
      </q-card>
    </q-dialog>
  </div>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import { useQuasar } from 'quasar'
import { useI18n } from 'vue-i18n'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { logCleanupService } from '../services/logCleanupService'

type CleanupTarget = 'work_items' | 'llm' | 'incidents'

const { t } = useI18n()
const $q = useQuasar()
const privilegeStore = usePrivilegeStore()
const cleanupTarget = ref<CleanupTarget | null>(null)
const cleanupLoading = ref(false)
let dialogGeneration = 0

const canPurgeWorkItems = computed(() => privilegeStore.hasPrivilege(privileges.WORK_PURGE))
const canPurgeLlmCalls = computed(() => privilegeStore.hasPrivilege(privileges.LLM_CALL_PURGE))
const canPurgeIncidents = computed(() => privilegeStore.hasPrivilege(privileges.INCIDENT_PURGE))
const cleanupAllowed = computed(() => cleanupTarget.value !== null && canPurge(cleanupTarget.value))
const confirmationTitle = computed(() => cleanupTarget.value
  ? t(`params.logs.${cleanupTarget.value}.confirmTitle`)
  : '')
const confirmationMessage = computed(() => cleanupTarget.value
  ? t(`params.logs.${cleanupTarget.value}.confirmMessage`)
  : '')

function openCleanup(target: CleanupTarget): void {
  if (canPurge(target)) { dialogGeneration++; cleanupTarget.value = target }
}

function canPurge(target: CleanupTarget): boolean {
  if (target === 'work_items') return canPurgeWorkItems.value
  if (target === 'llm') return canPurgeLlmCalls.value
  return canPurgeIncidents.value
}

function closeDialog(open: boolean): void {
  if (!open) { dialogGeneration++; cleanupTarget.value = null }
}

async function confirmCleanup(): Promise<void> {
  const target = cleanupTarget.value
  if (!target || cleanupLoading.value) return
  const generation = dialogGeneration

  if (!canPurge(target)) {
    $q.notify({ type: 'negative', message: t('params.logs.denied') })
    if (generation === dialogGeneration) cleanupTarget.value = null
    return
  }

  cleanupLoading.value = true
  try {
    await logCleanupService.cleanup(target)
    $q.notify({ type: 'positive', message: t(`params.logs.${target}.success`) })
    if (generation === dialogGeneration) cleanupTarget.value = null
  } catch (error) {
    console.error(`Failed to purge ${target} logs:`, error)
    $q.notify({ type: 'negative', message: t(`params.logs.${target}.error`) })
  } finally {
    cleanupLoading.value = false
  }
}
</script>

<style scoped>
.logs-warning {
  color: var(--solaire-warning-action-text);
  border: 1px solid var(--solaire-orange-accent);
  background: var(--solaire-orange-light);
}

.cleanup-card {
  display: flex;
  min-height: 240px;
  flex-direction: column;
  border-radius: 14px;
  background: #fff;
}

.preserved-note {
  display: flex;
  gap: 7px;
  align-items: center;
  color: var(--solaire-green-accent);
  font-size: 0.76rem;
}

.cleanup-actions {
  min-height: 58px;
  gap: 12px;
  border-top: 1px solid #edf0f5;
}

.cleanup-dialog {
  width: 520px;
  max-width: 92vw;
}

body.body--dark .logs-warning {
  color: var(--solaire-orange-accent);
  border-color: var(--solaire-orange-accent);
  background: var(--solaire-orange-dark);
}

body.body--dark .cleanup-card {
  background: #1d1d1d;
}

body.body--dark .preserved-note {
  color: var(--solaire-green-accent);
}

body.body--dark .cleanup-actions {
  border-top-color: #3a3f47;
}
</style>
