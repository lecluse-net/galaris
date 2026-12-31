<template>
  <q-card class="team-editor galaris-dialog-card">
    <DialogHeader :title="membersOnly ? t('team.membersOf', { name: team?.name }) : t(team ? (canEdit || canMembers ? 'team.edit' : 'team.details') : 'team.create')" :close-label="t('common.close')" :close-popup="false" @close="emit('close')" />
    <q-form class="galaris-dialog-form" @submit="save">
      <div class="galaris-dialog-body">
        <div class="team-editor-body">
          <q-card-section v-if="!membersOnly">
            <div class="row q-col-gutter-md">
              <q-input v-model="form.name" class="col-12" outlined dense :readonly="!canEdit" :disable="saving"
                :label="t('team.name')" :rules="[v => !!String(v).trim() || t('team.required')]" maxlength="255" />
              <q-input v-model="form.description" class="col-12" outlined dense autogrow
                :readonly="!canEdit" :disable="saving" :label="t('team.description')" maxlength="4000" />
              <UserSelect v-if="team" v-model="managerId" class="col-12 col-md-6" outlined dense
                :label="t('team.manager')" :options="managerOptions" :readonly="!canEdit"
                :disable="saving || loading" :rules="canEdit ? [managerRequired] : undefined" />
              <UserSelect v-else v-model="managerId" class="col-12 col-md-6" outlined dense use-input
                :label="t('team.manager')" :options="managerOptions" :disable="saving" :rules="[managerRequired]"
                @filter="filterManagers" />
            </div>
          </q-card-section>
          <q-separator v-if="!membersOnly" />
          <q-card-section>
            <q-banner v-if="loadError" class="q-mb-md" role="alert">
              {{ t('team.error') }}
              <template #action><q-btn outline color="primary"  :label="t('team.retry')" @click="loadHumans" /></template>
            </q-banner>
            <q-linear-progress v-if="loading" indeterminate class="q-mb-md" />
            <div class="row q-col-gutter-xl">
              <section class="col-12 col-md-6" :aria-label="t('team.humans')">
                <div class="text-subtitle1 q-mb-md">{{ t('team.humans') }} <q-badge color="primary" :label="humans.length" /></div>
                <q-banner v-if="searchError" class="q-mb-sm" role="alert">{{ t('team.error') }}</q-banner>
                <div v-if="canMembers" class="row items-start no-wrap q-gutter-sm q-mb-md">
                  <q-select v-if="membersOnly" v-model="selectedHumans" class="col" outlined dense use-input clearable
                    multiple use-chips emit-value map-options :options="humanOptions" :label="t('team.addHuman')"
                    :disable="saving || loading || loadError" input-debounce="200"
                    @filter="filterHumans" @filter-abort="invalidateSearch" @popup-hide="invalidateSearch">
                    <template #no-option><q-item><q-item-section>{{ t('common.noResults') }}</q-item-section></q-item></template>
                    <template #option="scope">
                      <q-item v-bind="scope.itemProps" :aria-label="scope.opt.label">
                        <q-item-section avatar><UserAvatar :name="scope.opt.label" :user-id="scope.opt.value" :avatar-url="scope.opt.avatarUrl" /></q-item-section>
                        <q-item-section><q-item-label>{{ scope.opt.label }}</q-item-label></q-item-section>
                        <q-item-section side><q-icon v-if="scope.selected" name="check" color="primary" /></q-item-section>
                      </q-item>
                    </template>
                  </q-select>
                  <UserSelect v-else v-model="selectedHuman" class="col" outlined dense use-input clearable
                    :options="humanOptions" :label="t('team.addHuman')" :disable="saving || loading || loadError"
                    input-debounce="200" @filter="filterHumans" @filter-abort="invalidateSearch" @popup-hide="invalidateSearch" />
                  <q-btn color="primary" icon="add" :label="t('team.add')"
                    :disable="(membersOnly ? !selectedHumans?.length : selectedHuman === null) || saving || loading || loadError" @click="addHuman" />
                </div>
                <q-list bordered separator class="rounded-borders">
                  <q-item v-for="member in humans" :key="member.id">
                    <q-item-section avatar><UserAvatar :name="member.label" :user-id="member.id" :avatar-url="member.avatar_url" /></q-item-section>
                    <q-item-section>{{ member.label }}<q-item-label v-if="!member.active" caption>{{ t('team.inactive') }}</q-item-label></q-item-section>
                    <q-item-section v-if="canMembers" side>
                      <q-btn flat round icon="close" :disable="saving || member.id === managerId" :aria-label="t('team.removeNamed', { name: member.label })"
                        @click="humans = humans.filter(human => human.id !== member.id)" />
                    </q-item-section>
                  </q-item>
                  <q-item v-if="!humans.length && !loading"><q-item-section class="text-grey-7">{{ t('team.empty') }}</q-item-section></q-item>
                </q-list>
              </section>
              <div v-for="entry in contributions" :key="entry.definition.key" class="col-12 col-md-6">
                <component :is="entry.definition.component" v-model="drafts[entry.definition.key]" :members="entry.members"
                  :readonly="!canMembers" :disabled="saving || loading || loadError" :multiple="membersOnly" />
              </div>
            </div>
          </q-card-section>
        </div>
        <q-separator />
        <q-card-section v-if="saveError" class="q-pb-none" role="alert">{{ t('team.saveError') }}</q-card-section>
      </div>
      <q-card-actions align="right" class="galaris-dialog-actions">
        <q-btn outline color="primary" :label="t(canEdit || canMembers ? 'common.cancel' : 'common.close')" @click="emit('close')" />
        <q-btn v-if="canEdit || canMembers" color="primary" type="submit" :label="t('common.save')"
          :loading="saving" :disable="loading || loadError" />
      </q-card-actions>
    </q-form>
  </q-card>
