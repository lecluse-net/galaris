<template>
  <section :aria-label="t('llm.chatGptConnections.title')">
    <h3 class="text-subtitle1 text-weight-medium q-ma-none">{{ t('llm.chatGptConnections.title') }}</h3>
    <p class="text-caption q-mb-sm">{{ t('llm.chatGptConnections.hint') }}</p>
    <div class="row items-center q-gutter-sm q-mb-md">
      <q-btn dense size="12px" padding="4px 8px" v-if="canEdit" color="primary" icon="add" :label="t('llm.chatGptConnections.add')"
        :disable="!canAdd" @click="emit('add')" />
      <q-btn flat round dense icon="refresh" :loading="refreshing"
        :aria-label="t('llm.chatGptConnections.refresh')" @click="emit('refresh')">
        <q-tooltip>{{ t('llm.chatGptConnections.refresh') }}</q-tooltip>
      </q-btn>
    </div>
    <p v-if="!rows.length" class="text-caption" role="status">{{ t('llm.chatGptConnections.empty') }}</p>
    <div v-else class="connection-list">
      <q-card v-for="row in rows" :key="row.provider_id ?? 'draft'" flat bordered tag="article"
        :aria-label="ownerLabel(row)">
        <q-card-section class="connection-body">
          <h4 v-if="row.provider_id === null" class="text-subtitle2 q-ma-none">{{ ownerLabel(row) }}</h4>
          <div class="connection-controls">
            <q-input v-if="canEdit" class="connection-label" outlined dense maxlength="100" :disable="busy"
              :label="t('llm.chatGptConnections.connectionLabel')" :model-value="connectionLabel(row)"
              @update:model-value="labels.set(row.provider_id, String($event ?? ''))" />
            <div v-else class="connection-label text-subtitle2">{{ row.connection_label }}</div>
            <div class="connection-owner">
              <h4 v-if="!canEdit && row.user_id !== null" class="text-subtitle2 q-ma-none">
                {{ ownerLabel(row) }}
              </h4>
              <q-select v-if="canEdit" :model-value="assignment(row)" :options="userOptions(row)" option-value="id" outlined dense
                clearable emit-value map-options :label="t('llm.chatGptConnections.owner')"
                :disable="busy" @update:model-value="assignments.set(row.provider_id, $event)" />
            </div>
            <div class="connection-meta">
              <q-toggle v-if="row.provider_id !== null" :model-value="row.is_active" dense
                color="positive" :disable="!canEdit || busy" :aria-label="t('llm.chatGptConnections.enabled')"
                @update:model-value="row.provider_id !== null && emit('set-active', row.provider_id, $event === true)" />
              <StatusBadge :tone="row.status === 'connected' ? 'success' : row.status === 'disabled' ? 'warning' : 'neutral'"
                :label="t(`llm.chatGptConnections.${row.status}`)" />
            </div>
          </div>
          <slot v-if="showAccount(row)" />
          <component
            :is="hasQuota(row) ? ProviderQuotaPanel : 'div'"
            v-if="hasQuota(row) || canEdit"
            v-bind="hasQuota(row) ? { embedded: true, providerId: row.provider_id, refreshKey: row.updated_at } : {}"
            @login-required="emit('refresh')"
          >
            <q-card-actions v-if="canEdit"
              align="right" class="connection-actions">
              <q-btn v-if="row.provider_id === null" no-caps dense size="12px" padding="4px 8px" color="primary" :disable="busy" :label="t('common.cancel')"
                @click="emit('discard')" />
              <q-btn v-if="showStaging(row)" no-caps dense size="12px" padding="4px 8px" color="primary" icon="login"
                :label="t(row.status === 'connected' ? 'llm.chatGptConnections.reconnect' : 'llm.connectExternalAccount')"
                :disable="busy" @click="emit('stage-oauth', row.provider_id, assignment(row), changedLabel(row))" />
              <q-btn v-if="delegatedOwner(row) !== null" no-caps dense size="12px" padding="4px 8px" color="primary" icon="login"
                :label="t(row.status === 'connected' ? 'llm.chatGptConnections.reconnect' : 'llm.connectExternalAccount')"
                :disable="busy" @click="connectForOwner(row)" />
              <q-btn v-if="row.provider_id === null || assignmentChanged(row) || changedLabel(row) !== undefined" no-caps dense size="12px" padding="4px 8px" color="primary" icon="save"
                :disable="busy" :label="t('common.save')" @click="save(row)" />
              <slot v-else-if="isOwn(row)" name="actions" />
              <q-btn v-if="row.provider_id !== null"
                no-caps dense size="12px" padding="4px 8px" color="negative" icon="delete" :loading="removing" :disable="busy" :label="t('common.delete')"
                @click="deleteId = row.provider_id" />
            </q-card-actions>
          </component>
        </q-card-section>
      </q-card>
    </div>

    <q-dialog v-model="confirmDelete" data-confirmation>
      <q-card class="galaris-dialog-card">
        <DialogHeader :title="t('llm.chatGptConnections.remove')" :close-label="t('common.close')" />
        <q-card-section class="galaris-dialog-body">
          {{ t('llm.chatGptConnections.removeConfirm', { connection: deleteLabel }) }}
        </q-card-section>
        <q-card-actions align="right" class="galaris-dialog-actions">
          <q-btn color="primary" v-close-popup :label="t('common.cancel')" />
          <q-btn data-autofocus color="negative" :label="t('common.delete')" :disable="busy"
            @click="remove" />
        </q-card-actions>
      </q-card>
    </q-dialog>
  </section>
</template>

