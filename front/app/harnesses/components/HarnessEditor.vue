<template>
  <div class="harness-detail">
    <PageHeader v-if="!embedded" :icon="providerIcon"
      :title="isNew ? t('harnesses.catalog.addApi') : form.name"
      :description="t('harnesses.catalog.detailHint')"
    />

    <q-card flat :bordered="!embedded" class="harness-detail__card">
      <div v-if="loading" class="row justify-center q-pa-xl">
        <q-spinner color="primary" size="42px" />
      </div>

      <q-banner v-else-if="loadFailed" role="alert">
        {{ t('harnesses.catalog.loadError') }}
        <template #action><q-btn outline color="primary"  :label="t('common.retry')" @click="load" /></template>
      </q-banner>
      <q-form v-else :id="formId" class="q-pa-lg q-gutter-lg" @submit.prevent="save">
        <div class="row items-center q-gutter-sm">
          <q-icon :name="providerIcon" color="primary" size="32px" />
          <div class="text-h6">{{ providerLabel }}</div>
          <q-badge rounded color="primary" label="API" />
        </div>

        <q-input
          v-model="form.name"
          filled
          :label="t('harnesses.catalog.name')"
          :readonly="!canEdit || busy"
          :rules="[requiredRule]"
        />

        <div>
          <q-toggle
            :model-value="form.enabled"
            color="positive"
            :disable="!canEdit || busy"
            :label="t('harnesses.catalog.enabled')"
            @update:model-value="requestEnabledChange"
          />
          <div class="text-caption text-grey-7 q-mt-sm">
            {{ t('harnesses.catalog.enabledHint') }}
          </div>
        </div>

          <div>
            <q-toggle :model-value="form.settings.streams_ai_messages !== false" :disable="!canEdit || busy"
              :label="t('harnesses.catalog.streamsAiMessages')"
              @update:model-value="form.settings.streams_ai_messages = $event" />
            <div class="text-caption">{{ t('harnesses.catalog.streamsAiMessagesHint') }}</div>
          </div>
          <q-separator />
          <div>
            <div class="text-subtitle1 text-weight-medium">
              {{ t('harnesses.catalog.connectionTitle') }}
            </div>
            <div class="text-caption text-grey-7">
              {{ t('harnesses.catalog.connectionHint') }}
            </div>
          </div>

          <q-input
            v-model="form.base_url"
            filled
            :readonly="!canEdit || busy"
            :label="t('harnesses.catalog.baseUrl')"
            :rules="[requiredRule]"
            @update:model-value="connectionTested = false"
          />
          <q-input
            v-model="form.token"
            filled
            :readonly="!canEdit || busy"
            :type="showToken ? 'text' : 'password'"
            :label="t('harnesses.catalog.token')"
            :hint="tokenConfigured && !form.token
              ? t('harnesses.catalog.tokenRetained')
              : undefined"
            @update:model-value="connectionTested = false"
          >
            <template #append>
              <q-icon
                :name="showToken ? 'visibility_off' : 'visibility'"
                class="cursor-pointer"
                @click="showToken = !showToken"
              />
            </template>
          </q-input>

          <div class="row items-center q-gutter-md">
            <q-btn
              outline
              color="primary"
              icon="network_check"
              :label="t('harnesses.catalog.testConnection')"
              :loading="testing"
              :disable="!canEdit || busy || !form.base_url.trim()"
              @click="testConnection"
            />
            <q-chip
              v-if="connectionTested"
              color="positive"
              text-color="white"
              icon="check_circle"
            >
              {{ t('harnesses.catalog.connectionOk') }}
            </q-chip>
          </div>

          <q-select
            v-model="form.model"
            :options="modelOptions"
            filled
            clearable
            :readonly="!canEdit || busy"
            :disable="!modelOptions.length"
            :label="t('harnesses.catalog.model')"
            :hint="modelOptions.length
              ? t('harnesses.catalog.modelHint')
              : t('harnesses.catalog.testFirst')"
            :rules="[requiredRule]"
          />
        <q-banner v-if="entry?.last_error" rounded class="bg-solaire-red-light text-negative">
          {{ entry.last_error }}
        </q-banner>

        <Teleport :to="footerTarget ?? 'body'" :disabled="!embedded || !footerTarget">
          <component :is="embedded ? QCardActions : 'div'" :align="embedded ? 'right' : undefined"
            :class="embedded ? 'galaris-dialog-actions' : 'row items-center q-gutter-sm'">
            <q-space v-if="!embedded" />
            <q-btn v-if="embedded" outline color="primary" :label="t('common.cancel')" @click="emit('close')" />
            <q-btn v-if="!isNew && canEdit" color="negative" icon="delete"
              :label="t('harnesses.catalog.delete')" :disable="busy" @click="deleteDialog = true" />
            <q-btn v-if="canEdit" :form="formId" type="submit" color="primary" icon="save"
              :label="t('common.save')" :loading="saving" :disable="!canSave || busy" />
          </component>
        </Teleport>
      </q-form>
    </q-card>

    <q-dialog data-confirmation v-model="disableDialog">
      <q-card class="harness-detail__confirm galaris-dialog-card">
        <DialogHeader :title="t('harnesses.catalog.disableTitle')" :close-label="t('common.close')" />
        <q-card-section class="galaris-dialog-body">
          {{ t('harnesses.catalog.disableConfirm', {
            name: form.name,
            count: entry?.assigned_agents ?? 0,
          }) }}
        </q-card-section>
        <q-card-actions align="right" class="galaris-dialog-actions">
          <q-btn outline v-close-popup  color="grey-7" :label="t('common.cancel')" />
          <q-btn data-autofocus
            color="warning"
            :label="t('harnesses.catalog.disable')"
            :loading="activationBusy"
            @click="confirmDisable"
          />
        </q-card-actions>
      </q-card>
    </q-dialog>

    <q-dialog data-confirmation v-model="deleteDialog">
      <q-card class="harness-detail__confirm galaris-dialog-card">
        <DialogHeader :title="t('harnesses.catalog.deleteTitle')" :close-label="t('common.close')" />
        <q-card-section class="galaris-dialog-body">
          {{ t('harnesses.catalog.deleteConfirm', {
            name: form.name,
            count: entry?.assigned_agents ?? 0,
          }) }}
        </q-card-section>
        <q-card-actions align="right" class="galaris-dialog-actions">
          <q-btn outline v-close-popup  color="grey-7" :label="t('common.cancel')" />
          <q-btn data-autofocus
            color="negative"
            :label="t('common.delete')"
            :loading="deleting"
            @click="remove"
          />
        </q-card-actions>
      </q-card>
    </q-dialog>
    <div v-if="!embedded" class="q-mt-md">
      <q-btn outline  color="primary" icon="arrow_back" :label="t('common.back')" :to="'/params/harnesses?tab=external'" />
    </div>
  </div>
