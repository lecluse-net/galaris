<template>
  <q-dialog v-model="open">
    <TeamEditor v-if="team && !loading && !error" :key="team.id" :team="team" :contributions="contributions"
      members-only @close="open = false" @saved="open = false" @changed="emit('changed')" />
    <q-card v-else class="galaris-dialog-card" style="width: 600px; max-width: 96vw">
      <DialogHeader :title="t('team.addMembers')" :close-label="t('common.close')" />
      <q-card-section class="galaris-dialog-body">
        <q-linear-progress v-if="loading" indeterminate />
        <q-banner v-else role="alert">
          {{ t('team.error') }}
          <template #action><q-btn outline color="primary" :label="t('team.retry')" @click="load" /></template>
        </q-banner>
      </q-card-section>
    </q-card>
  </q-dialog>
</template>

<script setup lang="ts">
import { DialogHeader } from '@/core/util'
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { usePrivilegeStore } from '@/core/authorize'
import { useTeamStore } from '../stores/teamStore'
import { teamContributions, useTeamCatalogueReaders } from '../contributions'
import TeamEditor from './TeamEditor.vue'

const { teamId } = defineProps<{ teamId: number | null }>()
const open = defineModel<boolean>({ required: true })
const emit = defineEmits<{ changed: [] }>()
const { t } = useI18n()
const privileges = usePrivilegeStore()
const teamStore = useTeamStore()
const team = computed(() => teamStore.teams.find(row => row.id === teamId))
const availableContributions = computed(() => teamContributions.filter(item => privileges.hasPrivilege(item.privilege)))
const allowed = computed(() => privileges.hasPrivilege('TEAM_ACCESS') && privileges.hasPrivilege('TEAM_MEMBERS_EDIT'))
const active = useTeamCatalogueReaders(() => open.value && allowed.value ? availableContributions.value : undefined)
const contributions = computed(() => availableContributions.value.map(definition => ({ definition, members: definition.catalogue() })))
const loading = ref(false)
const error = ref(false)
let generation = 0

async function load(): Promise<void> {
  if (teamId === null || !allowed.value) return
  const current = ++generation
  const targetId = teamId
  loading.value = true
  error.value = false
  try {
    await Promise.all([teamStore.load(), ...availableContributions.value.map(definition => definition.load())])
    if (current !== generation) return
    if (!teamStore.teams.some(row => row.id === targetId)) throw new Error('Team unavailable')
  } catch {
    if (current === generation) error.value = true
  } finally {
    if (current === generation) loading.value = false
  }
}

watch(() => [open.value && active.value && allowed.value, teamId] as const, ([visible]) => {
  generation++
  if (visible) void load()
}, { immediate: true })
onBeforeUnmount(() => { generation++ })
</script>