<script setup lang="ts">
import { computed, reactive, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { DialogHeader, StatusBadge } from '@/core/util'
import type { ChatGptConnectionSummary, ProviderUserOption } from '../services/llmProviderService'
import ProviderQuotaPanel from './ProviderQuotaPanel.vue'

type CardRow = Omit<ChatGptConnectionSummary, 'provider_id'> & { provider_id: number | null }

const props = defineProps<{
  rows: CardRow[]
  users: ProviderUserOption[]
  ownUserId: number | null
  currentUserId: number | null
  canEdit: boolean
  showQuotas: boolean
  canAdd: boolean
  busy?: boolean
  refreshing?: boolean
  removing?: boolean
}>()
const emit = defineEmits<{
  add: []; discard: []; refresh: []; remove: [id: number]
  'save-assignment': [id: number | null, userId: number | null | undefined, label?: string]
  'stage-oauth': [id: number | null, userId: number | null, label?: string]
  'delegate-oauth': [id: number | null, owner: { id: number; label: string }, label?: string]
  'set-active': [id: number, active: boolean]
}>()
const { t } = useI18n()
const deleteId = ref<number | null>(null)
const deleteLabel = computed(() => {
  const row = props.rows.find(candidate => candidate.provider_id === deleteId.value)
  if (!row) return ''
  return row.connection_label ? `${row.connection_label} (${ownerLabel(row)})` : ownerLabel(row)
})
const confirmDelete = computed({ get: () => deleteId.value !== null, set: (open) => { if (!open) deleteId.value = null } })
const labels = reactive(new Map<number | null, string>())

function connectionLabel(row: CardRow): string {
  return labels.get(row.provider_id) ?? row.connection_label ?? ''
}

function changedLabel(row: CardRow): string | undefined {
  const label = connectionLabel(row).trim()
  return label === (row.connection_label ?? '') ? undefined : label
}

function save(row: CardRow): void {
  const owner = assignmentChanged(row) || row.provider_id === null ? assignment(row) : undefined
  emit('save-assignment', row.provider_id, owner, changedLabel(row))
}

const assignments = reactive(new Map<number | null, number | null>())

watch(() => props.rows, (rows) => {
  for (const id of labels.keys()) {
    const row = rows.find(candidate => candidate.provider_id === id)
    if (!row || changedLabel(row) === undefined) labels.delete(id)
  }
  for (const [id, user] of assignments) {
    const row = rows.find(candidate => candidate.provider_id === id)
    if (!row || row.user_id === user) assignments.delete(id)
  }
})

function assignment(row: CardRow): number | null {
  return assignments.has(row.provider_id) ? assignments.get(row.provider_id) ?? null : row.user_id
}

function assignmentChanged(row: CardRow): boolean {
  return assignment(row) !== row.user_id
}

function hasQuota(row: CardRow): row is ChatGptConnectionSummary {
  return props.showQuotas && row.provider_id !== null && row.oauth_connected
}

function isOwn(row: CardRow): boolean {
  return row.user_id !== null && row.user_id === props.ownUserId
}

function showAccount(row: CardRow): boolean {
  return isOwn(row) && !assignmentChanged(row)
}

function showStaging(row: CardRow): boolean {
  if (!props.canEdit || props.currentUserId === null) return false
  if (row.provider_id === null) return assignment(row) === null || assignment(row) === props.currentUserId
  return row.can_stage_oauth === true && !assignmentChanged(row)
}

function delegatedOwner(row: CardRow): number | null {
  const id = assignment(row)
  if (props.currentUserId === null || id === null || id === props.currentUserId) return null
  return row.provider_id === null || !assignmentChanged(row) ? id : null
}

function connectForOwner(row: CardRow): void {
  const id = delegatedOwner(row)
  if (id !== null) {
    const label = props.users.find(user => user.id === id)?.label || t('llm.chatGptConnections.user', { id })
    emit('delegate-oauth', row.provider_id, { id, label }, changedLabel(row))
  }
}

function userOptions(row: CardRow): (ProviderUserOption & { disable: boolean })[] {
  const taken = new Set(props.rows.filter(other => other !== row).map(other => other.user_id))
  const options = props.users.map(user => ({ ...user, disable: taken.has(user.id) }))
  if (row.user_id !== null && !options.some(user => user.id === row.user_id)) {
    options.push({ id: row.user_id, label: ownerLabel(row), disable: true })
  }
  return options
}

function remove(): void {
  const id = deleteId.value
  deleteId.value = null
  if (id !== null) emit('remove', id)
}

function ownerLabel(row: CardRow): string {
  if (row.provider_id === null) return t('llm.chatGptConnections.newConnection')
  if (row.user_id === null) return t('llm.chatGptConnections.unassigned', { id: row.provider_id })
  return row.label || t('llm.chatGptConnections.user', { id: row.user_id })
}
</script>

<style scoped>
.connection-list {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: 8px;
  container: chatgpt-card / inline-size;
}

.connection-body {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: 6px;
  padding: 12px 12px 8px;
}

.connection-controls {
  display: grid;
  grid-template-columns: min(150px, 45%) minmax(0, 1fr);
  align-items: center;
  gap: 4px 8px;
}

.connection-label,
.connection-owner {
  min-width: 0;
  overflow-wrap: anywhere;
}

.connection-meta {
  display: flex;
  grid-column: 1 / -1;
  align-items: center;
  justify-content: flex-end;
  gap: 8px;
  min-height: 28px;
}

.connection-actions {
  padding: 0;
  row-gap: 4px;
}

@container chatgpt-card (min-width: 390px) {
  .connection-controls {
    grid-template-columns: clamp(100px, 100cqi - 300px, 150px) minmax(0, 1fr) auto;
  }

  .connection-meta {
    grid-column: auto;
  }
}
</style>