</template>

<script setup lang="ts">
import { DialogHeader } from '@/core/util'
import { computed, onBeforeUnmount, reactive, ref, useId, watch } from 'vue'
import { QCardActions, useQuasar } from 'quasar'
import { useI18n } from 'vue-i18n'
import { useRoute, useRouter } from 'vue-router'

import { privileges, usePrivilegeStore } from '@/core/authorize'
import { PageHeader } from '@/core/util'
import { isCatalogueAccessDenied } from '@/core/util/facade'
import { harnessBrand } from '../branding'
import {
  harnessService,
  type HarnessCatalogEntry,
  type HarnessCatalogUpdate,
} from '../services/harnessService'
import { useHarnessCatalogueStore } from '../stores/harnessCatalogueStore'
import { onHarnessDraftReset } from './useHarnessProjection'

const props = defineProps<{ harnessId?: string; embedded?: boolean; footerTarget?: HTMLElement | null }>()
const formId = useId()
const emit = defineEmits<{
  close: []
  done: []
  mutation: [completion: Promise<HarnessCatalogEntry | string>]
}>()
const route = useRoute()
const router = useRouter()
const $q = useQuasar()
const { t } = useI18n()
const catalogue = useHarnessCatalogueStore()
const privilegeStore = usePrivilegeStore()
const canRead = computed(() => privilegeStore.hasPrivilege(privileges.HARNESS_CONFIG_ACCESS)
  || privilegeStore.hasPrivilege(privileges.HARNESS_CONFIG_EDIT))
const canEdit = computed(() => privilegeStore.hasPrivilege(privileges.HARNESS_CONFIG_EDIT)
  && (isNew.value || privilegeStore.hasPrivilege(privileges.AGENT_MANAGE_ALL)))
const harnessId = computed(() => props.harnessId ?? String(route.params.id ?? ''))
const isNew = computed(() => harnessId.value === 'new')
const persistedHarnessId = computed(() => entry.value?.id ?? harnessId.value)
const loading = ref(false)
const loadFailed = ref(false)
const saving = ref(false)
const testing = ref(false)
const deleting = ref(false)
const activationBusy = ref(false)
const busy = computed(() => saving.value || testing.value || deleting.value || activationBusy.value)
const disableDialog = ref(false)
const deleteDialog = ref(false)
const connectionTested = ref(false)
const showToken = ref(false)
const tokenConfigured = ref(false)
const modelOptions = ref<string[]>([])
const entry = ref<HarnessCatalogEntry | null>(null)
const form = reactive({
  name: '',
  enabled: false,
  base_url: '',
  token: '',
  model: null as string | null,
  settings: {} as Record<string, unknown>,
})
const providerLabel = computed(() => entry.value?.provider_label ?? 'OpenAI Messages')
const providerIcon = computed(() => harnessBrand(
  entry.value?.provider_code ?? 'openai_messages',
).icon)
const canSave = computed(() => (
  form.name.trim().length > 0
  && form.base_url.trim().length > 0 && Boolean(form.model)
))

