<template>
  <div>
    <template v-if="!previewConnectionId">
    <!-- Filters and add button. -->
    <div class="row q-mb-md q-gutter-md items-center justify-between connection-toolbar">
      <div class="row q-gutter-md items-center connection-filters">
        <AgentSelect
          v-model="filterAgent"
          scope="catalogue"
          :use-remembered="false"
          :label="$t('connection.filterAgent')"
          clearable
          style="min-width: 200px"
          dense
          outlined
          emit-value
          map-options
        />
        <WorkspaceUserSelect
          v-model="filterUser" :options="userOptions" :label="t('connection.personal.filterUser')"
          :loading="personalLoading" clearable dense outlined hide-bottom-space style="min-width: 200px"
        />
        <ServiceFilterSelect
          v-model="filterTool"
          :tools="serviceChoices"
          :label="$t('connection.filterTool')"
          style="min-width: 200px"
        />
        <q-btn-toggle
          v-model="filterState"
          :options="stateFilterOptions"
          color="grey-4"
          text-color="grey-8"
          toggle-color="primary"
          dense
          unelevated
          no-caps
        />
      </div>
      <div class="row q-gutter-sm items-center connection-actions">
        <q-btn
          v-if="canViewPermissions"
          outline
          no-caps
          color="primary"
          icon="policy"
          :label="$t('connection.managePermissions')"
          :to="{ path: '/permissions', query: managedFilterAgent ? { agent_id: managedFilterAgent } : {} }"
        />
        <q-btn
          v-if="canEdit"
          outline
          no-caps
          color="primary"
          icon="refresh"
          :label="$t('connection.refreshTools')"
          :aria-label="$t('connection.refreshToolsTitle')"
          :loading="connectionStore.loading"
          @click="onRefreshTools"
        >
          <q-tooltip>{{ $t('connection.refreshToolsTitle') }}</q-tooltip>
        </q-btn>
        <q-btn v-if="canEdit" color="primary" icon="add" :label="$t('connection.newConnection')" @click="openDialog()" />
      </div>
    </div>

    <p v-if="canEdit" class="text-caption q-mb-md">{{ $t('connection.refreshToolsHint') }}</p>
    <q-banner v-if="refreshNotice" rounded :role="refreshFailed ? 'alert' : 'status'" class="q-mb-md">
      <template #avatar><q-icon :name="refreshFailed ? 'error_outline' : 'info_outline'" :color="refreshFailed ? 'negative' : 'primary'" /></template>
      {{ refreshNotice }}
      <template v-if="refreshFailed" #action>
        <q-btn outline color="primary" :label="$t('common.retry')" :loading="connectionStore.loading" @click="onRefreshTools" />
      </template>
    </q-banner>

    <q-banner v-if="connectionRequests.fetchConnectionOverview?.error" role="alert" class="bg-negative text-white q-mb-md" rounded>
      {{ $t('connection.auth.loadConnectionsError') }}
      <template #action>
        <q-btn color="primary" outline :label="$t('common.retry')" @click="reloadConnections" />
      </template>
    </q-banner>

    <q-banner v-if="personalFailed" role="alert" class="q-mb-md">
      {{ t('connection.personal.loadError') }}
      <template #action><q-btn color="primary" :label="t('common.retry')" @click="reloadPersonal" /></template>
    </q-banner>

    <q-table
      :rows="filteredConnections"
      :columns="columns"
      :grid="$q.screen.lt.md"
      row-key="id"
      :loading="connectionStore.loading || personalLoading"
      v-model:pagination="pagination"
      :rows-per-page-options="[10, 20, 50, 100, 500]"
      class="connection-table"
      @row-click="(_event, row) => openDialog(row)"
    >
      <template v-slot:body-cell-agent_id="props">
        <q-td :props="props">
          <q-icon v-if="isPersonal(props.row)" name="person" class="q-mr-xs" />{{ ownerLabel(props.row) }}
        </q-td>
      </template>
      <template v-slot:body-cell-service_id="props">
        <q-td :props="props">
          <ServiceIdentityIcon :service="toolsById.get(props.row.service_id)" class="q-mr-sm" />
          {{ getToolLabel(props.row.service_id) }}
          <SystemServiceIcon v-if="isSystemTool(props.row.service_id)" class="q-ml-xs" />
          <ServiceOriginBadge :tool="serviceChoices.find(tool => tool.id === props.row.service_id)" class="q-ml-sm" />
          <ConsoleSoftwareBadges v-if="canInspectConsoleSoftware(props.row)" :connection="props.row"
            :revision="consoleSoftwareRevisions[props.row.id]" />
        </q-td>
      </template>
      <template v-slot:body-cell-active="props">
        <q-td :props="props" @click.stop>
          <q-toggle
            v-if="canManageConnection(props.row)"
            :model-value="props.row.active"
            color="positive"
            :aria-label="isPersonal(props.row) ? t('connection.personal.toggle', { name: accountLabel(props.row) }) : undefined"
            :disable="connectionStore.loading || personalBusy || isSystemTool(props.row.service_id)"
            @update:model-value="toggleActive(props.row)"
          />
          <q-badge v-else :color="props.row.active ? 'positive' : 'grey-6'"
            :label="props.row.active ? t('connection.active') : t('connection.inactive')" />
        </q-td>
      </template>
      <template v-slot:body-cell-params="props">
        <q-td :props="props">
          <div v-if="hasVisibleParams(props.row.id, props.row.service_id)" class="config-table">
            <div
              v-for="param in getVisibleConnectionParams(props.row.id, props.row.service_id)"
              :key="param.name"
              class="config-row"
            >
              <div class="config-col-name">{{ configParamLabel(param.name, props.row.service_id) }}</div>
              <div class="config-col-value">
                {{ formatConfigValue(param.name, param.value, props.row.service_id) }}
              </div>
            </div>
          </div>
          <span v-else class="text-grey-6 text-italic">-</span>
        </q-td>
      </template>
      <template v-slot:body-cell-actions="props">
        <q-td :props="props" @click.stop>
          <q-btn v-if="props.row.managed === false" flat round color="primary" icon="visibility"
            :aria-label="t('connection.viewConnection')" @click="openDialog(props.row)" />
          <q-btn v-if="isPersonal(props.row) && props.row.user_id === owner && canBrowse && props.row.active && toolsById.get(props.row.service_id)?.has_file_share"
            flat round color="primary" icon="folder_open" :aria-label="t('connection.personal.openFiles', { name: accountLabel(props.row) })"
            :to="{ path: '/files', query: { connection_id: String(props.row.id) } }" />
          <ConnectionTestButton v-if="canTestConnection(props.row)" :connection-id="props.row.id" icon-only />
          <q-btn v-if="canInspectPermissions(props.row) && !canEditSettings(props.row)" flat round color="primary" icon="shield"
            :aria-label="t('permissions.title')" @click="openDialog(props.row)" />
          <q-btn v-if="canEditSettings(props.row)" flat round color="primary" icon="edit" size="sm" :aria-label="$t('common.edit')" @click="openDialog(props.row)" />
          <q-btn v-if="canManageConnection(props.row) && !isSystemTool(props.row.service_id)" flat round color="negative" icon="delete" size="sm" :aria-label="$t('common.delete')" @click="confirmDelete(props.row)" />
        </q-td>
      </template>

      <template #item="props">
        <div class="q-table__grid-item col-12">
          <q-card flat bordered class="connection-mobile-card" @click="openDialog(props.row)">
            <q-card-section class="q-pa-md">
              <div class="row items-start no-wrap q-gutter-sm">
                <ServiceIdentityIcon :service="toolsById.get(props.row.service_id)" :size="28" />
                <div class="col connection-mobile-heading">
                  <div class="text-weight-medium ellipsis">
                    {{ getToolLabel(props.row.service_id) }}
                    <SystemServiceIcon v-if="isSystemTool(props.row.service_id)" class="q-ml-xs" />
                    <ServiceOriginBadge :tool="serviceChoices.find(tool => tool.id === props.row.service_id)" class="q-ml-sm" />
                  </div>
                  <div class="text-caption text-grey-7 ellipsis">
                    <q-icon v-if="isPersonal(props.row)" name="person" class="q-mr-xs" />{{ ownerLabel(props.row) }}
                  </div>
                </div>
                <q-toggle
                  v-if="canManageConnection(props.row)"
                  :model-value="props.row.active"
                  color="positive"
                  size="sm"
                  :disable="connectionStore.loading || personalBusy || isSystemTool(props.row.service_id)"
                  :label="props.row.active ? $t('connection.active') : $t('connection.inactive')"
                  :aria-label="isPersonal(props.row) ? t('connection.personal.toggle', { name: accountLabel(props.row) }) : props.row.active ? $t('connection.active') : $t('connection.inactive')"
                  @click.stop
                  @update:model-value="toggleActive(props.row)"
                />
                <q-badge
                  v-else
                  :color="props.row.active ? 'positive' : 'grey-6'"
                  :label="props.row.active ? $t('connection.active') : $t('connection.inactive')"
                />
              </div>

              <ConsoleSoftwareBadges v-if="canInspectConsoleSoftware(props.row)" :connection="props.row"
                :revision="consoleSoftwareRevisions[props.row.id]" class="q-mt-xs" />
              <div
                v-if="hasVisibleParams(props.row.id, props.row.service_id)"
                class="config-table full-width q-mt-sm"
              >
                <div
                  v-for="param in getVisibleConnectionParams(props.row.id, props.row.service_id)"
                  :key="param.name"
                  class="config-row"
                >
                  <div class="config-col-name">{{ configParamLabel(param.name, props.row.service_id) }}</div>
                  <div class="config-col-value">
                    {{ formatConfigValue(param.name, param.value, props.row.service_id) }}
                  </div>
                </div>
              </div>
            </q-card-section>

            <template v-if="props.row.managed === false || canTestConnection(props.row) || canInspectPermissions(props.row) || canEditSettings(props.row)">
              <q-separator />
              <q-card-actions align="right" class="q-px-sm q-py-xs" @click.stop>
                <q-btn v-if="props.row.managed === false" flat round color="primary" icon="visibility"
                  :aria-label="t('connection.viewConnection')" @click="openDialog(props.row)" />
                <q-btn v-if="isPersonal(props.row) && props.row.user_id === owner && canBrowse && props.row.active && toolsById.get(props.row.service_id)?.has_file_share"
                  flat round color="primary" icon="folder_open" :aria-label="t('connection.personal.openFiles', { name: accountLabel(props.row) })"
                  :to="{ path: '/files', query: { connection_id: String(props.row.id) } }" />
                <ConnectionTestButton v-if="canTestConnection(props.row)" :connection-id="props.row.id" icon-only />
                <q-btn v-if="canInspectPermissions(props.row) && !canEditSettings(props.row)" flat round color="primary" icon="shield"
                  :aria-label="t('permissions.title')" @click="openDialog(props.row)" />
                <q-btn
                  v-if="canEditSettings(props.row)"
                  flat round color="primary" icon="edit" size="sm"
                  :aria-label="$t('common.edit')"
                  @click="openDialog(props.row)"
                />
                <q-btn
                  v-if="canManageConnection(props.row) && !isSystemTool(props.row.service_id)"
                  flat round color="negative" icon="delete" size="sm"
                  :aria-label="$t('common.delete')"
                  @click="confirmDelete(props.row)"
                />
              </q-card-actions>
            </template>
          </q-card>
        </div>
      </template>
    </q-table>
    </template>

    <q-dialog v-model="showDialog" @hide="previewConnectionId && emit('close')">
      <q-card class="connection-dialog-card galaris-dialog-card">
        <DialogHeader :title="readOnlyConnection ? t('connection.viewConnection') : !showSettings ? t('permissions.title') : isEdit ? $t('connection.editDialogTitle') : $t('connection.addDialogTitle')" :close-label="$t('common.close')" />

        <q-tabs v-if="currentConnection && showPermissionTab && !previewLoading && !previewError"
          v-model="connectionTab" inline-label align="left" active-color="primary" indicator-color="primary"
          class="connection-dialog-tabs text-primary bg-grey-1">
          <q-tab v-if="showSettings" name="settings" icon="edit" :label="t('connection.settingsTab')" />
          <q-tab name="permissions" icon="shield" :label="t('permissions.title')" />
        </q-tabs>
        <q-separator v-if="currentConnection && showPermissionTab && !previewLoading && !previewError" />

        <q-card-section v-if="readOnlyConnection && !previewLoading && !previewError" class="galaris-dialog-body">
          <p class="text-caption">{{ t('connection.readOnly') }}</p>
          <dl class="q-mb-none">
            <dt class="text-weight-medium">{{ t('connection.colAgent') }}</dt>
            <dd class="q-ml-none q-mb-sm">{{ getAgentName(readOnlyConnection.agent_id) }}</dd>
            <dt class="text-weight-medium">{{ t('connection.colTool') }}</dt>
            <dd class="q-ml-none q-mb-sm">{{ getToolLabel(readOnlyConnection.service_id) }}</dd>
            <dt class="text-weight-medium">{{ t('connection.colState') }}</dt>
            <dd class="q-ml-none">{{ t(readOnlyConnection.active ? 'connection.active' : 'connection.inactive') }}</dd>
          </dl>
        </q-card-section>
        <div v-else class="galaris-dialog-body">
          <q-linear-progress v-if="previewLoading" indeterminate color="primary" />
          <q-banner v-if="previewError" role="alert" class="q-ma-md">
            {{ previewError }}
            <template #action><q-btn outline color="primary" :label="t('common.retry')" @click="previewPersonal ? reloadPersonal() : loadPreview()" /></template>
          </q-banner>
          <q-banner v-if="saveError" dense inline-actions class="bg-negative text-white">
            <template #avatar>
              <q-icon name="error" />
            </template>
            {{ saveError }}
            <template #action>
              <q-btn outline
                v-if="existingConnectionTarget"

                color="white"
                :label="t('connection.showExisting')"
                @click="showExistingConnection"
              />
            </template>
          </q-banner>

          <q-card-section v-if="!previewLoading && !previewError" class="connection-dialog-body q-pt-md scroll">
            <ConnectionPermissions v-if="connectionTab === 'permissions' && showPermissionTab && currentConnection"
              :key="currentConnection.id" :connection="currentConnection" :edit-scope="!showSettings" />
            <div v-if="showSettings" v-show="connectionTab === 'settings'">
            <q-btn-toggle v-if="!isEdit && owner && personalServices.length" v-model="personal" class="q-mb-md"
              :disable="personalBusy || connectionStore.loading" no-caps toggle-color="primary"
              :options="[{ label: t('connection.agent'), value: false }, { label: t('connection.personal.user'), value: true }]" />
            <ConnectionForm
              :key="personal ? 'user-' + targetUser : 'agent'"
              v-model:user-id="targetUser"
              :user-options="userOptions"
              :other-user="personal && targetUser !== owner"
              :personal="personal"
              :connection="currentPersonal ?? currentConnection"
              :connection-params="currentConnectionParams"
              :configured-params="currentConnectionConfiguredParams"
              :loading="connectionStore.loading || personalBusy"
              :agent-options="agentOptions"
              :service-options="serviceOptions"
              :tools="serviceChoices"
              :default-agent-id="personal ? null : managedFilterAgent"
              :default-tool-id="serviceOptions.some(option => option.id === filterTool) ? filterTool : null"
              :persist-for-action="personal ? undefined : persistForAction"
              :on-console-software-changed="refreshConsoleSoftware"
              :footer-target="connectionFooter"
              @submit="onSubmit"
              @submit-personal="savePersonal"
              @configured="onEmbeddedConfigured"
              @cancel="showDialog = false"
            >
              <template #actions>
                <ConnectionTestButton v-if="currentConnection && canTestConnection(currentConnection)" :connection-id="currentConnection.id" />
              </template>
            </ConnectionForm>
            </div>
          </q-card-section>
        </div>
        <div v-show="connectionTab === 'settings'" ref="connection-footer" class="col-auto" />
      </q-card>
    </q-dialog>

    <q-dialog data-confirmation v-model="showDeleteDialog">
      <q-card class="galaris-dialog-card">
        <DialogHeader :title="$t('connection.deleteTitle')" :close-label="$t('common.close')" />
        <q-card-section class="galaris-dialog-body">
          {{ connectionToDelete && isPersonal(connectionToDelete)
            ? t('connection.personal.confirm', { name: ownerLabel(connectionToDelete) + ' · ' + accountLabel(connectionToDelete) })
            : t('connection.deleteMessage') }}
        </q-card-section>
        <q-card-actions class="galaris-dialog-actions" align="right">
          <q-btn outline  :label="$t('common.cancel')" color="primary" v-close-popup />
          <q-btn data-autofocus v-if="canEdit"  :label="$t('common.delete')" color="negative" @click="onDelete" v-close-popup />
        </q-card-actions>
      </q-card>
    </q-dialog>
  </div>
