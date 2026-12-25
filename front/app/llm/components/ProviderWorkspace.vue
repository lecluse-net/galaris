<template>
  <div class="provider-workspace-container">
    <q-card flat bordered class="provider-workspace overflow-hidden">
      <div class="provider-workspace-grid">
        <ProviderListPanel
          :items="store.catalogItems"
          :selected-key="selectedKey"
          :loading="initialLoading"
          @select="selectedKey = $event"
          @add="customDialog = true"
        />

        <ProviderConfigPanel
          v-model:adding-chat-gpt="addingChatGpt"
          :item="configurationItem"
          :detail="selectedDetail"
          :saving="saving || chatGptAssignmentSaving"
          :testing="testing"
          :oauth-loading="oauthLoading"
          :chat-gpt-connections-refreshing="chatGptConnectionsRefreshing"
          :chat-gpt-limit-saving="chatGptLimitSaving"
          :chat-gpt-removing="chatGptRemoving"
          :test-result="testResult"
          :users="store.providerUsers"
          @save="saveProvider"
          @auto-save="saveProvider($event, true)"
          @change="configurationChanged"
          @test="testProvider"
          @connect-oauth="connectOauth"
          @disconnect-oauth="disconnectOauth"
          @refresh-chatgpt-connections="refreshChatGptConnections"
          @save-chatgpt-limit="saveChatGptLimit"
          @save-chatgpt-assignment="saveChatGptAssignment"
          @stage-chatgpt-oauth="stageChatGptOauth"
          @delegate-chatgpt-oauth="delegateChatGptOauth"
          @set-chatgpt-active="setChatGptActive"
          @remove-chatgpt-connection="removeChatGptConnection"
          @delete="deleteDialog = true"
        />

        <ProviderModelsPanel
          :item="selectedItem"
          :capability="selectedCapability"
          :models="models"
          :configured-llms="store.llms"
          :loading="loadingModels"
          :managing="managingModel"
          :error="modelError"
          @refresh="loadModels(true)"
          @update:capability="changeCapability"
          @create-llm="createLlm"
          @pull="pullModel"
          @delete-model="deleteModel"
        />
      </div>
    </q-card>

    <CustomProviderDialog
      v-model="customDialog"
      :saving="savingCustom"
      @create="createCustomProvider"
    />

    <ProviderDeviceDialog ref="deviceDialog" @connected="oauthConnected" />

    <q-dialog data-confirmation v-model="deleteDialog">
      <q-card class="galaris-dialog-card" style="width: 480px; max-width: 92vw">
        <DialogHeader :title="t('common.confirm')" :close-label="$t('common.close')" />
        <q-card-section class="galaris-dialog-body">
          {{ t('llm.confirmDeleteProvider', { name: selectedItem?.display_name }) }}
        </q-card-section>
        <q-card-actions class="galaris-dialog-actions" align="right">
          <q-btn outline color="primary" v-close-popup  :label="t('common.cancel')" />
          <q-btn data-autofocus v-if="canEdit" color="negative" :label="t('common.delete')" :loading="saving" @click="deleteCustomProvider" />
        </q-card-actions>
      </q-card>
    </q-dialog>
  </div>
</template>

<script setup lang="ts">
import { DialogHeader } from '@/core/util'
import { computed, onUnmounted, ref, useTemplateRef, watch } from 'vue'
import { useQuasar } from 'quasar'
import { useI18n } from 'vue-i18n'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import ProviderListPanel from './ProviderListPanel.vue'
import ProviderConfigPanel from './ProviderConfigPanel.vue'
import ProviderDeviceDialog from './ProviderDeviceDialog.vue'
import ProviderModelsPanel from './ProviderModelsPanel.vue'
import CustomProviderDialog from './CustomProviderDialog.vue'
import { useLLMProviderStore } from '../stores/llmProviderStore'
import { captureLlmAccess, useLlmCatalogues } from '../stores/catalogues'
import llmProviderService from '../services/llmProviderService'
import type {
  LLMModelInfo,
  LLMProvider,
  LLMProviderCreate,
  LLMProviderTestResponse,
  ProviderCatalogItem,
} from '../services/llmProviderService'
import { providerResourceCategories, providerResourceCapability, type ProviderConfigurationDraft, type ProviderResourceCategory } from '../providerUi'

const emit = defineEmits<{
  'create-llm': [payload: { providerId: number; model: LLMModelInfo }]
}>()