function requiredRule(value: string | null): true | string {
  return Boolean(value?.trim()) || t('harnesses.catalog.required')
}

function errorDetail(error: unknown, fallback: string): string {
  return (error as { response?: { data?: { detail?: string } } }).response?.data?.detail
    ?? fallback
}

function applyEntry(data: HarnessCatalogEntry, keepDraft = false): void {
  entry.value = data
  form.enabled = data.enabled
  tokenConfigured.value = data.token_configured
  if (keepDraft) return
  form.name = data.name
  form.base_url = data.base_url ?? ''
  form.model = data.model
  form.settings = { ...data.settings }
  modelOptions.value = data.model ? [data.model] : []
}

let loadRevision = 0
let loaded: { id: string; access: number; keepDraft: boolean } | undefined
let entryRequest: AbortController | undefined

function resetForm(keepDraft = false) {
  entry.value = null
  if (!keepDraft) Object.assign(form, { name: '', enabled: false, base_url: '', token: '', model: null, settings: {} })
  tokenConfigured.value = false
  showToken.value = false
  connectionTested.value = false
  modelOptions.value = keepDraft && form.model ? [form.model] : []
  disableDialog.value = false
  deleteDialog.value = false
  loading.value = false
  loadFailed.value = false
  saving.value = false
  testing.value = false
  deleting.value = false
  activationBusy.value = false
}

onHarnessDraftReset(() => {
  loadRevision++
  entryRequest?.abort()
  loaded = undefined
  resetForm()
}, () => isNew.value)

async function load(): Promise<void> {
  const revision = ++loadRevision
  entryRequest?.abort()
  const id = harnessId.value
  const previous = entry.value
  // Another refresh or retry may start before the first re-read has an entry.
  const dirty = previous ? Boolean(
    form.name !== previous.name || form.token || form.base_url !== (previous.base_url ?? '')
    || form.model !== previous.model || form.settings.streams_ai_messages !== previous.settings.streams_ai_messages
  ) : loaded?.keepDraft === true
  const keepDraft = loaded?.id === id && canEdit.value && (isNew.value || dirty)
  loaded = { id, access: catalogue.accessRevision, keepDraft }
  resetForm(keepDraft)
  if (!canRead.value || (isNew.value && !canEdit.value)) {
    loaded = undefined
    loadFailed.value = true
    return
  }
  if (isNew.value) {
    if (!keepDraft) form.name = t('harnesses.catalog.defaultApiName')
    return
  }
  loading.value = true
  const request = entryRequest = new AbortController()
  try {
    const response = await harnessService.catalogEntry(id, request.signal)
    if (revision !== loadRevision) return
    applyEntry(response.data, keepDraft)
  } catch (error: unknown) {
    if (revision !== loadRevision) return
    if (isCatalogueAccessDenied(error)) {
      loaded = undefined
      resetForm()
    }
    $q.notify({
      type: 'negative',
      message: errorDetail(error, t('harnesses.catalog.loadError')),
    })
    if (props.embedded) loadFailed.value = true
    else await router.replace('/params/harnesses?tab=external')
  } finally {
    if (entryRequest === request) entryRequest = undefined
    if (revision === loadRevision) loading.value = false
  }
}

async function testConnection(): Promise<void> {
  if (!canEdit.value || busy.value) return
  const revision = loadRevision
  const address = form.base_url
  const token = form.token
  testing.value = true
  connectionTested.value = false
  try {
    const data = (await harnessService.probe({
      harness_id: isNew.value ? undefined : persistedHarnessId.value,
      base_url: form.base_url.trim(),
      token: form.token.trim() || undefined,
    })).data
    if (revision !== loadRevision || form.base_url !== address || form.token !== token) return
    form.base_url = data.base_url
    modelOptions.value = data.models
    if (!form.model || !data.models.includes(form.model)) {
      form.model = data.models[0] ?? null
    }
    connectionTested.value = true
    $q.notify({ type: 'positive', message: t('harnesses.catalog.connectionOk') })
  } catch (error: unknown) {
    if (revision !== loadRevision) return
    $q.notify({
      type: 'negative',
      message: errorDetail(error, t('harnesses.catalog.connectionError')),
    })
  } finally {
    if (revision === loadRevision) testing.value = false
  }
}