</template>

<script setup lang="ts">
import { DialogHeader } from '@/core/util'
import { retainStoreCatalogue, storeRequests, useActiveCatalogueReader } from '@/core/util/facade'
import { isAxiosError } from 'axios'
import { reactive, ref, computed, onMounted, onActivated, onDeactivated, onBeforeUnmount, useTemplateRef, watch } from 'vue'
import type { QTableProps } from 'quasar'
import { useQuasar } from 'quasar'
import { useConnectionStore, type Connection } from '../stores/connectionStore'
import { accountLabel, useWorkspaceAccounts } from '@/core/util/composition/workspace/workspaceAccounts'
import connectionService, { personalConnections, type PersonalConnection, type PersonalDraft,
  type ConnectionActionResult, type ConnectionCreate, type ConnectionUpdate } from '../services/connectionService'
import WorkspaceUserSelect from '@/core/util/composition/workspace/WorkspaceUserSelect.vue'
import { AgentSelect, useAgentChoices } from '@/app/agent'
import ConnectionForm from './ConnectionForm.vue'
import ConnectionTestButton from './ConnectionTestButton.vue'
import ConnectionPermissions from './ConnectionPermissions.vue'
import ConsoleSoftwareBadges from './ConsoleSoftwareBadges.vue'
import { SystemServiceIcon, ServiceIdentityIcon, ServiceFilterSelect, ServiceOriginBadge, type Service } from '@/app/services'
import { useI18n } from 'vue-i18n'
import { useServiceStore, connectionParamLabel, connectionParamOptions, toolMessageKey } from '@/app/services/facade'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { useMailApprovers } from '../useMailApprovers'