const store = useLLMProviderStore()
const privilegeStore = usePrivilegeStore()
const canEdit = computed(() => privilegeStore.hasPrivilege(privileges.LLM_PROVIDER_EDIT))
const canReadProviders = computed(() => canEdit.value || privilegeStore.hasPrivilege(privileges.LLM_PROVIDER_ACCESS))
const canReadModels = computed(() => privilegeStore.hasAnyPrivilege([privileges.LLM_MODEL_ACCESS, privileges.LLM_MODEL_EDIT, privileges.LLM_PROFILE_ACCESS, privileges.LLM_PROFILE_EDIT]))
const $q = useQuasar()
const { t } = useI18n()

const selectedKey = ref<string | null>(null)
const selectedDetail = ref<LLMProvider | null>(null)
const models = ref<LLMModelInfo[]>([])
const selectedCapability = ref<ProviderResourceCategory>('chat')
const modelError = ref<string | null>(null)
const initialLoading = ref(true)
const loadingModels = ref(false)
const saving = ref(false)
const testing = ref(false)
const testResult = ref<LLMProviderTestResponse | null>(null)
const customDialog = ref(false)
const savingCustom = ref(false)
const deleteDialog = ref(false)
const managingModel = ref(false)
const oauthLoading = ref(false)
const chatGptConnectionsRefreshing = ref(false)
const chatGptLimitSaving = ref(false)
const chatGptAssignmentSaving = ref(false)
const chatGptRemoving = ref(false)
const addingChatGpt = ref(false)
const deviceDialog = useTemplateRef('deviceDialog')
let selectionGeneration = 0
let detailRequest: AbortController | undefined
let modelGeneration = 0
let draftRevision = 0
type PendingSave = { item: ProviderCatalogItem; draft: ProviderConfigurationDraft; automatic: boolean }
const pendingSaves = new Map<string, PendingSave>()

const selectedItem = computed<ProviderCatalogItem | null>(() =>
  store.catalogItems.find(item => item.key === selectedKey.value) || null,
)

// Keep only the public field definitions for a mounted draft after access is lost.
// Resource loads and writes always require a selection from the authorized catalogue.
const configurationItem = computed<ProviderCatalogItem | null>(previous => {
  if (selectedItem.value) return selectedItem.value
  if (!store.accessRevision || canReadProviders.value || !previous || previous.is_custom
    || previous.key !== selectedKey.value) return null
  return { ...previous, connection: null, chatgpt_connections: null, chatgpt_max_concurrent_calls: null }
})

function chooseSelection(): void {
  if (selectedKey.value && store.catalogItems.some(item => item.key === selectedKey.value)) return
  selectedKey.value = (
    store.catalogItems.find(item => item.connection?.is_active)
    || store.catalogItems[0]
  )?.key || null
}

function canLoadModels(item: ProviderCatalogItem | null): boolean {
  return Boolean(
    item
    && (
      (item.connection && (item.auth_type !== 'oauth_device' || item.connection.oauth_connected))
      || (!item.connection && !item.is_custom && item.auth_type === 'optional_api_key')
    ),
  )
}

async function loadSelection(item: ProviderCatalogItem | null): Promise<void> {
  const generation = ++selectionGeneration
  detailRequest?.abort()
  detailRequest = undefined
  ++modelGeneration
  loadingModels.value = false
  selectedDetail.value = null
  models.value = []
  modelError.value = null
  testResult.value = null
  if (item && !providerResourceCategories(item.capabilities).includes(selectedCapability.value)) {
    selectedCapability.value = item.capabilities[0] || 'chat'
  }
  if (!item?.connection) {
    if (generation === selectionGeneration && canLoadModels(item)) {
      await loadModels(false, generation)
    }
    return
  }

  const request = new AbortController()
  detailRequest = request
  try {
    const detail = await store.fetchProvider(item.connection.id, request.signal)
    if (request.signal.aborted || generation !== selectionGeneration) return
    selectedDetail.value = detail
  } catch (error) {
    if (!request.signal.aborted && generation === selectionGeneration) modelError.value = errorMessage(error)
    return
  } finally {
    if (detailRequest === request) detailRequest = undefined
  }

  if (generation === selectionGeneration && canLoadModels(item)) {
    await loadModels(false, generation)
  }
}