function persistedUpdate(enabled: boolean): HarnessCatalogUpdate | null {
  if (!entry.value) return null
  return {
    name: entry.value.name,
    enabled,
    base_url: entry.value.base_url,
    model: entry.value.model,
    settings: entry.value.settings,
  }
}

async function persistEnabled(enabled: boolean): Promise<void> {
  if (!canEdit.value || busy.value) return
  const payload = persistedUpdate(enabled)
  if (!payload) return
  const revision = loadRevision
  activationBusy.value = true
  try {
    const operation = catalogue.update(persistedHarnessId.value, payload)
    emit('mutation', operation)
    const updated = await operation
    if (revision !== loadRevision) return
    // Activation must not erase unsaved connection edits.
    entry.value = updated
    form.enabled = updated.enabled
    $q.notify({
      type: 'positive',
      message: t(enabled
        ? 'harnesses.catalog.activated'
        : 'harnesses.catalog.deactivated'),
    })
  } catch (error: unknown) {
    if (revision !== loadRevision) return
    $q.notify({
      type: 'negative',
      message: errorDetail(error, t('harnesses.catalog.activationError')),
    })
  } finally {
    if (revision === loadRevision) activationBusy.value = false
  }
}

function requestEnabledChange(enabled: boolean): void {
  if (!canEdit.value || busy.value) return
  if (isNew.value) {
    form.enabled = enabled
  } else if (enabled) {
    void persistEnabled(true)
  } else {
    disableDialog.value = true
  }
}

async function confirmDisable(): Promise<void> {
  const revision = loadRevision
  await persistEnabled(false)
  if (revision === loadRevision) disableDialog.value = false
}

async function save(): Promise<void> {
  if (!canEdit.value || !canSave.value || busy.value) return
  const revision = loadRevision
  saving.value = true
  try {
    const payload: HarnessCatalogUpdate = {
      name: form.name.trim(),
      enabled: form.enabled,
      base_url: form.base_url.trim(),
      token: form.token.trim() || undefined,
      model: form.model,
      settings: form.settings,
    }
    if (isNew.value) {
      const operation = catalogue.create({
        provider_code: 'openai_messages',
        ...payload,
      })
      emit('mutation', operation)
      const created = await operation
      if (revision !== loadRevision) return
      applyEntry(created)
      $q.notify({ type: 'positive', message: t('harnesses.catalog.added') })
      if (!props.embedded) await router.replace(`/harnesses/${created.id}`)
    } else {
      const operation = catalogue.update(persistedHarnessId.value, payload)
      emit('mutation', operation)
      const updated = await operation
      if (revision !== loadRevision) return
      applyEntry(updated)
      form.token = ''
      $q.notify({ type: 'positive', message: t('harnesses.catalog.saved') })
    }
    emit('done')
  } catch (error: unknown) {
    if (revision !== loadRevision) return
    $q.notify({
      type: 'negative',
      message: errorDetail(error, t('harnesses.catalog.saveError')),
    })
  } finally {
    if (revision === loadRevision) saving.value = false
  }
}

async function remove(): Promise<void> {
  if (isNew.value || !canEdit.value || busy.value) return
  const revision = loadRevision
  const id = persistedHarnessId.value
  deleting.value = true
  try {
    const operation = catalogue.remove(id).then(() => id)
    emit('mutation', operation)
    await operation
    if (revision !== loadRevision) return
    $q.notify({ type: 'positive', message: t('harnesses.catalog.deleted') })
    if (props.embedded) emit('done')
    else await router.replace('/params/harnesses?tab=external')
  } catch (error: unknown) {
    if (revision !== loadRevision) return
    $q.notify({
      type: 'negative',
      message: errorDetail(error, t('harnesses.catalog.deleteError')),
    })
  } finally {
    if (revision === loadRevision) {
      deleting.value = false
      deleteDialog.value = false
    }
  }
}

watch(() => catalogue.accessRevision, () => { loadRevision++ }, { flush: 'sync' })
watch([harnessId, () => catalogue.accessRevision, () => privilegeStore.loading], ([id, access, pending]) => {
  if (!pending && (loaded?.id !== id || loaded.access !== access)) void load()
}, { immediate: true })
onBeforeUnmount(() => { loadRevision++; entryRequest?.abort() })
</script>

<style scoped>
.harness-detail { min-width: 0; }
.harness-detail__card { max-width: 1280px; }
.harness-detail__confirm { width: 580px; max-width: 92vw; }
</style>