const SESSION_FILTER_USER_KEY = 'connection_filter_user_id'
const SESSION_FILTER_AGENT_KEY = 'connection_filter_agent_id'
const SESSION_FILTER_TOOL_KEY = 'connection_filter_service_id'
const SESSION_FILTER_STATE_KEY = 'connection_filter_state'
const props = defineProps<{ previewConnectionId?: number; previewPersonal?: boolean }>()
const emit = defineEmits<{ close: []; changed: [] }>()

type ConnectionRow = Connection | PersonalConnection
function isPersonal(row: ConnectionRow): row is PersonalConnection { return 'user_id' in row }

type FilterState = 'active' | 'inactive' | 'all'
interface ExistingConnectionTarget {
  agentId: number
  toolId: number
}

interface ConnectionPersistencePayload {
  id: number | null
  reuseExisting?: boolean
  data: { agent_id: number; service_id: number; active: boolean }
  params: Record<string, string | null>
}

interface VisibleConnectionParam {
  name: string
  value: unknown
}

const connectionStore = useConnectionStore()
const connectionRequests = storeRequests(connectionStore)
const agentChoices = useAgentChoices()
const agentOptionsData = computed(() => agentChoices.agents)
const hasDelegated = computed(() => connectionStore.connections.some(row => row.managed === false))
const teamAgentChoices = useAgentChoices(() => 'catalogue', () => hasDelegated.value)
const teamAgentLabels = computed(() => new Map(teamAgentChoices.agents.map(agent => [agent.id, agent.label])))
const serviceStore = useServiceStore()
const serviceChoices = computed(() => serviceStore.connectionOptions)
const { t, te } = useI18n()
const $q = useQuasar()
const privilegeStore = usePrivilegeStore()
const canEdit = computed(() => privilegeStore.hasPrivilege(privileges.CONNECTION_EDIT))
const canTest = computed(() => canEdit.value || privilegeStore.hasPrivilege(privileges.CONNECTION_ACCESS))
const listActive = ref(!props.previewConnectionId)
// Agent previews need service options but must not load personal accounts.
useActiveCatalogueReader(
  () => props.previewConnectionId && !props.previewPersonal && canTest.value ? 'connection-options' : undefined,
  key => retainStoreCatalogue(serviceStore, key),
)
const { accounts, users, managementScope, services: personalServices, owner, session, canBrowse, failed: personalFailed,
  loading: personalLoading, reload: reloadPersonal } = useWorkspaceAccounts({
    enabled: computed(() => listActive.value || Boolean(props.previewPersonal && canEdit.value)),
    selfOnly: props.previewPersonal,
  })
