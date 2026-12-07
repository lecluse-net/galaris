<template>
  <q-item clickable class="room-item" :class="{ 'room-item--card': card }" active-class="room-item--active">
    <q-item-section avatar class="room-avatar">
      <InternalAgentAvatar :agent-id="agentId" :name="agentName" :size="card ? '42px' : '54px'" />
    </q-item-section>
    <q-item-section>
      <q-item-label class="room-agent-name row items-center q-gutter-xs">
        <span :class="card ? 'card-title' : 'ellipsis'">{{ title }}</span>
        <slot name="title-meta" />
      </q-item-label>
      <slot name="status" />
      <q-item-label v-if="subtitle" :id="subtitleId" class="card-agent">{{ subtitle }}</q-item-label>
      <q-item-label v-if="!card && preview" class="room-message-preview" :lines="1">{{ preview }}</q-item-label>
    </q-item-section>
    <q-item-section v-if="$slots.side" side><slot name="side" /></q-item-section>
    <div v-if="card && (preview || $slots.footer)" class="card-details">
      <q-item-label v-if="preview" class="room-message-preview" :lines="4">{{ preview }}</q-item-label>
      <q-item-label v-if="$slots.footer" class="card-date"><slot name="footer" /></q-item-label>
    </div>
  </q-item>
</template>

<script setup lang="ts">
import InternalAgentAvatar from './InternalAgentAvatar.vue'

defineProps<{
  card: boolean
  agentId: number
  agentName: string
  title: string
  subtitle?: string | null | undefined
  subtitleId?: string
  preview?: string | undefined
}>()
</script>

<style>
.chat-card-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(100%, 300px), 1fr)); gap: 12px; }
</style>

<style scoped>
.room-item { min-height: 62px; padding: 1px 16px 1px 4px; margin: 2px 0; border-radius: 0; transition: background-color .16s ease, transform .16s ease; }
.room-avatar { padding-right: 12px; }
.room-item.room-item--active { color: inherit; background: var(--solaire-blue-light); border-radius: 0; box-shadow: inset 3px 0 var(--solaire-blue-accent); }
.body--dark .room-item.room-item--active { background: var(--solaire-blue-dark); }
.room-item--unread:not(.room-item--active) { background: color-mix(in srgb, var(--q-primary) 7%, var(--chat-surface, #fff)); }
.room-item--unread .room-agent-name { color: var(--chat-text, #252b36); font-weight: 700; }
.room-item--unread .room-message-preview { font-weight: 600; }
.room-agent-name { color: var(--chat-text-secondary, #596274); font-size: .82rem; font-weight: 550; }
.room-message-preview { margin-top: 3px; color: var(--chat-text, #252b36); font-size: .88rem; }
.room-item--card {
  display: grid;
  grid-template-columns: auto minmax(0, 1fr) auto;
  grid-template-rows: auto 1fr;
  align-items: start;
  row-gap: 6px;
  margin: 0;
  padding: 12px;
  border: 1px solid var(--chat-border-strong);
  border-radius: 16px;
  background: var(--chat-surface);
}
.room-item--card:hover, .room-item--card:focus-visible { border-color: var(--solaire-blue-accent); }
.room-item--card.room-item--unread { background: var(--solaire-blue-light); }
.room-item--card .room-agent-name { font-size: 1rem; font-weight: 650; color: var(--chat-text); }
.card-title { overflow-wrap: anywhere; }
.card-agent, .card-date { color: var(--chat-text-secondary); font-size: .78rem; line-height: 1.5; overflow-wrap: anywhere; }
.card-details { grid-column: 1 / -1; align-self: stretch; display: flex; flex-direction: column; min-width: 0; }
.card-details .room-message-preview { margin-top: 0; line-height: 1.4 !important; overflow-wrap: anywhere; font-weight: 400; }
.card-details .card-date { margin-top: auto; }
.card-details .room-message-preview + .card-date { padding-top: 6px; }
body.body--dark .room-item--card.room-item--unread { background: var(--solaire-blue-dark); }
:global(.q-dark) .room-item--unread:not(.room-item--active):not(.room-item--card) { background: color-mix(in srgb, var(--q-primary) 15%, var(--chat-surface, #1f232b)); }
.room-item--pending-question:not(.room-item--active) {
  background: var(--solaire-orange-light);
  box-shadow: inset 3px 0 var(--solaire-orange-accent);
}
body.body--dark .room-item--pending-question:not(.room-item--active) { background: var(--solaire-orange-dark); }
</style>