async function loadModels(force = false, expectedGeneration = selectionGeneration): Promise<void> {
  const requestGeneration = ++modelGeneration
  const category = selectedCapability.value
  const capability = providerResourceCapability(category)
  const item = selectedItem.value
  const providerId = item?.connection?.id
  if (!item || !canLoadModels(item)) {
    models.value = []
    return
  }

  loadingModels.value = true
  modelError.value = null
  try {
    const result = providerId
      ? await store.fetchProviderResources(providerId, capability, force)
      : await store.fetchCatalogResources(item.code!, capability, force)
    if (expectedGeneration !== selectionGeneration || requestGeneration !== modelGeneration) return
    models.value = category === 'documents'
      ? result.models.filter(model => model.modalities?.input_file && model.modalities.output_text)
      : result.models
  } catch (error) {
    if (expectedGeneration === selectionGeneration && requestGeneration === modelGeneration) {
      models.value = []
      modelError.value = errorMessage(error)
    }
  } finally {
    if (expectedGeneration === selectionGeneration && requestGeneration === modelGeneration) loadingModels.value = false
  }
}

function changeCapability(capability: ProviderResourceCategory): void {
  if (selectedCapability.value === capability) return
  selectedCapability.value = capability
  models.value = []
  void loadModels(false)
}

function configurationChanged(): void {
  ++draftRevision
  testResult.value = null
  if (selectedKey.value && pendingSaves.get(selectedKey.value)?.draft.is_active) {
    pendingSaves.delete(selectedKey.value)
  }
}

async function saveProvider(draft: ProviderConfigurationDraft, automatic = false): Promise<void> {
  if (!canEdit.value) return
  const item = selectedItem.value
  if (!item) return
  pendingSaves.set(item.key, { item, draft, automatic })
  if (saving.value) return
  saving.value = true
  try {
    while (pendingSaves.size) {
      const entry = pendingSaves.entries().next().value
      if (!entry) break
      pendingSaves.delete(entry[0])
      if (canEdit.value) await persistProvider(entry[1])
    }
  } finally {
    saving.value = false
  }
}

async function persistProvider({ item, draft, automatic }: PendingSave): Promise<void> {
  const current = captureLlmAccess(store)
  const generation = selectionGeneration
  try {
    let provider: LLMProvider
    if (item.code === 'openai-chatgpt') {
      if (!item.connection) return
      provider = await store.updateProvider(item.connection.id, {
        is_active: draft.is_active, subscription_acknowledged: draft.subscription_acknowledged,
      })
    } else if (item.is_custom && item.connection) {
      provider = await store.updateProvider(item.connection.id, {
        name: draft.name,
        provider_type: draft.provider_type,
        base_url: draft.base_url,
        ...(draft.api_key !== undefined ? { api_key: draft.api_key } : {}),
        is_active: draft.is_active,
        max_concurrent_calls: draft.max_concurrent_calls,
        configuration: draft.configuration,
        user_id: draft.user_id,
        subscription_acknowledged: draft.subscription_acknowledged,
      })
    } else if (item.code) {
      provider = await store.configureCatalogProvider(item.code, {
        ...(draft.api_key !== undefined ? { api_key: draft.api_key } : {}),
        ...(draft.management_api_key !== undefined ? { management_api_key: draft.management_api_key } : {}),
        is_active: draft.is_active,
        max_concurrent_calls: draft.max_concurrent_calls,
        configuration: draft.configuration,
        user_id: draft.user_id,
        subscription_acknowledged: draft.subscription_acknowledged,
      })
    } else {
      return
    }
    if (!current()) return
    if (selectedKey.value === item.key) {
      detailRequest?.abort()
      selectedDetail.value = provider
    }
    if (!automatic) $q.notify({ type: 'positive', message: t('llm.notify.providerUpdated') })
    if (generation === selectionGeneration && selectedKey.value === item.key
      && !pendingSaves.has(item.key) && provider.is_active && canLoadModels(selectedItem.value)) {
      await loadModels(true)
    }
  } catch (error) {
    $q.notify({ type: 'negative', message: errorMessage(error) || t('llm.notify.saveError') })
  }
}

async function testProvider(draft: ProviderConfigurationDraft): Promise<void> {
  if (!canEdit.value) return
  const item = selectedItem.value
  if (!item || item.auth_type === 'oauth_device') return
  const generation = selectionGeneration
  const revision = draftRevision
  testing.value = true
  testResult.value = null
  try {
    const result = await store.testConnection({
      provider_id: item.connection?.id,
      decision_model: item.provider_type === 'decision'
        ? store.llms.find(llm => llm.llm_provider_id === item.connection?.id && llm.service_capabilities.includes('decision'))?.llm_name
          ?? models.value[0]?.id
        : undefined,
      base_url: draft.base_url,
      api_key: draft.api_key,
      provider_type: draft.provider_type,
      catalog_code: item.code,
      configuration: draft.configuration,
    })
    if (generation !== selectionGeneration || revision !== draftRevision) return
    testResult.value = result
    if (result.success) {
      $q.notify({
        type: 'positive',
        message: item.provider_type === 'decision'
          ? result.message
          : t('llm.notify.connectionSuccess', { count: result.models_count }),
      })
      await saveProvider(draft, true)
    }
  } catch (error) {
    $q.notify({ type: 'negative', message: errorMessage(error) || t('llm.notify.testConnectionError') })
  } finally {
    testing.value = false
  }
}