const personalById = computed(() => new Map(accounts.value.map(row => [row.id, row])))
const targetUser = ref<number | null>(null)
const userOptions = computed(() => {
  const counts = new Map<string, number>()
  for (const { label } of users.value) counts.set(label, (counts.get(label) ?? 0) + 1)
  return users.value.map(({ id, label }) => ({
    value: id,
    label: counts.get(label)! > 1 ? label + ' · #' + id : label || t('connection.personal.me'),
  })).sort((a, b) => a.label.localeCompare(b.label))
})
const userLabels = computed(() => new Map(userOptions.value.map(option => [option.value, option.label])))
const personal = ref(false)
const personalBusy = ref(false)
const currentPersonal = ref<PersonalConnection | null>(null)
const connectionTab = ref('settings')
const connectionFooter = useTemplateRef<HTMLDivElement>('connection-footer')
const readOnlyConnection = computed(() => currentConnection.value?.managed === false ? currentConnection.value : null)
const showSettings = computed(() => !currentConnection.value || !isSystemTool(currentConnection.value.service_id)
  || canEditSettings(currentConnection.value))
function canManageConnection(connection: ConnectionRow): boolean {
  return canEdit.value && (isPersonal(connection) ? userLabels.value.has(connection.user_id) : connection.managed !== false)
}
function canTestConnection(connection: ConnectionRow): boolean {
  return canTest.value && (isPersonal(connection) ? connection.user_id === owner.value : connection.managed !== false)
}
function canInspectPermissions(connection: ConnectionRow): boolean {
  return !isPersonal(connection) && connection.managed !== false && canViewPermissions.value
    && Boolean(serviceChoices.value.find(tool => tool.id === connection.service_id)?.has_function_permissions)
}
const showPermissionTab = computed(() => currentConnection.value !== null && canInspectPermissions(currentConnection.value))
const canViewPermissions = computed(() => privilegeStore.hasAnyPrivilege([
  privileges.PERMISSION_ACCESS, privileges.PERMISSION_DECIDE, privileges.PERMISSION_REVOKE,
]))
const refreshNotice = ref('')
const refreshFailed = ref(false)
const consoleSoftwareRevisions = reactive<Record<number, number>>({})

const showDialog = ref(Boolean(props.previewConnectionId))
const previewLoading = ref(Boolean(props.previewConnectionId))
const previewError = ref('')
const showDeleteDialog = ref(false)
const currentConnection = ref<Connection | null>(null)
const currentConnectionParams = ref<Record<string, unknown> | null>(null)
const currentConnectionConfiguredParams = ref<string[]>([])
const connectionToDelete = ref<ConnectionRow | null>(null)
const saveError = ref<string | null>(null)
const existingConnectionTarget = ref<ExistingConnectionTarget | null>(null)
let actionConnection: Connection | null = null
let dialogGeneration = 0
let previewRequest = 0
watch(showDialog, open => { if (!open) { dialogGeneration++; previewRequest++ } })

const filterUser = ref<number | null>(null)
const filterAgent = ref<number | null>(null)
const filterTool = ref<number | null>(null)
const filterState = ref<FilterState>('active')
if (!props.previewConnectionId) loadFiltersFromSession()

function loadFiltersFromSession(): void {
  const storedUser = Number(sessionStorage.getItem(SESSION_FILTER_USER_KEY))
  if (Number.isSafeInteger(storedUser) && storedUser > 0) filterUser.value = storedUser
  const agentRaw = sessionStorage.getItem(SESSION_FILTER_AGENT_KEY)
  const toolRaw = sessionStorage.getItem(SESSION_FILTER_TOOL_KEY)
  if (agentRaw !== null && filterUser.value === null) {
    const parsed = Number(agentRaw)
    filterAgent.value = Number.isFinite(parsed) && parsed > 0 ? parsed : null
  }
  if (toolRaw !== null) {
    const parsed = Number(toolRaw)
    filterTool.value = Number.isFinite(parsed) && parsed > 0 ? parsed : null
  }
  const stateRaw = sessionStorage.getItem(SESSION_FILTER_STATE_KEY)
  if (stateRaw === 'active' || stateRaw === 'inactive' || stateRaw === 'all') {
    filterState.value = stateRaw
  }
}

function saveFiltersToSession(): void {
  if (filterUser.value !== null) sessionStorage.setItem(SESSION_FILTER_USER_KEY, String(filterUser.value))
  else sessionStorage.removeItem(SESSION_FILTER_USER_KEY)
  if (filterAgent.value !== null) {
    sessionStorage.setItem(SESSION_FILTER_AGENT_KEY, String(filterAgent.value))
  } else {
    sessionStorage.removeItem(SESSION_FILTER_AGENT_KEY)
  }
  if (filterTool.value !== null) {
    sessionStorage.setItem(SESSION_FILTER_TOOL_KEY, String(filterTool.value))
  } else {
    sessionStorage.removeItem(SESSION_FILTER_TOOL_KEY)
  }
  sessionStorage.setItem(SESSION_FILTER_STATE_KEY, filterState.value)
}

const pagination = ref({
  sortBy: 'id',
  descending: false,
  page: 1,
  rowsPerPage: 50
})

const isEdit = computed(() => !!currentPersonal.value || !!currentConnection.value || Boolean(props.previewConnectionId))
const agentsById = computed(() => new Map(agentOptionsData.value.map(agent => [agent.id, agent])))
const toolsById = computed(() => new Map(serviceChoices.value.map(tool => [tool.id, tool])))

function canInspectConsoleSoftware(connection: ConnectionRow): boolean {
  return !isPersonal(connection) && canTestConnection(connection) && toolsById.value.get(connection.service_id)?.code === 'console'
}

function refreshConsoleSoftware(connectionId: number): void {
  consoleSoftwareRevisions[connectionId] = (consoleSoftwareRevisions[connectionId] ?? 0) + 1
}