</template>

<script setup lang="ts">
import { DialogHeader } from '@/core/util'
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { isCancelledRequest } from '@/core/api'
import { useI18n } from 'vue-i18n'
import { usePrivilegeStore } from '@/core/authorize'
import UserAvatar from './UserAvatar.vue'
import UserSelect from './UserSelect.vue'
import { teamService, type Human, type Team } from '../services/teamService'
import { useTeamStore } from '../stores/teamStore'
import { observeUserAvatarChanges } from '@/core/util/composition/people/userAvatarEvents'
import type { LoadedTeamContribution } from '../contributions'

const { team, contributions, membersOnly = false } = defineProps<{ team?: Team; contributions: LoadedTeamContribution[]; membersOnly?: boolean }>()
const emit = defineEmits<{ close: []; saved: []; changed: [] }>()
const { t } = useI18n()
const teamStore = useTeamStore()
const privileges = usePrivilegeStore()
const canEdit = computed(() => !membersOnly && privileges.hasPrivilege('TEAM_ACCESS') && privileges.hasPrivilege('TEAM_EDIT'))
const canMembers = computed(() => privileges.hasPrivilege('TEAM_ACCESS') && privileges.hasPrivilege('TEAM_MEMBERS_EDIT'))
const form = ref({ name: team?.name ?? '', description: team?.description ?? '' })
const managerId = ref<number | null>(team?.manager_user_id ?? null)
let savedManagerId = team?.manager_user_id ?? null
let savedId = team?.id
const humans = ref<Human[]>([])
const originalHumans = new Set<number>()
const selectedHuman = ref<number | null>(null)
const selectedHumans = ref<number[] | null>([])
const selectedHumanRows = new Map<number, Human>()
const humanResults = ref<Human[]>([])
const managerResults = ref<Human[]>([])
const loading = ref(true)
const loadError = ref(false)
const saving = ref(false)
const saveError = ref(false)
const searchError = ref(false)
const drafts = ref<Record<string, number[]>>({})
const originals = new Map<string, Set<number>>()
for (const entry of contributions) {
  const ids = entry.members.filter(member => team && member.team_ids.includes(team.id)).map(member => member.id)
  drafts.value[entry.definition.key] = ids
  originals.set(entry.definition.key, new Set(ids))
}
const humanOptions = computed(() => humanResults.value.filter(human => !humans.value.some(member => member.id === human.id))
  .map(human => ({ value: human.id, label: human.label, avatarUrl: human.avatar_url, caption: human.active ? '' : t('team.inactive') })))
const managerOptions = computed(() => {
  const candidates = team ? humans.value.filter(human => human.active || human.id === savedManagerId) : managerResults.value
  const selected = teamStore.teams.find(row => row.id === team?.id)?.manager ?? team?.manager ?? null
  const options = [...candidates]
  if (selected && !options.some(human => human.id === selected.id)) options.unshift(selected)
  return options.map(human => ({ value: human.id, label: human.label, avatarUrl: human.avatar_url,
    caption: human.active ? '' : t('team.inactive') }))
})

function managerRequired(value: number | null): boolean | string {
  return value !== null || t('team.managerRequired')
}

