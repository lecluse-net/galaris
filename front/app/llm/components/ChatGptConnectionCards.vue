<template>
  <section :aria-label="t('llm.chatGptConnections.title')">
    <h3 class="text-subtitle1 text-weight-medium q-ma-none">{{ t('llm.chatGptConnections.title') }}</h3>
    <p class="text-caption q-mb-sm">{{ t('llm.chatGptConnections.hint') }}</p>
    <div class="row items-center q-gutter-sm q-mb-md">
      <q-btn v-if="canEdit" color="primary" icon="add" :label="t('llm.chatGptConnections.add')"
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
          <div class="connection-controls" :class="{ 'connection-controls--activation': row.provider_id !== null }">
            <div class="connection-owner">
              <h4 v-if="!canEdit || row.user_id === null" class="text-subtitle2 q-ma-none" :class="{ 'q-mb-xs': canEdit }">
                {{ ownerLabel(row) }}
              </h4>
              <q-select v-if="canEdit" :model-value="assignment(row)" :options="userOptions(row)" option-value="id" outlined dense
                clearable emit-value map-options :label="t('llm.chatGptConnections.owner')"
                :disable="busy" @update:model-value="assignments.set(row.provider_id, $event)" />
            </div>
            <q-toggle v-if="row.provider_id !== null" :model-value="row.is_active" dense class="connection-activation"
              color="positive" :disable="!canEdit || busy" :label="t('llm.chatGptConnections.enabled')"
              @update:model-value="row.provider_id !== null && emit('set-active', row.provider_id, $event === true)" />
            <div class="connection-meta">
              <span v-if="isOwn(row)" class="text-caption">{{ t('llm.chatGptConnections.you') }}</span>
              <StatusBadge :tone="row.status === 'connected' ? 'success' : row.status === 'disabled' ? 'warning' : 'neutral'"
                :label="t(`llm.chatGptConnections.${row.status}`)" />
            </div>
          </div>
          <div v-if="row.user_id === null && row.oauth_connected" class="text-caption">
            {{ t('llm.chatGptConnections.stagedUsage') }}
          </div>
          <slot v-if="showAccount(row)" />
          <ProviderQuotaPanel v-if="showQuotas && row.provider_id !== null && row.oauth_connected"
            embedded :provider-id="row.provider_id" :refresh-key="row.updated_at" />
        </q-card-section>
        <q-card-actions v-if="canEdit"
          align="right" class="connection-actions">
          <q-btn v-if="row.provider_id === null" flat no-caps color="primary" :disable="busy" :label="t('common.cancel')"
            @click="emit('discard')" />
          <q-btn v-if="showStaging(row)" no-caps color="primary" icon="login"
            :label="t(row.status === 'connected' ? 'llm.chatGptConnections.reconnect' : 'llm.connectExternalAccount')"
            :disable="busy" @click="emit('stage-oauth', row.provider_id, assignment(row))" />
          <q-btn v-if="delegatedOwner(row) !== null" no-caps color="primary" icon="login"
            :label="t(row.status === 'connected' ? 'llm.chatGptConnections.reconnect' : 'llm.connectExternalAccount')"
            :disable="busy" @click="connectForOwner(row)" />
          <q-btn v-if="row.provider_id === null || assignmentChanged(row)" no-caps color="primary" icon="save"
            :disable="busy" :label="t('common.save')" @click="emit('save-assignment', row.provider_id, assignment(row))" />
          <slot v-else-if="isOwn(row)" name="actions" />
          <q-btn v-if="row.provider_id !== null"
            flat no-caps color="negative" icon="delete" :loading="removing" :disable="busy" :label="t('common.delete')"
            @click="deleteId = row.provider_id" />
        </q-card-actions>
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
  add: []; discard: []; refresh: []; remove: [id: number]; 'save-assignment': [id: number | null, userId: number | null]
  'stage-oauth': [id: number | null, userId: number | null]
  'delegate-oauth': [id: number | null, owner: { id: number; label: string }]
  'set-active': [id: number, active: boolean]
}>()
const { t } = useI18n()
const deleteId = ref<number | null>(null)
const deleteLabel = computed(() => {
  const row = props.rows.find(candidate => candidate.provider_id === deleteId.value)
  return row ? ownerLabel(row) : ''
})
const confirmDelete = computed({ get: () => deleteId.value !== null, set: (open) => { if (!open) deleteId.value = null } })
const assignments = reactive(new Map<number | null, number | null>())

watch(() => props.rows, (rows) => {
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
    emit('delegate-oauth', row.provider_id, { id, label })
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
  grid-template-columns: minmax(0, 1fr) auto;
  align-items: center;
  gap: 4px 10px;
}

.connection-controls--activation .connection-owner {
  grid-column: 1 / -1;
}

.connection-owner {
  min-width: 0;
  overflow-wrap: anywhere;
}

.connection-activation {
  min-block-size: 28px;
  min-inline-size: 0;
  line-height: 1.35;
}

.connection-meta {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  justify-content: flex-end;
  gap: 2px 6px;
}

.connection-actions {
  padding: 0 12px 10px;
  row-gap: 4px;
}

@container chatgpt-card (min-width: 29rem) {
  .connection-controls--activation {
    grid-template-columns: minmax(0, 1fr) minmax(0, auto) auto;
  }

  .connection-controls--activation .connection-owner {
    grid-column: auto;
  }
}
</style>