const managedFilterAgent = computed(() => filterAgent.value !== null && agentsById.value.has(filterAgent.value)
  ? filterAgent.value : null)

const stateFilterOptions = computed(() => [
  { label: t('connection.stateActive'), value: 'active' as FilterState },
  { label: t('connection.stateInactive'), value: 'inactive' as FilterState },
  { label: t('connection.stateAll'), value: 'all' as FilterState }
])

const filteredConnections = computed(() => {
  let result: ConnectionRow[]
  if (filterUser.value !== null) result = accounts.value.filter(c => c.user_id === filterUser.value)
  else if (filterAgent.value !== null) result = connectionStore.connections.filter(c => c.agent_id === filterAgent.value)
  else result = [...accounts.value, ...connectionStore.connections]
  if (filterTool.value !== null)
    result = result.filter(c => c.service_id === filterTool.value)
  if (filterState.value === 'active')
    result = result.filter(c => c.active)
  else if (filterState.value === 'inactive')
    result = result.filter(c => !c.active)
  return result
})

const columns = computed<QTableProps['columns']>(() => [
  { name: 'agent_id', label: t('connection.personal.owner'), field: ownerLabel, sortable: true, align: 'left', headerStyle: 'width: 18%', classes: 'connection-identity-cell' },
  { name: 'service_id', label: t('connection.colTool'), field: 'service_id', sortable: true, align: 'left', headerStyle: 'width: 22%', classes: 'connection-identity-cell' },
  { name: 'active', label: t('connection.colState'), field: 'active', sortable: true, align: 'center', headerStyle: 'width: 64px' },
  { name: 'params', label: t('connection.colParams'), field: 'params', align: 'left' },
  { name: 'actions', label: t('common.actions'), field: 'actions', align: 'right', headerStyle: 'width: 210px' }
])

const agentOptions = computed(() =>
  agentOptionsData.value.map(e => ({
    value: e.id,
    label: e.label,
    agentDriver: e.driver ?? '',
  }))
)

const serviceOptions = computed(() =>
  (personal.value ? personalServices.value : serviceChoices.value).filter(tool => tool.can_disable !== false || tool.id === currentConnection.value?.service_id)
    .map(tool => ({ id: tool.id, label: localizedToolLabel(tool) }))
)

function localizedToolLabel(tool: Service): string {
  const key = toolMessageKey(tool.code, 'label')
  return key && (!tool.can_edit || tool.label === t(key, {}, { locale: 'en' })) ? t(key) : tool.label
}

function ownerLabel(row: ConnectionRow) {
  if (!isPersonal(row)) return getAgentName(row.agent_id)
  return row.user_id === owner.value ? t('connection.personal.me') : userLabels.value.get(row.user_id) ?? '#' + row.user_id
}

function getAgentName(agentId: number): string {
  return agentsById.value.get(agentId)?.label ?? teamAgentLabels.value.get(agentId) ?? `ID: ${agentId}`
}

function isSystemTool(toolId: number): boolean {
  return toolsById.value.get(toolId)?.can_disable === false
}
function canEditSettings(connection: ConnectionRow): boolean {
  return canManageConnection(connection) && (!isSystemTool(connection.service_id)
    || toolsById.value.get(connection.service_id)?.code === 'chat')
}
function getToolLabel(toolId: number): string {
  const tool = toolsById.value.get(toolId)
  return tool ? localizedToolLabel(tool) : `ID: ${toolId}`
}

function getToolSchema(toolId: number) {
  const t = toolsById.value.get(toolId)
  return t?.connection_schema?.params ?? null
}

function isPasswordField(fieldName: string, toolId: number): boolean {
  const params = getToolSchema(toolId)
  return params?.[fieldName]?.type === 'password'
}

function isUserField(fieldName: string, toolId: number): boolean {
  const params = getToolSchema(toolId)
  return params?.[fieldName]?.type === 'user'
}

function isGloballyForcedField(fieldName: string, toolId: number): boolean {
  const tool = toolsById.value.get(toolId)
  const globalParam = tool?.global_params?.[fieldName]
  return globalParam?.configured === true && globalParam.forced === true
}

function hasDisplayValue(value: unknown): boolean {
  return value !== null
    && value !== undefined
    && (typeof value !== 'string' || value.trim().length > 0)
}

function configParamLabel(fieldName: string, toolId: number): string {
  const tool = toolsById.value.get(toolId)
  return connectionParamLabel(tool?.code, fieldName, getToolSchema(toolId)?.[fieldName] ?? {}, t, te)
}

function formatConfigValue(fieldName: string, value: unknown, toolId: number): string {
  if (value === null || value === undefined) return '-'
  if (typeof value === 'string' || typeof value === 'number') {
    const tool = toolsById.value.get(toolId)
    const options = connectionParamOptions(tool?.code, fieldName, getToolSchema(toolId)?.[fieldName] ?? {}, t, te)
    const option = options.find(option => option.value === String(value))
    if (option) return option.label
    if (getToolSchema(toolId)?.[fieldName]?.type === 'boolean') {
      const booleanValue = String(value).toLowerCase()
      if (['true', '1'].includes(booleanValue)) return t('common.yes')
      if (['false', '0'].includes(booleanValue)) return t('common.no')
    }
  }
  if (isUserField(fieldName, toolId)) {
    const userId = Number(value)
    return Number.isInteger(userId) && userId > 0
      ? approverLabels.value.get(userId) ?? t('connection.mail.userUnavailable')
      : '-'
  }
  if (typeof value === 'boolean') return value ? t('common.yes') : t('common.no')
  if (typeof value === 'object') return JSON.stringify(value)
  return String(value)
}

function getConnectionParams(connectionId: number): Record<string, unknown> {
  return personalById.value.get(connectionId)?.params ?? connectionStore.getParamsForConnection(connectionId) ?? {}
}

function getVisibleConnectionParams(connectionId: number, toolId: number): VisibleConnectionParam[] {
  return Object.entries(getConnectionParams(connectionId))
    .filter(([name, value]) => (
      !isPasswordField(name, toolId)
      && !isGloballyForcedField(name, toolId)
      && hasDisplayValue(value)
    ))
    .map(([name, value]) => ({ name, value }))
}

function hasVisibleParams(connectionId: number, toolId: number): boolean {
  return getVisibleConnectionParams(connectionId, toolId).length > 0
}