async function createCustomProvider(data: LLMProviderCreate): Promise<void> {
  if (!canEdit.value) return
  savingCustom.value = true
  try {
    const provider = await store.createProvider(data)
    selectedKey.value = `custom:${provider.id}`
    customDialog.value = false
    await loadSelection(store.catalogItems.find(item => item.key === selectedKey.value) || null)
    $q.notify({ type: 'positive', message: t('llm.notify.providerCreated') })
  } catch (error) {
    $q.notify({ type: 'negative', message: errorMessage(error) || t('llm.notify.saveError') })
  } finally {
    savingCustom.value = false
  }
}

async function deleteCustomProvider(): Promise<void> {
  if (!canEdit.value) return
  const provider = selectedItem.value?.connection
  if (!provider || !selectedItem.value?.is_custom) return
  saving.value = true
  try {
    await store.deleteProvider(provider.id)
    deleteDialog.value = false
    selectedKey.value = null
    chooseSelection()
    $q.notify({ type: 'positive', message: t('llm.notify.providerDeleted') })
  } catch (error) {
    $q.notify({ type: 'negative', message: errorMessage(error) || t('llm.notify.deleteError') })
  } finally {
    saving.value = false
  }
}

async function ensureOauthConnection(draft: ProviderConfigurationDraft): Promise<LLMProvider | null> {
  const item = selectedItem.value
  if (!item?.code) return null
  if (item.code === 'openai-chatgpt') {
    if (!item.connection) return null
    return store.updateProvider(item.connection.id, { is_active: true, subscription_acknowledged: draft.subscription_acknowledged })
  }
  return store.configureCatalogProvider(item.code, {
    is_active: true,
    max_concurrent_calls: draft.max_concurrent_calls,
    configuration: draft.configuration,
    user_id: draft.user_id,
    subscription_acknowledged: draft.subscription_acknowledged,
  })
}

async function connectOauth(draft: ProviderConfigurationDraft): Promise<void> {
  if (!canEdit.value) return
  oauthLoading.value = true
  try {
    await deviceDialog.value?.open(async () => (await ensureOauthConnection(draft))?.id ?? null)
  } finally {
    oauthLoading.value = false
  }
}

async function oauthConnected(id: number): Promise<void> {
  store.setProviderAuthenticated(id, true)
  if (selectedItem.value?.code === 'openai-chatgpt' && selectedItem.value.connection?.id !== id) {
    await refreshChatGptConnections()
  }
  if (selectedItem.value?.connection?.id === id) await loadSelection(selectedItem.value)
}

async function refreshChatGptConnections(): Promise<void> {
  if (chatGptConnectionsRefreshing.value) return
  chatGptConnectionsRefreshing.value = true
  try {
    await store.fetchCatalog(true)
  } catch (error) {
    $q.notify({ type: 'negative', message: errorMessage(error) || t('llm.notify.fetchProvidersError') })
  } finally {
    chatGptConnectionsRefreshing.value = false
  }
}

async function saveChatGptLimit(limit: number): Promise<void> {
  const item = selectedItem.value
  if (!canEdit.value || item?.code !== 'openai-chatgpt' || chatGptLimitSaving.value) return
  chatGptLimitSaving.value = true
  try {
    const { data } = await llmProviderService.configureChatGptConcurrency(limit)
    if (selectedItem.value?.key === item.key) selectedItem.value.chatgpt_max_concurrent_calls = data.max_concurrent_calls
    $q.notify({ type: 'positive', message: t('llm.notify.providerUpdated') })
  } catch (error) {
    $q.notify({ type: 'negative', message: errorMessage(error) || t('llm.notify.saveError') })
  } finally {
    chatGptLimitSaving.value = false
  }
}

