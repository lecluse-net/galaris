<route lang="json">
{ "path": "/files" }
</route>

<template>
  <q-page class="files-page q-py-md q-pl-md" :class="{ 'viewport-page--desktop': !$q.screen.lt.md }" :style-fn="pageStyle">
    <PageHeader icon="folder_open" :title="t('nav.files')" :description="t('nav.files_desc')">
      <template v-if="canBrowse" #actions>
        <div class="row items-center q-gutter-sm q-pr-md">
          <q-btn v-if="selected" icon="switch_account" color="primary" :label="t('connection.personal.switch')" @click="choose()" />
          <q-btn v-else-if="canView" icon="link" color="primary" :label="t('services.tabConnections')" to="/services?tab=connections" />
          <AgentSelect v-if="agentId !== null" v-model="agentId" class="file-agent col" :options="agentOptions"
            :load-agents="false" outlined dense :label="t('agent.selectPlaceholder')" :loading="loading" />
          <span v-if="browser && browser.loadedCount > 0" class="file-loaded text-caption">{{ t('files.loaded', { count: browser.loadedCount }) }}</span>
          <q-chip v-if="account" :icon="account.kind === 'shared' ? 'folder_shared' : 'cloud'">{{ t('connection.personal.' + account.kind) }}</q-chip>
        </div>
      </template>
    </PageHeader>
    <q-banner v-if="error && !account" role="alert" class="q-mb-md">
      {{ t('files.agentError') }}
      <template #action><q-btn color="primary" :label="t('common.retry')" @click="loadAgents" /></template>
    </q-banner>
    <AgentFileBrowser v-if="agentId !== null && canBrowse" ref="browser" :key="`${agentId}:${session}`" :agent-id="agentId" :initial-uri="resourceUri" @navigate="locationChanged" />
    <template v-else-if="canBrowse">
      <q-banner v-if="failed" role="alert">
        {{ t('connection.personal.loadError') }}
        <template #action><q-btn color="primary" :label="t('common.retry')" @click="reload" /></template>
      </q-banner>
      <q-linear-progress v-if="loadingAccounts" indeterminate :aria-label="t('files.loading')" />
      <PersonalFileBrowser v-else-if="account" :key="JSON.stringify([session, account.id, path])"
        :account="account" :path="path" @navigate="navigate" @refresh="reload" />
      <section v-else class="file-agent-picker q-pr-md" :aria-label="t('connection.personal.choose')">
        <q-banner v-if="selected && !loading && !loadingAccounts && !failed" role="alert">{{ t('files.loadError') }}</q-banner>
        <div v-if="loading" class="row items-center q-gutter-sm" role="status">
          <q-spinner color="primary" size="24px" /><span>{{ t('files.loading') }}</span>
        </div>
        <WorkspaceAccountPicker :agents="agents" :accounts="fileAccounts" @select="choose" />
        <p v-if="!agents.length && !fileAccounts.length && !loading && !loadingAccounts && !error && !failed">{{ t('files.personal.empty') }}</p>
      </section>
    </template>
    <q-banner v-else role="alert">{{ t('connection.personal.denied') }}</q-banner>
  </q-page>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, useTemplateRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { onBeforeRouteUpdate, useRoute, useRouter } from 'vue-router'
import { AgentSelect, useAgentChoices } from '@/app/agent'
import { PageHeader } from '@/core/util'
import { sessionGeneration } from '@/core/api'
import { onReadSessionChanged } from '@/core/util/facade'
import AgentFileBrowser from '../components/AgentFileBrowser.vue'
import WorkspaceAccountPicker from '@/WorkspaceAccountPicker.vue'
import { useWorkspaceAccounts, type WorkspaceAccount } from '@/workspaceAccounts'
import PersonalFileBrowser from '../components/PersonalFileBrowser.vue'

