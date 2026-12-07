<template>
  <header class="chat-welcome">
    <h2>{{ t(canCreate ? 'chat.home.title' : 'chat.conversations') }}</h2>
    <p>{{ t(canCreate ? 'chat.home.subtitle' : 'chat.home.resume') }}</p>
    <template v-if="canCreate">
      <div v-if="loading" class="welcome-status" role="status">
        <q-spinner size="24px" /> {{ t('chat.home.loadingAgents') }}
      </div>
      <div v-else-if="error" class="welcome-status" role="alert">
        <span>{{ t('chat.home.agentsError') }}</span>
        <q-btn outline color="primary"  no-caps :label="t('chat.home.retry')" @click="emit('retry')" />
      </div>
      <div v-else-if="!agents.length" class="welcome-status">{{ t('chat.home.noAgents') }}</div>
      <q-list v-else class="welcome-agents chat-card-grid">
        <ChatListItem
          v-for="agent in agents"
          :key="agent.agent_id"
          card
          :agent-id="agent.agent_id"
          :agent-name="agent.display_name"
          :title="agent.display_name"
          :subtitle="agent.job_title?.trim()"
          :subtitle-id="`${statusId}-job-${agent.agent_id}`"
          :preview="agent.personality_preview"
          :aria-label="t('chat.home.startWith', { name: agent.display_name })"
          :aria-describedby="[
            agent.job_title?.trim() ? `${statusId}-job-${agent.agent_id}` : null,
            workingAgentIds.has(agent.agent_id) ? `${statusId}-${agent.agent_id}` : null,
          ].filter(Boolean).join(' ') || undefined"
          @click="emit('create', agent.agent_id)"
        >
          <template #side>
            <span v-if="workingAgentIds.has(agent.agent_id)" class="welcome-agent-indicator">
              <q-spinner size="18px" class="welcome-agent-spinner" aria-hidden="true" />
              <q-icon name="pending" size="18px" class="welcome-agent-static" aria-hidden="true" />
              <span :id="`${statusId}-${agent.agent_id}`" hidden>{{ t('chat.home.agentWorking') }}</span>
              <q-tooltip>{{ t('chat.home.agentWorking') }}</q-tooltip>
            </span>
            <q-icon v-else name="add" size="18px" class="welcome-agent-indicator" />
          </template>
        </ChatListItem>
      </q-list>
      <slot name="pagination" />
    </template>
  </header>
</template>

<script setup lang="ts">
import { useI18n } from 'vue-i18n'
import { useId } from 'vue'
import type { MessengerAgent } from '../types'
import ChatListItem from './ChatListItem.vue'

defineProps<{ agents: MessengerAgent[]; workingAgentIds: ReadonlySet<number>; canCreate: boolean; loading: boolean; error: boolean }>()
const emit = defineEmits<{ create: [agentId?: number]; retry: [] }>()
const { t } = useI18n()
const statusId = useId()
</script>

<style scoped>
.chat-welcome { padding: 16px 0 32px; }
.chat-welcome h2 { margin: 20px 0 10px; font-size: 1.15rem; font-weight: 600; line-height: 1.4; overflow-wrap: anywhere; }
.chat-welcome p { margin: 0; color: var(--chat-text-secondary); font-size: 1rem; line-height: 1.6; }
.welcome-agents { margin-top: 24px; }
.welcome-agent-indicator { display: inline-flex; color: var(--solaire-blue-accent); }
.welcome-agent-static { display: none; }
@media (prefers-reduced-motion: reduce) {
  .welcome-agent-spinner { display: none; }
  .welcome-agent-static { display: inline-flex; }
}
.welcome-status { display: flex; align-items: center; flex-wrap: wrap; gap: 12px; margin-top: 24px; color: var(--chat-text-secondary); }
@media (max-width: 599px) {
  .chat-welcome { padding-top: 4px; }
}
</style>