async function createChatGptProvider(item: ProviderCatalogItem, userId: number | null, connect = false, label?: string): Promise<LLMProvider> {
  const provider = await store.createProvider({
    catalog_code: item.code, name: item.display_name, base_url: item.default_base_url,
    provider_type: item.provider_type, connection_label: label, user_id: userId, is_active: connect && userId !== null,
    ...(connect ? { subscription_acknowledged: true } : {}),
  })
  addingChatGpt.value = false
  return provider
}

async function stageChatGptOauth(id: number | null, userId: number | null, label?: string): Promise<void> {
  const item = selectedItem.value
  if (!canEdit.value || item?.code !== 'openai-chatgpt' || oauthLoading.value) return
  oauthLoading.value = true
  try {
    await deviceDialog.value?.open(async () => {
      const provider = id === null ? await createChatGptProvider(item, userId, true, label)
        : await store.updateProvider(id, { subscription_acknowledged: true, connection_label: label })
      return provider.id
    })
  } finally {
    oauthLoading.value = false
  }
}

async function delegateChatGptOauth(id: number | null, owner: { id: number; label: string }, label?: string): Promise<void> {
  const item = selectedItem.value
  if (!canEdit.value || item?.code !== 'openai-chatgpt' || oauthLoading.value) return
  oauthLoading.value = true
  try {
    await deviceDialog.value?.open(async () => id ?? (await createChatGptProvider(item, owner.id, false, label)).id, owner)
  } finally {
    oauthLoading.value = false
  }
}

async function saveChatGptAssignment(id: number | null, userId: number | null | undefined, label?: string): Promise<void> {
  const item = selectedItem.value
  if (!canEdit.value || item?.code !== 'openai-chatgpt' || saving.value || chatGptAssignmentSaving.value || chatGptRemoving.value) return
  chatGptAssignmentSaving.value = true
  try {
    if (id === null) {
      await createChatGptProvider(item, userId ?? null, false, label)
    } else {
      await store.updateProvider(id, { user_id: userId, connection_label: label })
    }
    if (selectedItem.value?.key === item.key) await loadSelection(selectedItem.value)
    $q.notify({ type: 'positive', message: t('llm.notify.providerUpdated') })
  } catch (error) {
    $q.notify({ type: 'negative', message: errorMessage(error) || t('llm.notify.saveError') })
  } finally {
    chatGptAssignmentSaving.value = false
  }
}

async function setChatGptActive(id: number, isActive: boolean): Promise<void> {
  if (!canEdit.value || selectedItem.value?.code !== 'openai-chatgpt'
    || saving.value || chatGptAssignmentSaving.value || chatGptRemoving.value) return
  chatGptAssignmentSaving.value = true
  try {
    await store.updateProvider(id, { is_active: isActive })
    if (selectedItem.value?.connection?.id === id) await loadSelection(selectedItem.value)
    $q.notify({ type: 'positive', message: t('llm.notify.providerUpdated') })
  } catch (error) {
    $q.notify({ type: 'negative', message: errorMessage(error) || t('llm.notify.saveError') })
  } finally {
    chatGptAssignmentSaving.value = false
  }
}

async function removeChatGptConnection(id: number): Promise<void> {
  const item = selectedItem.value
  if (!canEdit.value || item?.code !== 'openai-chatgpt' || saving.value || chatGptAssignmentSaving.value || chatGptRemoving.value) return
  chatGptRemoving.value = true
  try {
    await store.deleteProvider(id)
    const currentItem = selectedItem.value
    if (currentItem?.key === item.key) {
      if (currentItem.connection?.id === id) currentItem.connection = null
      currentItem.chatgpt_connections = currentItem.chatgpt_connections?.filter(row => row.provider_id !== id)
      await loadSelection(currentItem)
    }
    $q.notify({ type: 'positive', message: t('llm.notify.providerDeleted') })
  } catch (error) {
    $q.notify({ type: 'negative', message: errorMessage(error) || t('llm.notify.deleteError') })
  } finally {
    chatGptRemoving.value = false
  }
}

async function disconnectOauth(): Promise<void> {
  if (!canEdit.value) return
  const providerId = selectedItem.value?.connection?.id
  if (!providerId) return
  oauthLoading.value = true
  try {
    await store.disconnectProviderAuthentication(providerId)
    models.value = []
    $q.notify({ type: 'positive', message: t('llm.notify.providerDisconnected') })
  } catch (error) {
    $q.notify({ type: 'negative', message: errorMessage(error) || t('llm.notify.providerDisconnectError') })
  } finally {
    oauthLoading.value = false
  }
}

