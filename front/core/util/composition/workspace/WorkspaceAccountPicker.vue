<template>
  <section v-for="group in groups" :key="group.kind" class="q-mb-lg" :aria-label="group.title">
    <h2 class="text-subtitle1 text-weight-medium q-mt-none q-mb-sm">{{ group.title }}</h2>
    <div class="account-grid">
      <q-card v-for="item in group.items" :key="item.id" flat bordered>
        <q-item clickable class="q-py-md" :aria-label="t(group.kind === 'agent' ? 'files.openAgent' : 'connection.personal.openFiles', { name: item.label })"
          role="button" @click="emit('select', group.kind, item.id)">
          <q-item-section avatar>
            <AgentAvatar v-if="group.kind === 'agent'" :agent-id="item.id" :name="item.label" :has-avatar="item.has_avatar" size="40px" />
            <q-avatar v-else class="bg-solaire-blue-light text-solaire-blue" :icon="group.kind === 'shared' ? 'folder_shared' : 'cloud'" size="40px" />
          </q-item-section>
          <q-item-section><q-item-label class="account-label">{{ item.label }}</q-item-label></q-item-section>
          <q-item-section side><q-icon name="chevron_right" /></q-item-section>
        </q-item>
      </q-card>
    </div>
  </section>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { AgentAvatar } from '@/app/agent'
import type { WorkspaceAccount } from './workspaceAccounts'

type Kind = WorkspaceAccount['kind'] | 'agent'
type Item = { id: number; label: string; has_avatar?: boolean }
const props = defineProps<{ accounts: WorkspaceAccount[]; agents: Item[] }>()
const emit = defineEmits<{ select: [kind: Kind, id: number] }>()
const { t } = useI18n()
const groups = computed(() => (['personal', 'shared', 'agent'] as const).map(kind => ({
  kind, title: t(`connection.personal.${kind}`),
  items: kind === 'agent' ? props.agents : props.accounts.filter(account => account.kind === kind) as Item[],
})).filter(group => group.items.length))
</script>

<style scoped>
.account-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(100%, 300px), 1fr)); gap: 12px; }
.account-label { overflow-wrap: anywhere; }
body.body--dark .q-avatar { background: var(--solaire-blue-dark) !important; }
</style>