async function openDialog(row?: ConnectionRow) {
  if (personalBusy.value) return
  const userRow = row && isPersonal(row) ? row : null
  const connection = row && !isPersonal(row) ? row : null
  if (userRow && !canEditSettings(userRow)) return
  const readOnly = connection?.managed === false
  if (!readOnly && !canEdit.value && !props.previewConnectionId && !(connection && canInspectPermissions(connection))) return
  if (!readOnly && connection && isSystemTool(connection.service_id) && !canEditSettings(connection)
    && !canInspectPermissions(connection)) return
  const generation = ++dialogGeneration
  currentPersonal.value = userRow
  targetUser.value = userRow?.user_id ?? filterUser.value ?? (userOptions.value.length === 1 ? userOptions.value[0]!.value : null)
  personal.value = !!userRow || (!row && (filterUser.value !== null || !agentOptions.value.length)
    && !!owner.value && !!personalServices.value.length)
  connectionTab.value = connection && !canEditSettings(connection) ? 'permissions' : 'settings'
  actionConnection = null
  saveError.value = null
  existingConnectionTarget.value = null
  currentConnection.value = connection
  if (readOnly || (connection && isSystemTool(connection.service_id) && !canEditSettings(connection))) {
    currentConnectionParams.value = null
    currentConnectionConfiguredParams.value = []
    showDialog.value = true
    return
  }
  if (connection) {
    try {
      await connectionStore.fetchConnectionParams(connection.id)
      if (generation !== dialogGeneration) return
      currentConnectionParams.value = connectionStore.getParamsForConnection(connection.id)
      currentConnectionConfiguredParams.value = connectionStore.getConfiguredParamsForConnection(connection.id)
    } catch {
      if (generation === dialogGeneration) {
        if (props.previewConnectionId) previewError.value = t('connection.auth.loadConnectionsError')
        $q.notify({ type: 'negative', message: t('connection.auth.loadConnectionsError') })
      }
      return
    }
  } else {
    currentConnectionParams.value = userRow?.params ?? null
    currentConnectionConfiguredParams.value = userRow?.configured_params ?? []
  }
  showDialog.value = true
}

watch(personal, () => {
  saveError.value = null
  existingConnectionTarget.value = null
})
let personalContext = 0
function resetPersonal() {
  personalContext++
  personalBusy.value = false
  if (personal.value) {
    showDialog.value = false
    currentPersonal.value = null
    currentConnectionParams.value = null
    currentConnectionConfiguredParams.value = []
  }
  if (connectionToDelete.value && isPersonal(connectionToDelete.value)) {
    showDeleteDialog.value = false
    connectionToDelete.value = null
  }
}
watch([owner, canEdit, managementScope, session, listActive], resetPersonal, { flush: 'sync' })
onBeforeUnmount(resetPersonal)

async function changePersonal(action: () => Promise<unknown>, success: string, editing = false) {
  if (personalBusy.value || !canEdit.value || !owner.value) return
  const context = personalContext
  personalBusy.value = true
  if (editing) saveError.value = null
  try {
    await action()
    if (context !== personalContext) return
    if (editing) showDialog.value = false
    emit('changed')
    $q.notify({ type: 'positive', message: t(success) })
  } catch (error) {
    if (context !== personalContext) return
    const status = isAxiosError(error) ? error.response?.status : undefined
    if (status === 403 || status === 404) void reloadPersonal()
    const message = t(status === 409
      ? 'connection.personal.conflict' : 'connection.saveError')
    if (editing && showDialog.value) saveError.value = message
    else $q.notify({ type: 'negative', message })
  } finally {
    if (context === personalContext) personalBusy.value = false
  }
}

function savePersonal(draft: PersonalDraft) {
  const row = currentPersonal.value, user = targetUser.value
  if (!personal.value || !showDialog.value || !user || !userLabels.value.has(user)
    || !personalServices.value.some(item => item.id === draft.service_id)) return
  if (row && row.service_id === draft.service_id && row.user_id === user) {
    void changePersonal(() => personalConnections.update(row.id, { active: draft.active, params: draft.params }), 'connection.updated', true)
  } else if (!row) {
    const context = personalContext
    void changePersonal(async () => {
      await personalConnections.create(user, draft)
      if (context !== personalContext || !listActive.value) return
      if (filterUser.value !== null) filterUser.value = user
      filterAgent.value = null
      if (filterTool.value !== draft.service_id) filterTool.value = null
      if (filterState.value !== 'all') filterState.value = draft.active ? 'active' : 'inactive'
      pagination.value.page = 1
    }, 'connection.created', true)
  }
}

function confirmDelete(connection: ConnectionRow) {
  if (personalBusy.value || !canManageConnection(connection) || isSystemTool(connection.service_id)) return
  connectionToDelete.value = connection
  showDeleteDialog.value = true
}

async function toggleActive(connection: ConnectionRow) {
  if (!canManageConnection(connection) || isSystemTool(connection.service_id)) return
  const newActive = !connection.active
  if (isPersonal(connection)) {
    return changePersonal(() => personalConnections.update(connection.id, { active: newActive }),
      newActive ? 'connection.activated' : 'connection.deactivated')
  }
  try {
    await connectionStore.updateConnection(connection.id, { active: newActive })
    $q.notify({
      type: 'positive',
      message: newActive ? t('connection.activated') : t('connection.deactivated')
    })
  } catch (error) {
    console.error('Error toggling connection active state:', error)
    $q.notify({ type: 'negative', message: t('connection.toggleError') })
  }
}

async function onRefreshTools() {
  if (!canEdit.value || connectionStore.loading) return
  refreshNotice.value = ''
  refreshFailed.value = false
  try {
    const result = await connectionStore.refreshToolCatalogs()
    await reloadConnections()
    refreshNotice.value = result.complete
        ? t('connection.refreshToolsComplete', {
            created: result.created,
            agents: result.agents_refreshed,
            tools: result.tools_discovered,
            documents: result.documents_indexed
          })
        : t('connection.refreshToolsPartial', {
            agents: result.agents_refreshed,
            total: result.agents_scanned,
            sources: result.source_failures,
            failures: result.agent_failures
          })
    $q.notify({ type: result.complete ? 'positive' : 'warning', message: refreshNotice.value })
  } catch (error) {
    console.error('Error refreshing tool catalogs:', error)
    refreshFailed.value = true
    refreshNotice.value = t('connection.refreshToolsError')
  }
}

async function existingOAuthConnection(payload: ConnectionPersistencePayload): Promise<ConnectionActionResult | null> {
  // The displayed list may be filtered, stale, or paginated. Resolve this pair
  // from the API, including inactive connections, before creating anything.
  const { data: connections } = await connectionService.getConnections(payload.data.service_id, payload.data.agent_id)
  const existing = connections.find(connection => connection.agent_id === payload.data.agent_id && connection.service_id === payload.data.service_id)
  if (!existing) return null
  const { data: savedParams } = await connectionService.getConnectionParams(existing.id)
  const connection = existing.active ? existing : await connectionStore.updateConnection(existing.id, { active: true })
  return { ...connection, savedParams }
}