function createLlm(model: LLMModelInfo): void {
  const providerId = selectedItem.value?.connection?.id
  if (providerId) {
    emit('create-llm', {
      providerId,
      model: {
        ...model,
        service_capabilities: model.service_capabilities.length
          ? model.service_capabilities
          : [providerResourceCapability(selectedCapability.value)],
      },
    })
  }
}

async function pullModel(modelName: string): Promise<void> {
  if (!canEdit.value) return
  const providerId = selectedItem.value?.connection?.id
  if (!providerId) return
  managingModel.value = true
  try {
    const result = await store.pullModel(providerId, modelName)
    $q.notify({ type: 'positive', message: result.message })
    await loadModels(true)
  } catch (error) {
    $q.notify({ type: 'negative', message: errorMessage(error) || t('llm.notify.pullModelError') })
  } finally {
    managingModel.value = false
  }
}

async function deleteModel(modelName: string): Promise<void> {
  if (!canEdit.value) return
  const providerId = selectedItem.value?.connection?.id
  if (!providerId) return
  managingModel.value = true
  try {
    const result = await store.deleteModel(providerId, modelName)
    $q.notify({ type: 'positive', message: result.message })
    await loadModels(true)
  } catch (error) {
    $q.notify({ type: 'negative', message: errorMessage(error) || t('llm.notify.deleteModelError') })
  } finally {
    managingModel.value = false
  }
}

function errorMessage(error: unknown): string {
  if (typeof error === 'object' && error !== null) {
    const response = (error as { response?: { data?: { detail?: unknown } } }).response
    const detail = response?.data?.detail
    if (typeof detail === 'string') return detail
    if (typeof detail === 'object' && detail !== null && 'message' in detail) {
      return String((detail as { message: unknown }).message)
    }
  }
  return error instanceof Error ? error.message : String(error || '')
}

watch(() => store.accessRevision, () => { pendingSaves.clear() })

useLlmCatalogues(() => canReadProviders.value && canReadModels.value, [[store, 'llms']], () => {
  void store.fetchLLMs().catch(() => undefined)
}, false)
const active = useLlmCatalogues(() => canReadProviders.value, [[store, 'catalog']], async () => {
  const current = captureLlmAccess(store)
  if (!store.catalogItems.length) initialLoading.value = true
  try {
    await Promise.all([store.fetchCatalog(), ...(canReadModels.value ? [store.fetchLLMs()] : [])])
    if (current()) chooseSelection()
  } catch (error) {
    $q.notify({ type: 'negative', message: errorMessage(error) || t('llm.notify.fetchProvidersError') })
  } finally {
    if (current()) initialLoading.value = false
  }
})

// Other tabs can repopulate the shared catalogue while this panel is hidden.
const visibleSelection = computed<string | undefined>(previous => {
  if (!selectedItem.value) return undefined
  return active.value && canReadProviders.value ? selectedItem.value.key : previous
})
watch(visibleSelection, key => {
  deviceDialog.value?.close()
  void loadSelection(key ? selectedItem.value : null)
})

onUnmounted(() => {
  detailRequest?.abort()
  ++selectionGeneration
  ++modelGeneration
})
</script>

<style scoped>
.provider-workspace-grid {
  display: grid;
  grid-template-columns: 280px repeat(2, minmax(0, 1fr));
  min-height: 640px;
  min-width: 0;
}

.provider-workspace-grid > * {
  min-width: 0;
}

.provider-workspace-grid > :not(:last-child) {
  border-right: 1px solid rgba(0, 0, 0, 0.1);
}

body.body--dark .provider-workspace-grid > :not(:last-child) {
  border-right-color: rgba(255, 255, 255, 0.12);
}

@media (min-width: 1280px) {
  .provider-workspace-container,
  .provider-workspace,
  .provider-workspace-grid {
    height: 100%;
    min-height: 0;
    overflow: hidden;
  }

  .provider-workspace-grid {
    grid-template-columns: 280px repeat(2, minmax(0, 1fr));
    grid-template-rows: minmax(0, 1fr);
  }
}

@media (max-width: 1279px) {
  .provider-workspace-grid {
    display: block;
    min-height: 0;
  }

  .provider-workspace-grid > * {
    border-right: 0 !important;
    border-bottom: 1px solid rgba(0, 0, 0, 0.1);
  }

  .provider-workspace-grid > :last-child {
    border-top: 0;
    border-bottom: 0;
  }

  body.body--dark .provider-workspace-grid > * {
    border-bottom-color: rgba(255, 255, 255, 0.12);
  }
}
</style>