async function loadHumans(): Promise<void> {
  loading.value = true
  loadError.value = false
  try {
    humans.value = team ? await teamService.members(team.id) : []
    originalHumans.clear()
    for (const member of humans.value) originalHumans.add(member.id)
  } catch { loadError.value = true } finally { loading.value = false }
}
let searchVersion = 0
let managerSearchVersion = 0
function invalidateSearch(): void { searchVersion += 1 }
onBeforeUnmount(() => { invalidateSearch(); managerSearchVersion += 1 })
const stopAvatarRefresh = observeUserAvatarChanges(async current => {
  if (!team || !humans.value.length || loading.value || saving.value) return
  const avatars = new Map((await teamService.members(team.id)).map(human => [human.id, human.avatar_url]))
  if (!current() || saving.value) return
  humans.value = humans.value.map(human => avatars.has(human.id)
    ? { ...human, avatar_url: avatars.get(human.id) ?? null } : human)
})
onBeforeUnmount(stopAvatarRefresh)
async function filterManagers(value: string, update: (callback: () => void) => void, abort: () => void): Promise<void> {
  const version = ++managerSearchVersion
  try {
    const rows = await teamService.humans(value, true)
    if (version !== managerSearchVersion) return
    update(() => {
      const selected = managerResults.value.find(human => human.id === managerId.value)
      managerResults.value = selected && !rows.some(human => human.id === selected.id) ? [selected, ...rows] : rows
    })
  } catch {
    if (version === managerSearchVersion) abort()
  }
}
async function filterHumans(value: string, update: (callback: () => void) => void, abort: () => void): Promise<void> {
  const version = ++searchVersion
  searchError.value = false
  try {
    const rows = await teamService.humans(value)
    if (version !== searchVersion) return
    update(() => {
      humanResults.value = rows
      for (const human of rows) selectedHumanRows.set(human.id, human)
    })
  } catch (error) {
    if (version !== searchVersion) return
    searchError.value = !isCancelledRequest(error)
    abort()
  }
}
function addHuman(): void {
  if (!canMembers.value || saving.value) return
  const selected = membersOnly ? selectedHumans.value ?? [] : selectedHuman.value === null ? [] : [selectedHuman.value]
  for (const id of selected) {
    const human = selectedHumanRows.get(id)
    if (human && !humans.value.some(member => member.id === human.id)) humans.value = [...humans.value, human]
  }
  selectedHuman.value = null
  selectedHumans.value = []
}
async function saveMemberships(id: number, desired: number[], original: Set<number>, write: (teamId: number, memberId: number, present: boolean) => Promise<void>): Promise<void> {
  for (const memberId of new Set([...original, ...desired])) {
    const present = desired.includes(memberId)
    if (present === original.has(memberId)) continue
    await write(id, memberId, present)
    if (present) original.add(memberId)
    else original.delete(memberId)
    emit('changed')
  }
}
async function save(): Promise<void> {
  if (saving.value || loading.value || loadError.value || (!canEdit.value && !canMembers.value)) return
  saving.value = true
  saveError.value = false
  let humanMembershipChanged = false
  async function setHumanMembership(team: number, human: number, present: boolean): Promise<void> {
    await teamStore.setHumanMembership(team, human, present, true)
    humanMembershipChanged = true
  }
  try {
    if (canMembers.value && savedId !== undefined) {
      const additions = new Set([...originalHumans, ...humans.value.map(human => human.id)])
      await saveMemberships(savedId, [...additions], originalHumans, setHumanMembership)
    }
    if (canEdit.value) {
      const manager = managerId.value
      if (manager === null) return
      const result = await teamStore.save({
        ...form.value, ...(savedId === undefined || savedManagerId !== manager ? { manager_user_id: manager } : {}),
      }, savedId)
      if (savedId === undefined && result.manager) {
        originalHumans.add(result.manager.id)
        if (!humans.value.some(human => human.id === result.manager?.id)) humans.value.push(result.manager)
      }
      savedId = result.id
      savedManagerId = result.manager_user_id
      emit('changed')
    }
    if (savedId === undefined) return
    if (canMembers.value) {
      await saveMemberships(savedId, humans.value.map(human => human.id), originalHumans, setHumanMembership)
      for (const entry of contributions) {
        const key = entry.definition.key
        await saveMemberships(savedId, drafts.value[key] ?? [], originals.get(key) ?? new Set(), entry.definition.setMembership)
      }
    }
    emit('saved')
  } catch { saveError.value = true } finally {
    if (humanMembershipChanged) void teamStore.load().catch(() => undefined)
    saving.value = false
  }
}
onMounted(loadHumans)
</script>

<style scoped>
.team-editor { width: 1100px; max-width: 96vw; }
</style>