async function persistForAction(payload: ConnectionPersistencePayload): Promise<ConnectionActionResult> {
  if (!canEdit.value) throw new Error(t('connection.saveError'))
  saveError.value = null
  existingConnectionTarget.value = null
  const current = dialogGeneration
  const saved = actionConnection
  const id = payload.id ?? (saved?.agent_id === payload.data.agent_id && saved.service_id === payload.data.service_id ? saved.id : null)

  if (payload.reuseExisting && !id) {
    const existing = await existingOAuthConnection(payload)
    if (existing) return existing
  }

  const duplicate = connectionStore.connections.find(connection =>
    connection.id !== id
    && connection.agent_id === payload.data.agent_id
    && connection.service_id === payload.data.service_id
  )
  if (duplicate && !serviceChoices.value.find(tool => tool.id === payload.data.service_id)?.has_mail) {
    setDuplicateError(payload.data.agent_id, payload.data.service_id)
    throw new Error(duplicateConnectionMessage(payload.data.agent_id, payload.data.service_id))
  }

  try {
    const tool = serviceChoices.value.find(tool => tool.id === payload.data.service_id)
    const atomicParams = Object.hasOwn(payload.params, 'services.management_scope') || tool?.has_mail || tool?.code === 'console' || tool?.code === 'chat'
    const data = { ...payload.data, ...(atomicParams ? { params: payload.params } : {}) }
    const connection = id
      ? await connectionStore.updateConnection(id, data)
      : await connectionStore.createConnection(data)
    // Retain an identity even when saving parameters fails after creation.
    if (current === dialogGeneration) actionConnection = connection

    if (!atomicParams && Object.keys(payload.params).length > 0) {
      await connectionStore.createOrUpdateParamsBulk(connection.id, payload.params)
    }
    return connection
  } catch (error) {
    if (payload.reuseExisting && !id && isAxiosError(error) && error.response?.status === 409) {
      const existing = await existingOAuthConnection(payload)
      if (existing) return existing
    }
    saveError.value = apiErrorDetail(error) || t('connection.saveError')
    throw error
  }
}

async function onSubmit(payload: ConnectionPersistencePayload) {
  if (personal.value || !canEdit.value) return
  saveError.value = null
  existingConnectionTarget.value = null

  const duplicate = connectionStore.connections.find(connection =>
    connection.id !== payload.id
    && connection.agent_id === payload.data.agent_id
    && connection.service_id === payload.data.service_id
  )
  if (duplicate && !serviceChoices.value.find(tool => tool.id === payload.data.service_id)?.has_mail) {
    setDuplicateError(payload.data.agent_id, payload.data.service_id)
    return
  }

  try {
    let connection: Connection
    const tool = serviceChoices.value.find(tool => tool.id === payload.data.service_id)
    const atomicParams = Object.hasOwn(payload.params, 'services.management_scope') || tool?.has_mail || tool?.code === 'console' || tool?.code === 'chat'
    const data = { ...payload.data, ...(atomicParams ? { params: payload.params } : {}) }

    if (payload.id) {
      const updateData: ConnectionUpdate = data
      connection = await connectionStore.updateConnection(payload.id, updateData)
    } else {
      const createData: ConnectionCreate = data
      connection = await connectionStore.createConnection(createData)
    }

    if (!atomicParams && Object.keys(payload.params).length > 0) {
      await connectionStore.createOrUpdateParamsBulk(connection.id, payload.params)
    }

    emit('changed')
    showDialog.value = false
    currentConnection.value = null
    currentConnectionParams.value = null
    currentConnectionConfiguredParams.value = []

    await reloadConnections()
    $q.notify({
      type: 'positive',
      message: payload.id ? t('connection.updated') : t('connection.created')
    })
  } catch (error) {
    console.error('Error saving connection:', error)
    if (isAxiosError(error) && error.response?.status === 409) {
      setDuplicateError(payload.data.agent_id, payload.data.service_id)
    } else {
      saveError.value = apiErrorDetail(error) || t('connection.saveError')
    }
  }
}

async function onEmbeddedConfigured(): Promise<void> {
  emit('changed')
  showDialog.value = false
  currentConnection.value = null
  currentConnectionParams.value = null
  currentConnectionConfiguredParams.value = []
  await reloadConnections()
}

function duplicateConnectionMessage(agentId: number, toolId: number): string {
  return t('connection.duplicateError', {
    agent: getAgentName(agentId),
    tool: getToolLabel(toolId)
  })
}

function setDuplicateError(agentId: number, toolId: number): void {
  existingConnectionTarget.value = { agentId, toolId }
  saveError.value = duplicateConnectionMessage(agentId, toolId)
}

function showExistingConnection(): void {
  const target = existingConnectionTarget.value
  if (!target) return
  if (props.previewConnectionId) {
    const existing = connectionStore.connections.find(connection => connection.agent_id === target.agentId && connection.service_id === target.toolId)
    if (existing) void openDialog(existing)
    return
  }
  filterAgent.value = target.agentId
  filterTool.value = target.toolId
  filterState.value = 'all'
  showDialog.value = false
  currentConnection.value = null
  currentConnectionParams.value = null
  currentConnectionConfiguredParams.value = []
}

function apiErrorDetail(error: unknown): string | null {
  if (!isAxiosError(error)) return null
  const detail = (error.response?.data as { detail?: unknown } | undefined)?.detail
  if (typeof detail === 'string') return detail
  if (!Array.isArray(detail)) return null

  const messages = detail
    .map(item => {
      if (!item || typeof item !== 'object') return null
      const message = 'message' in item ? item.message : 'msg' in item ? item.msg : null
      return typeof message === 'string' ? message : null
    })
    .filter((message): message is string => Boolean(message))
  return messages.length ? messages.join('\n') : null
}

async function onDelete() {
  if (!canEdit.value) return
  if (connectionToDelete.value) {
    const row = connectionToDelete.value
    if (isPersonal(row)) {
      connectionToDelete.value = null
      if (canManageConnection(row) && personalById.value.has(row.id)) {
        await changePersonal(() => personalConnections.remove(row.id), 'connection.personal.removed')
      }
      return
    }
    try {
      await connectionStore.deleteConnection(connectionToDelete.value.id)
      connectionToDelete.value = null
    } catch (error) {
      console.error('Error deleting connection:', error)
    }
  }
}

async function reloadConnections(): Promise<void> {
  try {
    await connectionStore.fetchConnectionOverview()
    if (hasDelegated.value) {
      await teamAgentChoices.fetchAgents()
    }
  } catch (error) {
    console.error('Error loading connection overview:', error)
  }
}