const { t } = useI18n()
const route = useRoute()
const router = useRouter()
const selected = computed(() => route.query.agent_id != null || route.query.connection_id != null)
const showAccounts = computed(() => route.query.agent_id == null || (!loading.value && agentId.value === null))
const path = computed(() => typeof route.query.folder === 'string' ? route.query.folder : '')
const resourceUri = computed(() => typeof route.query.uri === 'string' && route.query.uri.length <= 4096 ? route.query.uri : null)
function pageStyle(offset: number, height: number): { height: string } {
  return { height: `${Math.max(0, height - offset)}px` }
}
const choices = useAgentChoices()
const agents = computed(() => choices.agents)
const loading = ref(true), error = ref(false)
const session = ref<string | undefined>(sessionGeneration())
const agentId = computed<number | null>({
  get: () => typeof route.query.agent_id === 'string'
    ? agents.value.find(agent => String(agent.id) === route.query.agent_id)?.id ?? null : null,
  set: value => { if (value !== agentId.value) choose('agent', value ?? undefined) },
})
const { fileAccounts, canView, canBrowse, failed, loading: loadingAccounts, reload } = useWorkspaceAccounts({ files: showAccounts })
watch(() => route.query.connection_id, (id, previous) => {
  if (previous != null && id == null && route.query.agent_id == null) void reload()
})
const account = computed(() => route.query.agent_id == null
  ? fileAccounts.value.find(item => String(item.id) === route.query.connection_id) : undefined)
function choose(kind?: WorkspaceAccount['kind'] | 'agent', id?: number) {
  const agent = kind === 'agent' && id
  void router.push({ path: route.path, query: { ...route.query,
    agent_id: agent ? String(id) : undefined, connection_id: !agent && id ? String(id) : undefined, folder: undefined,
    uri: agent && !selected.value ? route.query.uri : undefined } })
}
function navigate(folder: string) {
  if (account.value) void router.push({ path: route.path, query: { ...route.query, folder: folder || undefined } })
}
const browser = useTemplateRef<InstanceType<typeof AgentFileBrowser>>('browser')
onBeforeRouteUpdate((to, from) => to.query.agent_id === from.query.agent_id && to.query.uri === from.query.uri
  ? true : browser.value?.canLeave() ?? true)
let controller: AbortController | undefined
const agentOptions = computed(() => agents.value.map(agent => ({ value: agent.id, label: agent.label, hasAvatar: agent.has_avatar })))
function locationChanged(uri: string, replace = false): void {
  if (agentId.value === null || uri === (resourceUri.value ?? '')) return
  const destination = { path: route.path, query: { ...route.query, agent_id: String(agentId.value), uri: uri || undefined } }
  void (replace ? router.replace(destination) : router.push(destination))
}
async function loadAgents(): Promise<void> {
  controller?.abort()
  const request = new AbortController(); controller = request
  loading.value = true; error.value = false
  try {
    await choices.fetchAgents(request.signal)
  } catch { if (!request.signal.aborted) error.value = true }
  finally { if (!request.signal.aborted) loading.value = false }
}
const stopSession = onReadSessionChanged(authenticated => {
  const next = authenticated ? sessionGeneration() : undefined
  if (next === session.value) return
  session.value = next
  if (authenticated) void loadAgents()
  else controller?.abort()
})
onMounted(() => { void loadAgents() })
onBeforeUnmount(() => { controller?.abort(); stopSession() })
</script>

<style scoped>
.files-page { display: flex; flex-direction: column; overflow: hidden; padding-bottom: 0; }
.files-page > :not(.file-browser-container):not(.file-agent-picker):not(.personal-browser) { flex-shrink: 0; }
.files-page :deep(.file-browser-container > .file-workspace) {
  border-top-right-radius: 0;
  border-bottom-left-radius: 0;
}
.file-agent { max-width: 420px; }
.file-loaded { flex-shrink: 0; color: var(--solaire-gray-accent); }
.file-agent-picker { flex: 1; min-height: 0; overflow: auto; padding-bottom: 16px; }
@media (max-width: 599px) {
  .file-agent { flex: 0 0 calc(100% - 8px); }
}
</style>