const userFieldsByTool = computed(() => {
  const fields = new Map<number, string[]>()
  for (const tool of serviceChoices.value) {
    const names = Object.keys(tool.connection_schema?.params ?? {})
      .filter(name => isUserField(name, tool.id) && !isGloballyForcedField(name, tool.id))
    if (names.length) fields.set(tool.id, names)
  }
  return fields
})
const { choices: approverLabels } = useMailApprovers(
  () => listActive.value && userFieldsByTool.value.size > 0 && filteredConnections.value.some(row =>
    userFieldsByTool.value.get(row.service_id)?.some(name => {
      const id = Number(getConnectionParams(row.id)[name])
      return Number.isInteger(id) && id > 0
    })),
  users => new Map(users.map(user => [user.id, user.label])),
  error => {
    console.error('Error loading Mail approver labels:', error)
    $q.notify({ type: 'negative', message: t('connection.mail.approversError') })
  },
)

watch(filterUser, user => { if (user !== null) filterAgent.value = null }, { flush: 'sync' })
watch(filterAgent, agent => { if (agent !== null) filterUser.value = null }, { flush: 'sync' })
watch([userLabels, personalLoading], () => {
  if (!listActive.value || personalLoading.value || personalFailed.value) return
  if (filterUser.value !== null && !userLabels.value.has(filterUser.value)) filterUser.value = null
  if (personal.value && targetUser.value !== null && !userLabels.value.has(targetUser.value)) resetPersonal()
})
watch([filterAgent, filterUser, filterTool], () => {
  if (!props.previewConnectionId) saveFiltersToSession()
  pagination.value.page = 1
})

// Apply the status filter client-side without reloading.
watch(filterState, () => { if (!props.previewConnectionId) saveFiltersToSession() })

watch(() => serviceChoices.value.map(tool => tool.id), ids => {
  if (serviceStore.connectionOptionsLoaded && filterTool.value !== null && !ids.includes(filterTool.value)) filterTool.value = null
})

async function loadConnectionsTab(): Promise<void> {
  await Promise.all([
    reloadConnections(),
    agentChoices.fetchAgents(),
    serviceStore.loadConnectionOptions(),
  ])
}

async function loadPreview(): Promise<void> {
  const request = ++previewRequest
  dialogGeneration++
  previewLoading.value = true
  previewError.value = ''
  try {
    await loadConnectionsTab()
    if (request !== previewRequest || !showDialog.value) return
    if (connectionRequests.fetchConnectionOverview?.error) throw connectionRequests.fetchConnectionOverview.error
    const connection = connectionStore.connections.find(row => row.id === props.previewConnectionId)
    if (!connection || (connection.managed !== false && isSystemTool(connection.service_id) && !canEditSettings(connection)
      && !canInspectPermissions(connection))) throw new Error(t('connection.auth.loadConnectionsError'))
    await openDialog(connection)
  } catch (error) {
    if (request === previewRequest) previewError.value = apiErrorDetail(error) || t('connection.auth.loadConnectionsError')
  } finally {
    if (request === previewRequest) previewLoading.value = false
  }
}
if (props.previewPersonal && props.previewConnectionId) {
  const id = props.previewConnectionId
  watch(personalLoading, loading => {
    if (!showDialog.value || currentPersonal.value) return
    previewLoading.value = loading
    previewError.value = ''
    if (loading) return
    const account = personalById.value.get(id)
    if (account && canEditSettings(account)) void openDialog(account)
    else previewError.value = t('connection.personal.loadError')
  }, { immediate: true })
} else {
  onMounted(() => props.previewConnectionId ? loadPreview() : loadConnectionsTab())
}
let returningFromInactive = false
onDeactivated(() => { returningFromInactive = true; listActive.value = false })
onActivated(() => {
  // Async views can resolve after KeepAlive's initial activation. Only a real
  // departure suppresses the initial read and requires reconciliation on return.
  if (!returningFromInactive) return
  returningFromInactive = false
  if (!props.previewConnectionId) {
    listActive.value = true
    void loadConnectionsTab()
  }
})

onBeforeUnmount(() => { dialogGeneration++; previewRequest++ })
</script>

<style scoped>
.connection-table :deep(table) {
  table-layout: fixed;
  width: 100%;
}

.connection-table :deep(.q-table th),
.connection-table :deep(.q-table td) {
  padding: 8px;
}

.connection-table :deep(.connection-identity-cell) {
  white-space: normal;
  overflow-wrap: anywhere;
}

.config-table {
  border: 1px solid #e0e0e0;
  border-radius: 4px;
  overflow: hidden;
  font-size: 0.85rem;
  width: 100%;
  container-type: inline-size;
}

.connection-table :deep(.q-table__grid-content) {
  width: 100%;
  margin: 0;
}

.connection-table :deep(.q-table__grid-item) {
  min-width: 0;
  max-width: 100%;
  padding: 8px 0;
}

.connection-mobile-card,
.connection-mobile-heading {
  min-width: 0;
}

.config-row {
  display: flex;
  border-bottom: 1px solid #f0f0f0;
}

.config-row:last-child {
  border-bottom: none;
}

.config-col-name,
.config-col-value {
  min-width: 0;
  white-space: normal;
  overflow-wrap: anywhere;
}

.config-col-name {
  width: 40%;
  padding: 4px 8px;
  border-right: 1px solid #e0e0e0;
  font-weight: 600;
  color: #424242;
  background-color: #fafafa;
  overflow-wrap: normal;
}

.config-col-value {
  width: 60%;
  padding: 4px 8px;
  background-color: #ffffff;
}

@container (max-width: 320px) {
  .config-row {
    flex-direction: column;
  }

  .config-col-name,
  .config-col-value {
    width: 100%;
  }

  .config-col-name {
    border-right: none;
  }
}

body.body--dark .config-table {
  border-color: #3a3f47;
}

body.body--dark .config-row {
  border-bottom-color: #2e3238;
}

body.body--dark .config-col-name {
  border-right-color: #3a3f47;
  color: #cfcfcf;
  background-color: #262626;
}

body.body--dark .config-col-value {
  background-color: #1d1d1d;
}

.connection-dialog-card {
  display: flex;
  flex-direction: column;
  width: min(1100px, calc(100vw - 32px));
  max-width: 1100px;
  max-height: 80vh;
}

.connection-dialog-tabs { flex: 0 0 auto; }

.connection-dialog-body {
  flex: 1 1 auto;
  min-height: 0;
  overflow-y: auto;
}

@media (max-width: 1023px) {
  .connection-toolbar,
  .connection-filters,
  .connection-actions {
    width: 100%;
  }

  .connection-filters > .q-field {
    flex: 1 1 calc(50% - 16px);
    min-width: 0 !important;
  }

  .connection-filters > .q-btn-group {
    flex: 1 1 100%;
  }

  .connection-actions > .q-btn {
    flex: 1 1 auto;
    min-width: 0;
  }
}

@media (max-width: 599px) {
  .connection-filters > .q-field {
    flex-basis: 100%;
  }
}
</style>
